use os_core::time::now_ms;
use os_db::{
    OsDb, PlaybookRun as DbPlaybookRun,
    rusqlite::{ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params},
};
use os_governance::check_account_budget;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{catalog::method_by_id, normalize::stored_json};
use crate::{
    MeridianApp,
    dto::{PlaybookLaunchRequest, PlaybookRun},
    error::AppError,
};

fn db_run_to_view(row: DbPlaybookRun) -> Result<PlaybookRun, AppError> {
    Ok(PlaybookRun {
        id: row.id,
        workspace_id: row.workspace_id,
        method_id: row.method_id,
        version: row.version,
        step_id: row.step_id,
        worktree_id: row.worktree_id,
        instruction: row.instruction,
        scope: row.scope_json.as_deref().map(stored_json).transpose()?,
        run_override: row
            .run_override_json
            .as_deref()
            .map(stored_json)
            .transpose()?,
    })
}

fn seed_run_from_calendar_if_missing(db: &OsDb, run_id: &str) -> Result<(), AppError> {
    if db.playbook_run(run_id)?.is_some() {
        return Ok(());
    }
    let calendar_seed = db.with_conn(|conn| {
        conn.query_row(
            "SELECT t.id, t.workspace_id, w.method_id, json_extract(w.state_json,'$.version'),
                    w.active_phase, s.account_id
             FROM content_calendar s
             JOIN threads t ON s.thread_id = t.id
             JOIN workflows w ON w.workspace_id = t.workspace_id
             WHERE t.id = ?1
               AND w.method_id = s.method_id
               AND w.active_phase IS NOT NULL
               AND json_type(w.state_json,'$.version') = 'integer'
             ORDER BY s.updated_at DESC, s.slot_id LIMIT 1",
            [run_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .optional()
        .map_err(os_db::DbError::from)
    })?;
    if let Some((id, workspace_id, method_id, version, step_id, account_id)) = calendar_seed {
        let seeded = DbPlaybookRun {
            id,
            workspace_id,
            method_id,
            version,
            step_id,
            worktree_id: None,
            instruction: None,
            scope_json: Some(json!({"kind": "account", "id": account_id}).to_string()),
            run_override_json: None,
        };
        match db.insert_playbook_run(&seeded) {
            Ok(()) => {}
            Err(os_db::DbError::Sqlite(os_db::rusqlite::Error::SqliteFailure(err, _)))
                if err.code == ErrorCode::ConstraintViolation
                    && matches!(err.extended_code, 1555 | 2067) =>
            {
                if db.playbook_run(&seeded.id)?.is_none() {
                    return Err(AppError::Database(format!(
                        "playbook run `{}` constraint conflict without row",
                        seeded.id
                    )));
                }
            }
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

impl MeridianApp {
    pub async fn launch_playbook_run(
        &self,
        request: PlaybookLaunchRequest,
    ) -> Result<PlaybookRun, AppError> {
        if request.worktree_id.trim().is_empty() || request.instruction.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "launch requires a worktree and instruction".into(),
            ));
        }
        let app = self.clone();
        tokio::task::spawn_blocking(move || -> Result<PlaybookRun, AppError> {
            let method = method_by_id(&app, &request.method_id)?;
            let workspace = app
                .db
                .workspace(&request.workspace_id)?
                .ok_or_else(|| AppError::NotFound(format!("workspace {}", request.workspace_id)))?;
            if method.scope != "general" && method.scope != workspace.studio_id {
                return Err(AppError::InvalidArgument(
                    "method and workspace studios differ".into(),
                ));
            }
            let account = match &request.scope {
                None => None,
                Some(scope) => match (scope["kind"].as_str(), scope["id"].as_str()) {
                    (Some("workspace"), Some(id)) if id == workspace.id => None,
                    (Some("account"), Some(id)) => {
                        check_account_budget(&app.db, id)?;
                        Some(id.to_owned())
                    }
                    _ => {
                        return Err(AppError::InvalidArgument(
                            "invalid playbook scope".into(),
                        ));
                    }
                },
            };
            let canary = method.canary.filter(|c| c.remaining > 0);
            if request.version != canary.as_ref().map_or(method.active_version, |c| c.version) {
                return Err(AppError::Conflict(
                    "playbook launch version changed".into(),
                ));
            }
            let snapshot = method
                .versions
                .iter()
                .find(|v| v["version"] == request.version)
                .ok_or_else(|| AppError::NotFound("playbook version".into()))?;
            let step = snapshot["steps"]
                .get(0)
                .and_then(|s| s["id"].as_str())
                .ok_or_else(|| {
                    AppError::InvalidArgument("playbook requires an initial step".into())
                })?;

            let min_trials = i64::from(os_scheduler::CanaryPolicy::default().min_trial_runs);
            let scope_str = request.scope.as_ref().map(Value::to_string);
            let run_id = Uuid::new_v4().to_string();
            let now = now_ms();
            let row = app
                .db
                .with_conn(|conn| -> Result<Result<DbPlaybookRun, AppError>, os_db::DbError> {
                    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
                    let head_version: Option<i64> = tx
                        .query_row(
                            "SELECT version FROM sop_methods WHERE id = ?1
                             AND NOT EXISTS (SELECT 1 FROM archived_sop_methods WHERE method_id = ?1)",
                            [&method.id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if head_version != Some(method.active_version) {
                        return Ok(Err(AppError::Conflict(
                            "playbook or dispatch eligibility changed".into(),
                        )));
                    }
                    if let Some(ref acc_id) = account {
                        let allowed: Option<bool> = tx
                            .query_row(
                                "SELECT circuit_broken = 0 AND spent_today_usd < daily_budget_usd
                                    AND spent_month_usd < monthly_budget_usd
                                 FROM accounts WHERE account_id = ?1",
                                [acc_id],
                                |r| r.get(0),
                            )
                            .optional()?;
                        if allowed != Some(true) {
                            return Ok(Err(AppError::Conflict(
                                "playbook or dispatch eligibility changed".into(),
                            )));
                        }
                    }
                    if request.version != method.active_version {
                        let trials: i64 = tx.query_row(
                            "SELECT count(*) FROM playbook_trial_runs WHERE method_id = ?1 AND version = ?2",
                            params![&method.id, request.version],
                            |r| r.get(0),
                        )?;
                        if trials >= min_trials {
                            return Ok(Err(AppError::Conflict(
                                "playbook or dispatch eligibility changed".into(),
                            )));
                        }
                    }

                    let row = DbPlaybookRun {
                        id: run_id,
                        workspace_id: workspace.id.clone(),
                        method_id: method.id.clone(),
                        version: request.version,
                        step_id: step.to_owned(),
                        worktree_id: Some(request.worktree_id),
                        instruction: Some(request.instruction),
                        scope_json: scope_str,
                        run_override_json: None,
                    };
                    tx.execute(
                        "INSERT INTO playbook_runs
                         (id, workspace_id, method_id, version, step_id, worktree_id, instruction, scope_json, run_override_json)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
                        params![
                            &row.id,
                            &row.workspace_id,
                            &row.method_id,
                            row.version,
                            &row.step_id,
                            &row.worktree_id,
                            &row.instruction,
                            &row.scope_json,
                        ],
                    )?;
                    tx.execute(
                        "UPDATE workflows
                         SET method_version = ?2,
                             state_json = CASE
                                 WHEN json_valid(state_json) THEN json_set(state_json, '$.version', ?2)
                                 ELSE state_json
                             END,
                             updated_at_ms = ?3
                         WHERE workspace_id = ?1 AND method_id = ?4",
                        params![&workspace.id, request.version, now, &method.id],
                    )?;
                    tx.commit()?;
                    Ok(Ok(row))
                })??;

            db_run_to_view(row)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("launch playbook run failed: {e}")))?
    }

    pub async fn set_run_tier(
        &self,
        run_id: &str,
        role_id: &str,
        tier: Option<String>,
    ) -> Result<PlaybookRun, AppError> {
        if role_id.trim().is_empty() || tier.as_ref().is_some_and(|t| t.trim().is_empty()) {
            return Err(AppError::InvalidArgument(
                "set_run_tier requires a role and valid tier".into(),
            ));
        }
        let db = self.db.clone();
        let rid = run_id.to_owned();
        let role = role_id.to_owned();
        tokio::task::spawn_blocking(move || -> Result<PlaybookRun, AppError> {
            let run_override = if let Some(tier) = tier {
                let profile = db.role_profile_for_tier(&role, &tier)?.ok_or_else(|| {
                    AppError::InvalidArgument(format!("unknown profile for {role} / {tier}"))
                })?;
                Some(
                    json!({"role_id": role, "tier_id": profile.tier.to_ascii_lowercase()})
                        .to_string(),
                )
            } else {
                None
            };
            seed_run_from_calendar_if_missing(&db, &rid)?;
            let updated = db
                .update_playbook_run_override(&rid, run_override.as_deref())?
                .ok_or_else(|| AppError::NotFound(format!("playbook run {rid}")))?;
            db_run_to_view(updated)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("set run tier failed: {e}")))?
    }
}

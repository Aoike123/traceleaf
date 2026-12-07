use std::collections::{BTreeMap, HashMap};

use os_core::time::now_ms;
use os_db::{
    OsDb, PlaybookRun as DbPlaybookRun, SopMethod,
    rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params},
};
use os_governance::{AttentionItem, GateEvaluator, RoleRoute, check_account_budget, diff_method_versions};
use serde_json::{Value, json};
use uuid::Uuid;

use super::attention::{list_attention_queue_sync, row_to_attention_item};
use crate::{
    MeridianApp,
    catalog_service::list_role_routes_sync,
    dto::{
        CanaryView, PlaybookLaunchRequest, PlaybookRun, ProfileBinding, ProfileTier,
        RolloutAction, UnifiedMethod,
    },
    error::AppError,
};

pub(super) fn profile_binding(
    profile: os_db::RoleProfile,
    route: Option<&RoleRoute>,
    endpoint_pool: Option<String>,
) -> ProfileBinding {
    let primary_pool_id = endpoint_pool
        .or_else(|| profile.pool_endpoint_id.clone())
        .or_else(|| route.map(|r| r.primary_pool_id.clone()))
        .unwrap_or_default();
    let fallback_pool_ids = route
        .into_iter()
        .flat_map(|r| &r.fallback_pool_ids)
        .filter(|id| *id != &primary_pool_id)
        .cloned()
        .collect();
    ProfileBinding {
        responsibility: profile.name.clone(),
        sandbox: "read-only".into(),
        profile,
        primary_pool_id,
        fallback_pool_ids,
    }
}

pub(super) fn stored_json(raw: &str) -> Result<Value, AppError> {
    serde_json::from_str(raw).map_err(|e| AppError::Database(e.to_string()))
}

pub(super) fn override_list(body: &Value) -> Result<Vec<Value>, AppError> {
    let mut patches = match &body["role_overrides"] {
        Value::Null => vec![],
        Value::Array(list) => list.clone(),
        Value::Object(map) => map
            .iter()
            .map(|(role, v)| {
                let mut patch = v.clone();
                let object = patch
                    .as_object_mut()
                    .ok_or_else(|| AppError::Database("invalid role override".into()))?;
                object.insert("role_id".into(), json!(role));
                Ok(patch)
            })
            .collect::<Result<_, AppError>>()?,
        _ => return Err(AppError::Database("invalid role_overrides".into())),
    };
    for patch in &mut patches {
        let fields = patch
            .as_object_mut()
            .ok_or_else(|| AppError::Database("invalid role override".into()))?;
        for (source, wire) in [("tier", "tier_id"), ("pool_endpoint_id", "pool_id")] {
            if let Some(value) = fields.remove(source) {
                fields.entry(wire).or_insert(value);
            }
        }
    }
    Ok(patches)
}

fn method_version(version: i64, mut body: Value, gates: Value) -> Result<Value, AppError> {
    if !body.is_object() {
        body = json!({"template": body});
    }
    let mut steps = body["steps"].as_array().cloned().unwrap_or_default();
    for step in &mut steps {
        if let Some(name) = step.as_str() {
            *step = json!({ "id": name, "title": name });
        }
        let fields = step
            .as_object_mut()
            .ok_or_else(|| AppError::Database("invalid SOP step".into()))?;
        if let Some(id) = fields.get("step_id").cloned() {
            fields.entry("id").or_insert(id);
        }
        fields.entry("owner_role").or_insert(json!(""));
        fields.entry("expected_outputs").or_insert(json!([]));
    }
    body["steps"] = json!(steps);
    body["version"] = json!(version);
    body["role_overrides"] = json!(override_list(&body)?);
    let (evaluator, originals) = GateEvaluator::from_value_with_fields(gates)?;
    body["gates"] = Value::Array(
        originals
            .into_iter()
            .zip(evaluator.into_gates())
            .map(|(mut fields, spec)| {
                fields.remove("phase");
                fields.remove("required_packs");
                fields.insert("after_step".into(), json!(spec.phase));
                fields.insert("programmatic_checks".into(), json!(spec.required_packs));
                fields.insert("human_confirm".into(), json!(spec.human_confirm));
                Value::Object(fields)
            })
            .collect(),
    );
    Ok(body)
}

fn catalog_views(
    app: &MeridianApp,
    id: Option<&str>,
    pending: Vec<AttentionItem>,
) -> Result<Vec<UnifiedMethod>, AppError> {
    let archived: std::collections::HashSet<String> = app.db.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT method_id FROM archived_sop_methods")?;
        let ids = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids.into_iter().collect())
    })?;
    let catalog = app.db.sop_catalog(id)?;
    let catalog: Vec<_> = catalog
        .into_iter()
        .filter(|(head, _)| !archived.contains(&head.id))
        .collect();
    let candidates: Vec<_> = catalog
        .iter()
        .flat_map(|(head, versions)| {
            versions
                .iter()
                .filter(|v| v.canary_state == "canary" && v.version_num > head.version)
                .map(|v| (head.id.clone(), head.version, v.version_num))
        })
        .collect();
    let mut remaining = app.scheduler.active_canary_trials(&candidates)?;
    let mut changes = HashMap::new();
    for item in pending {
        let v = item.payload_json;
        if v["gate"] == "sop"
            && v["version"].is_i64()
            && matches!(v["action"].as_str(), Some("canary" | "rollback"))
            && let Some(id) = v["method_id"].as_str()
        {
            changes
                .entry(id.to_owned())
                .or_insert_with(|| json!({"action": v["action"], "version": v["version"]}));
        }
    }
    catalog
        .into_iter()
        .map(|(head, snapshots)| {
            let pending = changes.remove(&head.id);
            method_view(head, snapshots, &mut remaining, pending)
        })
        .collect()
}

fn method_view(
    head: SopMethod,
    snapshots: Vec<os_db::SopMethodVersion>,
    remaining: &mut HashMap<(String, i64), u32>,
    pending_change: Option<Value>,
) -> Result<UnifiedMethod, AppError> {
    let mut versions = Vec::with_capacity(snapshots.len());
    let mut canary = None;
    for snapshot in snapshots {
        versions.push(snapshot_version(snapshot.version_num, &snapshot.definition_json)?);
        if let Some(remaining) = remaining.remove(&(snapshot.method_id, snapshot.version_num)) {
            canary = Some(CanaryView {
                version: snapshot.version_num,
                remaining,
            });
        }
    }
    if !versions.iter().any(|v| v["version"] == head.version) {
        versions.push(method_version(
            head.version,
            stored_json(&head.method_json)?,
            stored_json(&head.gates_json)?,
        )?);
        versions.sort_by_key(|v| v["version"].as_i64());
    }
    Ok(UnifiedMethod {
        id: head.id,
        scope: head.studio_id,
        title: head.title,
        active_version: head.version,
        versions,
        canary,
        pending_change,
    })
}

fn snapshot_version(version: i64, raw: &str) -> Result<Value, AppError> {
    let body = stored_json(raw)?;
    let gates = body.get("gates").cloned().unwrap_or_else(|| json!([]));
    method_version(version, body, gates)
}

fn method_by_id(app: &MeridianApp, id: &str) -> Result<UnifiedMethod, AppError> {
    catalog_views(app, Some(id), Vec::new())?
        .pop()
        .ok_or_else(|| AppError::NotFound(format!("SOP {id}")))
}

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
        let _ = db.insert_playbook_run(&seeded);
    }
    Ok(())
}

impl MeridianApp {
    pub(crate) async fn publish_workshop_revision(
        &self,
        id: String,
        scope: String,
        title: String,
        mut body: Value,
    ) -> Result<UnifiedMethod, AppError> {
        let saved = self.db.write_async(move |tx| {
            let latest: Option<i64> = tx.query_row(
                "SELECT MAX(v) FROM (SELECT version AS v FROM sop_methods WHERE id = ?1
                     UNION ALL SELECT version_num FROM sop_method_versions WHERE method_id = ?1)",
                [&id], |r| r.get(0),
            )?;
            let next = latest.unwrap_or(0).checked_add(1)
                .ok_or_else(|| os_db::DbError::Conflict(format!("SOP {id} version exhausted")))?;
            body["version"] = json!(next);
            let definition = body.to_string();
            let now = now_ms();
            let head = params![id, scope, title, next, definition, body["gates"].to_string(), now];
            if latest.is_none() {
                tx.execute(
                    "INSERT INTO sop_methods (id, studio_id, title, version, method_json, gates_json, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", head,
                )?;
            } else {
                // A legacy head can predate the immutable version history.
                tx.execute(
                    "INSERT INTO sop_method_versions (version_id, method_id, version_num, definition_json,
                          changelog, canary_state, created_by, created_at)
                     SELECT id || ':v' || version, id, version,
                          json_set(CASE WHEN json_type(method_json) = 'object' THEN method_json
                                        ELSE json_object('template', json(method_json)) END,
                                   '$.id', id, '$.scope', studio_id, '$.title', title,
                                   '$.version', version, '$.gates', json(gates_json)),
                          'Imported existing SOP', 'active', 'migration', updated_at_ms
                     FROM sop_methods s WHERE id = ?1 AND NOT EXISTS (
                         SELECT 1 FROM sop_method_versions WHERE method_id = s.id AND version_num = s.version)",
                    [&id],
                )?;
            }
            tx.execute(
                "INSERT INTO sop_method_versions (version_id, method_id, version_num, definition_json,
                      changelog, canary_state, created_by, created_at)
                 VALUES (?1 || ':v' || ?2, ?1, ?2, ?3, 'Saved via Workshop', 'active', 'creator', ?4)",
                params![id, next, definition, now],
            )?;
            if latest.is_some() {
                tx.execute(
                    "UPDATE sop_methods SET studio_id=?2, title=?3, version=?4, method_json=?5,
                         gates_json=?6, updated_at_ms=?7 WHERE id=?1", head,
                )?;
            }
            tx.execute("DELETE FROM archived_sop_methods WHERE method_id = ?1", [&id])?;

            let mut history = tx.prepare(
                "SELECT version_num, definition_json FROM sop_method_versions WHERE method_id=?1 ORDER BY version_num",
            )?;
            let versions = history.query_map([&id], |r| {
                snapshot_version(r.get(0)?, &r.get::<_, String>(1)?).map_err(|e| {
                    os_db::rusqlite::Error::FromSqlConversionFailure(1, os_db::rusqlite::types::Type::Text, Box::new(e))
                })
            })?
                .collect::<Result<Vec<_>, _>>()?;
            let pending: Option<(String, i64)> = tx.query_row(
                "SELECT payload_json ->> 'action', payload_json ->> 'version' FROM attention_queue
                 WHERE status='pending' AND payload_json ->> 'gate'='sop' AND payload_json ->> 'method_id'=?1
                   AND payload_json ->> 'action' IN ('canary','rollback') AND json_type(payload_json,'$.version')='integer'
                 ORDER BY priority DESC, created_at_ms LIMIT 1", [&id], |r| Ok((r.get(0)?, r.get(1)?)),
            ).optional()?;
            Ok(UnifiedMethod {
                id, scope, title, active_version: next, versions, canary: None,
                pending_change: pending.map(|(action, version)| json!({ "action": action, "version": version })),
            })
        }).await?;
        Ok(saved)
    }

    pub async fn list_role_profiles(&self) -> Result<Vec<ProfileTier>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<ProfileTier>, AppError> {
            let routes = list_role_routes_sync(&db)?;
            let mut by_role = HashMap::new();
            for view in &routes {
                by_role
                    .entry(view.route.role_id.as_str())
                    .and_modify(|r| *r = None)
                    .or_insert(Some(&view.route));
            }
            let mut tiers = BTreeMap::new();
            for (profile, endpoint_pool) in db.role_profiles_with_pools()? {
                let route = by_role.get(profile.role_id.as_str()).copied().flatten();
                let id = profile.tier.to_ascii_lowercase();
                tiers
                    .entry(id.clone())
                    .or_insert_with(|| {
                        let mut display_name = id.clone();
                        if let Some(first) = display_name.get_mut(..1) {
                            first.make_ascii_uppercase();
                        }
                        ProfileTier {
                            id,
                            display_name,
                            bindings: Vec::new(),
                        }
                    })
                    .bindings
                    .push(profile_binding(profile, route, endpoint_pool));
            }
            Ok(tiers.into_values().collect())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list role profiles failed: {e}")))?
    }

    pub async fn list_unified_methods(&self) -> Result<Vec<UnifiedMethod>, AppError> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || {
            let pending = list_attention_queue_sync(&app.db, None)?;
            catalog_views(&app, None, pending)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list unified methods failed: {e}")))?
    }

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
                let profile = db
                    .role_profile_for_tier(&role, &tier)?
                    .ok_or_else(|| {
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

    pub async fn request_method_change(
        &self,
        method_id: &str,
        action: RolloutAction,
        version: i64,
    ) -> Result<AttentionItem, AppError> {
        let app = self.clone();
        let mid = method_id.to_owned();
        tokio::task::spawn_blocking(move || -> Result<AttentionItem, AppError> {
            let method = method_by_id(&app, &mid)?;
            if !method.versions.iter().any(|v| v["version"] == version) {
                return Err(AppError::NotFound(format!("SOP {mid} v{version}")));
            }
            let valid = match action {
                RolloutAction::Canary => version > method.active_version && method.canary.is_none(),
                RolloutAction::Rollback => {
                    version < method.active_version
                        || (version == method.active_version && method.canary.is_some())
                }
            };
            if !valid {
                return Err(AppError::Conflict(
                    "requested version is not eligible for this rollout".into(),
                ));
            }
            let from = method.canary.map_or(method.active_version, |c| c.version);
            let diff = diff_method_versions(&app.db, &mid, from, version)?;
            let action_name = match action {
                RolloutAction::Canary => "canary",
                RolloutAction::Rollback => "rollback",
            };
            let summary = format!("{} · {action_name} v{version}", method.title);
            let payload = json!({
                "gate": "sop",
                "method_id": mid,
                "action": action,
                "version": version,
                "reason": format!("Request {action_name} from v{from} to v{version}"),
                "diff": diff
                    .iter()
                    .map(|d| format!("{:?} {}", d.change, d.step_id))
                    .collect::<Vec<_>>()
                    .join("\n"),
            });
            let inserted = app.db.with_conn(|conn| {
                let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
                let thread = tx
                    .query_row(
                        "SELECT id, workspace_id, studio_id FROM threads WHERE (studio_id=?1 OR ?1='general')
                         AND archived=0 ORDER BY updated_at_ms DESC, id LIMIT 1",
                        [&method.scope],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
                    )
                    .optional()?;
                let Some((thread, workspace, studio)) = thread else {
                    return Ok(Err(AppError::NotFound(format!(
                        "no open {} thread for approval",
                        method.scope
                    ))));
                };
                let item = tx
                    .query_row(
                        "INSERT INTO attention_queue
                         (id,studio_id,workspace_id,thread_id,kind,priority,summary,payload_json,status,created_at_ms)
                         SELECT ?1,?2,?3,?4,'approval',8,?5,?6,'pending',?7
                         WHERE EXISTS(SELECT 1 FROM sop_methods WHERE id=?8 AND version=?9)
                           AND NOT EXISTS (SELECT 1 FROM archived_sop_methods WHERE method_id = ?8)
                           AND NOT EXISTS(SELECT 1 FROM attention_queue WHERE status='pending'
                             AND json_extract(payload_json,'$.gate')='sop' AND json_extract(payload_json,'$.method_id')=?8)
                         RETURNING *",
                        params![
                            Uuid::new_v4().to_string(),
                            studio,
                            workspace,
                            thread,
                            summary,
                            payload.to_string(),
                            now_ms(),
                            mid,
                            method.active_version
                        ],
                        row_to_attention_item,
                    )
                    .optional()?;
                tx.commit()?;
                Ok(item.ok_or_else(|| {
                    AppError::Conflict("method changed or already has a pending approval".into())
                }))
            })??;
            app.db.notify_attention_wakeup();
            Ok(inserted)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("request method change failed: {e}")))?
    }
}

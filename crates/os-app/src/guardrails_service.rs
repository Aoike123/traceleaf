use os_core::time::now_ms;
use os_db::rusqlite::{OptionalExtension, params};
use os_governance::{GateEvaluator, SopDistiller};
use os_runtime::TurnGuardrails;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    MeridianApp,
    dto::{
        BrowserPolicy, ExecutionGuardrails, ProjectMethodBinding, UnifiedMethod,
        UpsertUnifiedMethodRequest,
    },
    error::AppError,
};

fn row_to_guardrails(
    row: &os_db::rusqlite::Row<'_>,
) -> Result<ExecutionGuardrails, os_db::rusqlite::Error> {
    let bp_raw: String = row.get("browser_policy")?;
    let browser_policy = BrowserPolicy::from_str_checked(&bp_raw).ok_or_else(|| {
        os_db::rusqlite::Error::FromSqlConversionFailure(
            0,
            os_db::rusqlite::types::Type::Text,
            format!("invalid browser_policy: {bp_raw}").into(),
        )
    })?;
    let turn = TurnGuardrails::from_row(row)?;
    Ok(ExecutionGuardrails {
        browser_policy,
        subagent_policy: turn.subagent_policy,
        timeout_seconds: turn.timeout_seconds,
        codex_network_access: turn.codex_network_access,
        auto_substitute: turn.auto_substitute,
        execution_baseline: row.get("execution_baseline")?,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

impl MeridianApp {
    pub async fn get_execution_guardrails(&self) -> Result<ExecutionGuardrails, AppError> {
        let row = self
            .db
            .run(|conn| {
                conn.query_row(
                    "SELECT * FROM execution_guardrails WHERE id = 1",
                    [],
                    row_to_guardrails,
                )
                .map_err(os_db::DbError::from)
            })
            .await?;
        Ok(row)
    }

    pub async fn update_execution_guardrails(
        &self,
        guardrails: ExecutionGuardrails,
    ) -> Result<ExecutionGuardrails, AppError> {
        if !(30..=7200).contains(&guardrails.timeout_seconds) {
            return Err(AppError::InvalidArgument(
                "超时秒数必须在 30 到 7200 之间".into(),
            ));
        }
        let saved = self
            .db
            .write_async(move |tx| {
                tx.query_row(
                    "UPDATE execution_guardrails SET browser_policy = ?1, subagent_policy = ?2,
                        timeout_seconds = ?3, codex_network_access = ?4, auto_substitute = ?5,
                        execution_baseline = ?6, updated_at_ms = MAX(updated_at_ms + 1, ?7)
                     WHERE id = 1 AND updated_at_ms = ?8 RETURNING *",
                    params![
                        guardrails.browser_policy.as_str(),
                        guardrails.subagent_policy.as_str(),
                        i64::from(guardrails.timeout_seconds),
                        i64::from(guardrails.codex_network_access),
                        i64::from(guardrails.auto_substitute),
                        guardrails.execution_baseline,
                        now_ms(),
                        guardrails.updated_at_ms,
                    ],
                    row_to_guardrails,
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;
        saved.ok_or_else(|| AppError::Conflict("执行护栏已更新，请刷新后再保存".into()))
    }

    pub async fn upsert_unified_method(
        &self,
        request: UpsertUnifiedMethodRequest,
    ) -> Result<UnifiedMethod, AppError> {
        let title = request.title.trim().to_owned();
        if title.is_empty() {
            return Err(AppError::InvalidArgument("做法名称不能为空".into()));
        }
        let scope = request.scope.trim().to_owned();
        if !matches!(scope.as_str(), "video" | "code" | "general") {
            return Err(AppError::InvalidArgument(
                "scope 仅支持 video | code | general".into(),
            ));
        }
        let steps = request
            .steps_json
            .as_array()
            .filter(|arr| !arr.is_empty())
            .ok_or_else(|| AppError::InvalidArgument("做法至少需要一个步骤".into()))?
            .clone();

        let method_id = request
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("method-{}", Uuid::new_v4().simple()));

        let gates = request.gates_json.unwrap_or_else(|| json!([]));
        GateEvaluator::from_value(gates.clone())?;

        let mut ids = std::collections::HashSet::new();
        for step in &steps {
            let id = step
                .get("id")
                .or_else(|| step.get("step_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| AppError::InvalidArgument("SOP step requires an id".into()))?;
            if !ids.insert(id) {
                return Err(AppError::InvalidArgument(format!(
                    "duplicate SOP step {id}"
                )));
            }
            for field in ["title", "owner_role"] {
                if step[field].as_str().is_none_or(|s| s.trim().is_empty()) {
                    return Err(AppError::InvalidArgument(format!(
                        "SOP step {id} requires {field}"
                    )));
                }
            }
        }

        let definition = json!({
            "id": method_id,
            "scope": scope,
            "title": title,
            "summary": request.summary.unwrap_or_default(),
            "steps": steps,
            "role_overrides": [],
            "gates": gates,
        });

        if SopDistiller::redact_json(&definition, &[]).0 != definition {
            return Err(AppError::InvalidArgument(
                "redact SOP credentials before publication".into(),
            ));
        }
        self.publish_workshop_revision(method_id, scope, title, definition)
            .await
    }

    pub async fn delete_unified_method(&self, method_id: &str) -> Result<(), AppError> {
        let id = method_id.trim().to_owned();
        if id.is_empty() {
            return Err(AppError::InvalidArgument("method_id 不能为空".into()));
        }
        let now = now_ms();
        let existed = self
            .db
            .write_async(move |tx| {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sop_methods WHERE id = ?1)",
                    [&id],
                    |r| r.get(0),
                )?;
                if exists {
                    tx.execute(
                        "INSERT INTO archived_sop_methods(method_id, archived_at_ms)
                         VALUES (?1, ?2)
                         ON CONFLICT(method_id) DO UPDATE SET archived_at_ms = excluded.archived_at_ms",
                        params![id, now],
                    )?;
                }
                Ok(exists)
            })
            .await?;
        if !existed {
            return Err(AppError::NotFound(format!("SOP `{method_id}`")));
        }
        Ok(())
    }

    pub async fn get_project_method_binding(
        &self,
        workspace_id: &str,
    ) -> Result<ProjectMethodBinding, AppError> {
        let wid = workspace_id.trim().to_owned();
        if wid.is_empty() {
            return Err(AppError::InvalidArgument("workspace_id 不能为空".into()));
        }
        let row = self
            .db
            .run(move |conn| {
                let ws_exists: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = ?1)",
                    [&wid],
                    |r| r.get(0),
                )?;
                if !ws_exists {
                    return Ok(None);
                }
                let workflow = conn
                    .query_row(
                        "SELECT method_id, method_version, active_phase, updated_at_ms
                         FROM workflows WHERE workspace_id = ?1",
                        [&wid],
                        |r| {
                            Ok(ProjectMethodBinding {
                                workspace_id: wid.clone(),
                                method_id: r.get(0)?,
                                method_version: r.get(1)?,
                                active_phase: r.get(2)?,
                                updated_at_ms: r.get(3)?,
                            })
                        },
                    )
                    .optional()?;
                Ok(Some(workflow.unwrap_or(ProjectMethodBinding {
                    workspace_id: wid,
                    method_id: None,
                    method_version: None,
                    active_phase: None,
                    updated_at_ms: 0,
                })))
            })
            .await?;
        row.ok_or_else(|| AppError::NotFound(format!("workspace `{workspace_id}`")))
    }

    pub async fn bind_project_method(
        &self,
        workspace_id: &str,
        method_id: Option<String>,
    ) -> Result<ProjectMethodBinding, AppError> {
        let wid = workspace_id.trim().to_owned();
        if wid.is_empty() {
            return Err(AppError::InvalidArgument("workspace_id 不能为空".into()));
        }
        let target_mid = method_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let now = now_ms();

        let binding = self
            .db
            .write_async(
                move |tx| -> Result<Result<ProjectMethodBinding, AppError>, os_db::DbError> {
                    let studio_id: Option<String> = tx
                        .query_row(
                            "SELECT studio_id FROM workspaces WHERE id = ?1",
                            [&wid],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let Some(studio_id) = studio_id else {
                        return Ok(Err(AppError::NotFound(format!("workspace `{wid}`"))));
                    };

                    let (ver, active_phase, state_json): (Option<i64>, Option<String>, Value) =
                        if let Some(ref mid) = target_mid {
                            let method_row: Option<(i64, String, String)> = tx
                                .query_row(
                                    "SELECT version, method_json, studio_id FROM sop_methods
                                 WHERE id = ?1 AND NOT EXISTS (
                                   SELECT 1 FROM archived_sop_methods WHERE method_id = ?1
                                 )",
                                    [mid],
                                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                                )
                                .optional()?;
                            let Some((version, method_raw, scope)) = method_row else {
                                return Ok(Err(AppError::NotFound(format!("SOP `{mid}`"))));
                            };
                            if scope != "general" && scope != studio_id {
                                return Ok(Err(AppError::InvalidArgument(
                                    "method and workspace studios differ".into(),
                                )));
                            }
                            let parsed: Value = match serde_json::from_str(&method_raw) {
                                Ok(body) => body,
                                Err(err) => return Ok(Err(AppError::Database(err.to_string()))),
                            };
                            let first_phase = parsed["steps"]
                                .get(0)
                                .and_then(|step| {
                                    step.as_str()
                                        .or_else(|| step.get("id")?.as_str())
                                        .or_else(|| step.get("step_id")?.as_str())
                                })
                                .filter(|id| !id.trim().is_empty());
                            let Some(first_phase) = first_phase else {
                                return Ok(Err(AppError::InvalidArgument(
                                    "playbook requires an initial step".into(),
                                )));
                            };
                            (
                                Some(version),
                                Some(first_phase.to_owned()),
                                json!({
                                    "mode": "method",
                                    "version": version,
                                    "boundAtMs": now,
                                }),
                            )
                        } else {
                            (
                                None,
                                None,
                                json!({
                                    "mode": "free",
                                    "boundAtMs": now,
                                }),
                            )
                        };

                    tx.execute(
                        "INSERT INTO workflows (
                        workspace_id, studio_id, method_id, method_version,
                        active_phase, high_water_phase, state_json, updated_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7)
                     ON CONFLICT(workspace_id) DO UPDATE SET
                        method_id = excluded.method_id,
                        method_version = excluded.method_version,
                        active_phase = excluded.active_phase,
                        high_water_phase = excluded.high_water_phase,
                        state_json = excluded.state_json,
                        updated_at_ms = excluded.updated_at_ms",
                        params![
                            wid,
                            studio_id,
                            target_mid,
                            ver,
                            active_phase,
                            state_json.to_string(),
                            now,
                        ],
                    )?;

                    Ok(Ok(ProjectMethodBinding {
                        workspace_id: wid,
                        method_id: target_mid,
                        method_version: ver,
                        active_phase,
                        updated_at_ms: now,
                    }))
                },
            )
            .await??;

        Ok(binding)
    }
}

use os_core::time::now_ms;
use os_db::rusqlite::{OptionalExtension, params};
use os_governance::{GateEvaluator, SopDistiller};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    MeridianApp,
    dto::{ProjectMethodBinding, UnifiedMethod, UpsertUnifiedMethodRequest},
    error::AppError,
};

impl MeridianApp {
    pub async fn upsert_unified_method(
        &self,
        request: UpsertUnifiedMethodRequest,
    ) -> Result<UnifiedMethod, AppError> {
        let title = request.title.trim().to_owned();
        if title.is_empty() {
            return Err(AppError::InvalidArgument("做法名称不能为空".into()));
        }
        let scope = request.scope.trim().to_owned();
        if scope != "general" && self.studios.get(&scope).is_none() {
            return Err(AppError::InvalidArgument(format!(
                "unknown method scope `{scope}`"
            )));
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

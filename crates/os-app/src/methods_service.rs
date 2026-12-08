// Rust guideline compliant 2026-10-09

use std::collections::HashSet;

use os_core::time::now_ms;
use os_db::rusqlite::{OptionalExtension, params};
use os_governance::{GateEvaluator, RoleOverride, SopDistiller};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{
    MeridianApp,
    dto::{Override, ProjectMethodBinding, UnifiedMethod, UpsertUnifiedMethodRequest},
    error::AppError,
};

fn normalize_override_entry(mut fields: Map<String, Value>) -> Result<Value, AppError> {
    for (alias, canonical) in [
        ("roleId", "role_id"),
        ("profileId", "profile_id"),
        ("tierId", "tier_id"),
        ("poolId", "pool_id"),
        ("poolEndpointId", "pool_endpoint_id"),
        ("reasoningEffort", "reasoning_effort"),
        ("dailyTokenCap", "daily_token_cap"),
        ("requireHumanConfirm", "require_human_confirm"),
    ] {
        if let Some(value) = fields.remove(alias) {
            fields.entry(canonical).or_insert(value);
        }
    }
    let val = Value::Object(fields.clone());
    let parsed: Override = serde_json::from_value(val)
        .map_err(|e| AppError::InvalidArgument(format!("invalid role override: {e}")))?;
    let role = parsed
        .role_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::InvalidArgument("role override requires non-empty role_id".into())
        })?
        .to_owned();
    let policy = RoleOverride {
        role_id: Some(role.clone()),
        profile_id: parsed.profile_id,
        tier: parsed.tier,
        pool_endpoint_id: parsed.pool_endpoint_id,
        model: parsed.model,
        reasoning_effort: parsed.reasoning_effort,
        daily_token_cap: parsed.daily_token_cap,
    };
    policy.validate()?;
    fields.insert("role_id".to_owned(), Value::String(role));
    Ok(Value::Object(fields))
}

fn validate_and_normalize_role_overrides(raw: Value) -> Result<Value, AppError> {
    let entries: Vec<Map<String, Value>> = match raw {
        Value::Null => return Ok(json!([])),
        Value::Array(items) => items
            .into_iter()
            .map(|item| match item {
                Value::Object(map) => Ok(map),
                _ => Err(AppError::InvalidArgument(
                    "each role_overrides entry must be a JSON object".into(),
                )),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Value::Object(map) => map
            .into_iter()
            .map(|(role, item)| {
                let mut obj = match item {
                    Value::Object(m) => m,
                    _ => {
                        return Err(AppError::InvalidArgument(format!(
                            "role override `{role}` must be a JSON object"
                        )));
                    }
                };
                if let Some(existing_role) = obj
                    .get("role_id")
                    .or_else(|| obj.get("roleId"))
                    .and_then(Value::as_str)
                    && existing_role.trim() != role.trim()
                {
                    return Err(AppError::InvalidArgument(format!(
                        "override role_id `{existing_role}` differs from key `{role}`"
                    )));
                }
                obj.insert("role_id".to_owned(), Value::String(role));
                Ok(obj)
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => {
            return Err(AppError::InvalidArgument(
                "role_overrides must be an array or object".into(),
            ));
        }
    };

    let mut seen_roles = HashSet::new();
    let mut normalized = Vec::with_capacity(entries.len());
    for entry in entries {
        let obj = normalize_override_entry(entry)?;
        let role = obj["role_id"].as_str().unwrap_or_default().to_owned();
        if !seen_roles.insert(role.clone()) {
            return Err(AppError::InvalidArgument(format!(
                "duplicate role override `{role}`"
            )));
        }
        normalized.push(obj);
    }
    Ok(Value::Array(normalized))
}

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

        let explicit_id = request
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let method_id = explicit_id
            .clone()
            .unwrap_or_else(|| format!("method-{}", Uuid::new_v4().simple()));

        let mut ids = HashSet::new();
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

        let prior_definition: Option<Map<String, Value>> = if let Some(ref existing_id) =
            explicit_id
        {
            let id_q = existing_id.clone();
            self.db
                .run(move |conn| {
                    let head: Option<(i64, String, String)> = conn
                        .query_row(
                            "SELECT version, method_json, gates_json FROM sop_methods WHERE id = ?1",
                            [&id_q],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .optional()?;
                    let Some((version, method_raw, gates_raw)) = head else {
                        return Ok(None);
                    };
                    let version_raw: Option<String> = conn
                        .query_row(
                            "SELECT definition_json FROM sop_method_versions WHERE method_id = ?1 AND version_num = ?2",
                            params![&id_q, version],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let base_raw = version_raw.as_deref().unwrap_or(&method_raw);
                    let parsed: Value = serde_json::from_str(base_raw).map_err(|e| {
                        os_db::DbError::InvalidData(format!("corrupt method `{id_q}` JSON: {e}"))
                    })?;
                    let mut map = match parsed {
                        Value::Object(obj) => obj,
                        other => {
                            let mut wrapper = Map::new();
                            wrapper.insert("template".to_owned(), other);
                            wrapper
                        }
                    };
                    if !map.contains_key("gates")
                        && let Ok(gates_val) = serde_json::from_str::<Value>(&gates_raw)
                    {
                        map.insert("gates".to_owned(), gates_val);
                    }
                    Ok(Some(map))
                })
                .await?
        } else {
            None
        };

        let gates = match request.gates_json {
            Some(explicit_gates) => explicit_gates,
            None => prior_definition
                .as_ref()
                .and_then(|map| map.get("gates").cloned())
                .unwrap_or_else(|| json!([])),
        };
        GateEvaluator::from_value(gates.clone())?;

        let role_overrides = if request.clear_role_overrides == Some(true) {
            json!([])
        } else if let Some(explicit_overrides) = request.role_overrides {
            validate_and_normalize_role_overrides(explicit_overrides)?
        } else {
            prior_definition
                .as_ref()
                .and_then(|map| map.get("role_overrides").cloned())
                .unwrap_or_else(|| json!([]))
        };

        let summary = match request.summary {
            Some(s) => Value::String(s),
            None => prior_definition
                .as_ref()
                .and_then(|map| map.get("summary").cloned())
                .unwrap_or_else(|| Value::String(String::new())),
        };

        let mut def_map = prior_definition.unwrap_or_default();
        def_map.insert("id".to_owned(), Value::String(method_id.clone()));
        def_map.insert("scope".to_owned(), Value::String(scope.clone()));
        def_map.insert("title".to_owned(), Value::String(title.clone()));
        def_map.insert("summary".to_owned(), summary);
        def_map.insert("steps".to_owned(), Value::Array(steps));
        def_map.insert("role_overrides".to_owned(), role_overrides);
        def_map.insert("gates".to_owned(), gates);
        let definition = Value::Object(def_map);

        if SopDistiller::redact_json(&definition, &[]).0 != definition {
            return Err(AppError::InvalidArgument(
                "redact SOP credentials before publication".into(),
            ));
        }
        let saved = self
            .publish_workshop_revision(method_id, scope, title, definition)
            .await?;
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || db.bump_config_version())
            .await
            .map_err(|e| AppError::Runtime(format!("bump config version failed: {e}")))??;
        Ok(saved)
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

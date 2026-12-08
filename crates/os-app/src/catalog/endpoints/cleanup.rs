use os_core::time::now_ms;
use os_db::{
    OsDb,
    rusqlite::{OptionalExtension, params},
};
use serde_json::{Value, json};

enum TrackCleanupOutcome {
    Unchanged,
    Updated { primary_pool: String },
    Cleared,
}

fn existing_primary_pool(val: &Value) -> Option<String> {
    if let Some(track_kind) = val.get("track").and_then(Value::as_str) {
        match track_kind {
            "native" | "external_cli" => val
                .get("pool_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            "adaptive" => val
                .get("pool_chain")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            _ => None,
        }
    } else {
        val.get("pool_id")
            .and_then(Value::as_str)
            .or_else(|| val.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    }
}

fn strip_pool_from_track_value(val: &mut Value, dead_pool: &str) -> TrackCleanupOutcome {
    let Some(track_kind) = val.get("track").and_then(Value::as_str) else {
        let matches_dead = val.get("pool_id").and_then(Value::as_str) == Some(dead_pool)
            || val.as_str() == Some(dead_pool);
        return if matches_dead {
            TrackCleanupOutcome::Cleared
        } else {
            TrackCleanupOutcome::Unchanged
        };
    };
    match track_kind {
        "native" | "external_cli" => {
            if val.get("pool_id").and_then(Value::as_str) == Some(dead_pool) {
                TrackCleanupOutcome::Cleared
            } else {
                TrackCleanupOutcome::Unchanged
            }
        }
        "adaptive" => {
            let Some(arr) = val.get_mut("pool_chain").and_then(Value::as_array_mut) else {
                return TrackCleanupOutcome::Cleared;
            };
            let before = arr.len();
            arr.retain(|v| {
                v.as_str()
                    .is_some_and(|s| s != dead_pool && !s.trim().is_empty())
            });
            let remaining = arr
                .first()
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            match remaining {
                Some(primary_pool) if arr.len() != before => {
                    TrackCleanupOutcome::Updated { primary_pool }
                }
                Some(_) => TrackCleanupOutcome::Unchanged,
                None => TrackCleanupOutcome::Cleared,
            }
        }
        _ => TrackCleanupOutcome::Unchanged,
    }
}

/// Removes `dead_pool` from `step_assignments` slots, promoting a fallback or dropping orphaned
/// slots so zero empty `primary_pool_id` values remain.
fn clean_step_assignments(steps: &mut Vec<Value>, dead_pool: &str) -> bool {
    let mut changed = false;
    let mut kept = Vec::with_capacity(steps.len());
    for mut step in std::mem::take(steps) {
        if let Some(arr) = step
            .get_mut("fallback_pool_ids")
            .and_then(Value::as_array_mut)
        {
            let before = arr.len();
            arr.retain(|v| {
                v.as_str()
                    .is_some_and(|s| s != dead_pool && !s.trim().is_empty())
            });
            if arr.len() != before {
                changed = true;
            }
        }

        let current_primary = step
            .get("primary_pool_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if current_primary == dead_pool || current_primary.is_empty() {
            let next_pool = step
                .get_mut("fallback_pool_ids")
                .and_then(Value::as_array_mut)
                .and_then(|arr| (!arr.is_empty()).then(|| arr.remove(0)));
            changed = true;
            if let Some(promoted) = next_pool {
                step["primary_pool_id"] = promoted;
                kept.push(step);
            }
            // No remaining pool: drop the orphaned slot so `primary_pool_id` is never empty.
        } else {
            kept.push(step);
        }
    }
    *steps = kept;
    changed
}

pub(super) fn cleanup_orphaned_pool_references_tx(
    tx: &os_db::rusqlite::Transaction<'_>,
    dead_pool: &str,
) -> Result<(), os_db::DbError> {
    let now = now_ms();

    let routes: Vec<(String, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT role_id, studio_id, primary_track_json, fallback_chain_json FROM role_routes",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    for (role_id, studio_id, primary_raw, fallback_raw) in routes {
        let mut fallbacks: Vec<String> = serde_json::from_str(&fallback_raw).unwrap_or_default();
        let orig_fallback_len = fallbacks.len();
        fallbacks.retain(|p| !p.trim().is_empty() && p != dead_pool);

        let mut primary_val: Value = serde_json::from_str(&primary_raw).unwrap_or(Value::Null);
        let mut changed = fallbacks.len() != orig_fallback_len;

        let next_primary = match strip_pool_from_track_value(&mut primary_val, dead_pool) {
            TrackCleanupOutcome::Updated { primary_pool } => {
                changed = true;
                Some(primary_pool)
            }
            TrackCleanupOutcome::Cleared => {
                changed = true;
                if let Some(promoted) = (!fallbacks.is_empty()).then(|| fallbacks.remove(0)) {
                    if let Some(obj) = primary_val.as_object_mut() {
                        if obj.get("track").and_then(Value::as_str) == Some("adaptive") {
                            obj.insert("pool_chain".into(), json!([promoted]));
                        } else {
                            obj.insert("pool_id".into(), json!(promoted));
                        }
                    } else {
                        primary_val = json!({ "pool_id": promoted });
                    }
                    Some(promoted)
                } else {
                    None
                }
            }
            TrackCleanupOutcome::Unchanged => existing_primary_pool(&primary_val),
        };

        if changed {
            match next_primary {
                Some(ref p) if !p.trim().is_empty() => {
                    tx.execute(
                        "UPDATE role_routes SET primary_track_json = ?1, fallback_chain_json = ?2, updated_at_ms = ?3
                         WHERE role_id = ?4 AND studio_id = ?5",
                        params![
                            primary_val.to_string(),
                            serde_json::to_string(&fallbacks).unwrap_or_else(|_| "[]".into()),
                            now,
                            &role_id,
                            &studio_id
                        ],
                    )?;
                }
                _ => {
                    tx.execute(
                        "DELETE FROM role_routes WHERE role_id = ?1 AND studio_id = ?2",
                        params![&role_id, &studio_id],
                    )?;
                }
            }
        }
    }

    let hubs: Vec<(String, String, String)> = {
        let mut stmt =
            tx.prepare("SELECT id, primary_track_json, step_assignments_json FROM combo_hubs")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    for (hub_id, track_raw, steps_raw) in hubs {
        let mut track_val: Value = serde_json::from_str(&track_raw).unwrap_or(Value::Null);
        let track_changed = if track_val.is_null() {
            false
        } else {
            match strip_pool_from_track_value(&mut track_val, dead_pool) {
                TrackCleanupOutcome::Unchanged => false,
                TrackCleanupOutcome::Updated { .. } => true,
                TrackCleanupOutcome::Cleared => {
                    track_val = Value::Null;
                    true
                }
            }
        };
        let mut steps: Vec<Value> = serde_json::from_str(&steps_raw).unwrap_or_default();
        let steps_changed = clean_step_assignments(&mut steps, dead_pool);
        if track_changed || steps_changed {
            tx.execute(
                "UPDATE combo_hubs SET primary_track_json = ?1, step_assignments_json = ?2, updated_at_ms = ?3 WHERE id = ?4",
                params![
                    track_val.to_string(),
                    serde_json::to_string(&steps).unwrap_or_else(|_| "[]".into()),
                    now,
                    &hub_id
                ],
            )?;
        }
    }

    let employees: Vec<(String, String)> = {
        let mut stmt = tx.prepare("SELECT id, model_hub_json FROM employees")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    for (emp_id, hub_raw) in employees {
        let mut hub_val: Value = serde_json::from_str(&hub_raw).unwrap_or_else(|_| json!({}));
        let Some(obj) = hub_val.as_object_mut() else {
            continue;
        };
        let mut emp_changed = false;

        if let Some(track_val) = obj.get_mut("primary_track")
            && !track_val.is_null()
        {
            match strip_pool_from_track_value(track_val, dead_pool) {
                TrackCleanupOutcome::Unchanged => {}
                TrackCleanupOutcome::Updated { .. } => emp_changed = true,
                TrackCleanupOutcome::Cleared => {
                    *track_val = Value::Null;
                    emp_changed = true;
                }
            }
        }

        if let Some(steps_val) = obj.get_mut("step_assignments")
            && let Ok(mut steps) = serde_json::from_value::<Vec<Value>>(steps_val.clone())
            && clean_step_assignments(&mut steps, dead_pool)
        {
            *steps_val = Value::Array(steps);
            emp_changed = true;
        }

        if let Some(usage) = obj.get_mut("usage_priority")
            && usage.get("mode").and_then(Value::as_str) == Some("pinned")
            && usage
                .get("pool_id")
                .and_then(Value::as_str)
                .is_some_and(|p| p == dead_pool || p.trim().is_empty())
        {
            *usage = json!({ "mode": "matrix" });
            emp_changed = true;
        }

        if emp_changed {
            tx.execute(
                "UPDATE employees SET model_hub_json = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![hub_val.to_string(), now, &emp_id],
            )?;
        }
    }

    Ok(())
}

pub(super) fn delete_endpoint_tx(
    db: &OsDb,
    eid: String,
) -> Result<Option<Option<String>>, os_db::DbError> {
    db.write_transaction(|tx| {
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT pool_id, credential_ref FROM pool_endpoints WHERE id = ?1",
                [&eid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((pool_id, cred_ref)) = row else {
            return Ok(None);
        };

        tx.execute("DELETE FROM pool_endpoints WHERE id = ?1", [&eid])?;
        super::store::bump_config_version_if_present_tx(tx)?;

        let remaining_in_pool: i64 = tx.query_row(
            "SELECT COUNT(*) FROM pool_endpoints WHERE pool_id = ?1",
            [&pool_id],
            |r| r.get(0),
        )?;

        if remaining_in_pool == 0 {
            cleanup_orphaned_pool_references_tx(tx, &pool_id)?;
        }

        let still_referenced: bool = if cred_ref.trim().is_empty() {
            true
        } else {
            let cnt: i64 = tx.query_row(
                "SELECT COUNT(*) FROM pool_endpoints WHERE credential_ref = ?1",
                [&cred_ref],
                |r| r.get(0),
            )?;
            cnt > 0
        };

        Ok(Some((!still_referenced).then_some(cred_ref)))
    })
}

// Rust guideline compliant 2026-10-09

use os_core::time::now_ms;
use os_db::{ComboHub, Employee, OsDb, rusqlite::OptionalExtension, rusqlite::params};
use os_runtime::AgentRuntime;

use super::{combo_hub_to_record, employee_lock_key, snapshot_endpoints_async};
use crate::{
    MeridianApp,
    dto::{ModelCombinationHub, ThreadSummary, UsagePriority},
    error::AppError,
    turn_service::{thread_summary_from_db, validate_execution_track},
};

impl MeridianApp {
    /// IPC #69: `switch_thread_combo_hub`
    pub async fn switch_thread_combo_hub(
        &self,
        thread_id: &str,
        combo_hub_id: Option<&str>,
        persist_for_employee_id: Option<&str>,
        usage_priority: Option<UsagePriority>,
        pinned_pool_id: Option<&str>,
    ) -> Result<ThreadSummary, AppError> {
        let tid = thread_id.trim().to_string();
        if tid.is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id must not be empty".into(),
            ));
        }
        let hub_id = combo_hub_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let emp_id = persist_for_employee_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let usage_priority = match usage_priority {
            Some(UsagePriority::Pinned { pool_id }) => {
                let trimmed = pool_id.trim();
                if trimmed.is_empty() {
                    return Err(AppError::InvalidArgument(
                        "pinned usage_priority requires non-empty pool_id".into(),
                    ));
                }
                Some(UsagePriority::Pinned {
                    pool_id: trimmed.to_string(),
                })
            }
            other => other,
        };
        let explicit_pinned = pinned_pool_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let app = self.clone();
        tokio::spawn(async move {
            app.switch_thread_combo_hub_supervised(
                tid,
                hub_id,
                emp_id,
                usage_priority,
                explicit_pinned,
            )
            .await
        })
        .await
        .map_err(|e| AppError::Runtime(format!("switch thread combo hub task failed: {e}")))?
    }

    async fn switch_thread_combo_hub_supervised(
        &self,
        tid: String,
        hub_id: Option<String>,
        emp_id: Option<String>,
        usage_priority: Option<UsagePriority>,
        explicit_pinned: Option<String>,
    ) -> Result<ThreadSummary, AppError> {
        // Lock ordering: employee identity lock (when persisting to employee) -> per-thread config lock.
        let _employee_lock = match emp_id.as_deref() {
            Some(eid) => Some(self.lock_thread_config(&employee_lock_key(eid)).await),
            None => None,
        };
        let _thread_lock = self.lock_thread_config(&tid).await;

        let (endpoints, healthy_endpoints) = snapshot_endpoints_async(&self.pool_router).await?;

        let db = self.db.clone();
        let quota_guards = self.quota_guards.clone();
        let hub_id_q = hub_id;
        let tid_q = tid.clone();
        let usage_clone = usage_priority;
        let pinned_clone = explicit_pinned;
        let emp_clone = emp_id;

        let (updated_row, hub_record, effective_track, missing_notice) =
            tokio::task::spawn_blocking(move || {
                let mut tx_app_err: Option<AppError> = None;
                let tx_res = db.write_transaction(|tx| {
                    OsDb::ensure_config_schema_conn(tx)?;
                    let mut thread = match tx
                        .query_row("SELECT * FROM threads WHERE id = ?1", [&tid_q], os_db::Thread::read)
                        .optional()?
                    {
                        Some(t) => t,
                        None => {
                            tx_app_err = Some(AppError::NotFound(format!("thread `{tid_q}` not found")));
                            return Err(os_db::DbError::InvalidData("not found".into()));
                        }
                    };
                    if thread.employee_id.is_none() {
                        crate::config_resolver::claim_unowned_thread_if_unique_tx(tx, &mut thread)?;
                    }

                    if let Some(ref employee_id) = emp_clone {
                        let Some(emp) = tx
                            .query_row(
                                "SELECT * FROM employees WHERE id = ?1",
                                [employee_id],
                                Employee::read,
                            )
                            .optional()?
                        else {
                            tx_app_err =
                                Some(AppError::NotFound(format!("employee `{employee_id}` not found")));
                            return Err(os_db::DbError::InvalidData("not found".into()));
                        };
                        if emp.view_kind != thread.studio_id {
                            tx_app_err = Some(AppError::InvalidArgument(format!(
                                "employee `{employee_id}` studio `{}` does not match thread studio `{}`",
                                emp.view_kind, thread.studio_id
                            )));
                            return Err(os_db::DbError::InvalidData("studio mismatch".into()));
                        }
                        if emp
                            .workspace_id
                            .as_deref()
                            .is_some_and(|wid| wid != thread.workspace_id)
                        {
                            tx_app_err = Some(AppError::InvalidArgument(format!(
                                "employee `{employee_id}` belongs to a different workspace than thread `{tid_q}`"
                            )));
                            return Err(os_db::DbError::InvalidData("workspace mismatch".into()));
                        }
                        if thread.employee_id.as_deref() != Some(employee_id.as_str()) {
                            let msg = if thread.employee_id.is_none() {
                                format!(
                                    "thread `{tid_q}` has no unique employee owner; cannot persist settings for `{employee_id}`"
                                )
                            } else {
                                format!("thread `{tid_q}` is owned by a different employee")
                            };
                            tx_app_err = Some(AppError::InvalidArgument(msg));
                            return Err(os_db::DbError::InvalidData(
                                "employee ownership mismatch".into(),
                            ));
                        }
                    }

                    let hub_record = match &hub_id_q {
                        Some(cid) => {
                            let Some(row) = tx
                                .query_row(
                                    "SELECT * FROM combo_hubs WHERE id = ?1",
                                    [cid],
                                    ComboHub::read,
                                )
                                .optional()?
                            else {
                                tx_app_err =
                                    Some(AppError::NotFound(format!("combo_hub `{cid}` not found")));
                                return Err(os_db::DbError::InvalidData("not found".into()));
                            };
                            match combo_hub_to_record(row) {
                                Ok(record) => {
                                    if let Some(ref track) = record.primary_track
                                        && let Err(err) = validate_execution_track(track)
                                    {
                                        tx_app_err = Some(err);
                                        return Err(os_db::DbError::InvalidData("invalid track".into()));
                                    }
                                    Some(record)
                                }
                                Err(err) => {
                                    tx_app_err = Some(err);
                                    return Err(os_db::DbError::InvalidData("corrupt combo hub".into()));
                                }
                            }
                        }
                        None => None,
                    };

                    let now = now_ms();
                    let combo_hub_explicit = i64::from(hub_id_q.is_some());
                    tx.execute(
                        "UPDATE threads SET combo_hub_id = ?1, combo_hub_explicit = ?2, updated_at_ms = ?3 WHERE id = ?4",
                        params![hub_id_q.as_deref(), combo_hub_explicit, now, &tid_q],
                    )?;
                    tx.execute(
                        "DELETE FROM config_notices WHERE scope_kind = 'thread' AND scope_id = ?1",
                        [&tid_q],
                    )?;

                    if let Some(ref usage) = usage_clone {
                        let usage_json = serde_json::to_string(usage).map_err(|e| {
                            os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                                Box::new(e),
                            ))
                        })?;
                        tx.execute(
                            "UPDATE threads
                             SET usage_priority_json = ?1, usage_priority_explicit = 1, updated_at_ms = ?2
                             WHERE id = ?3",
                            params![usage_json, now, &tid_q],
                        )?;
                        if pinned_clone.is_none() {
                            let derived_pinned = match usage {
                                UsagePriority::Pinned { pool_id } => Some(pool_id.as_str()),
                                UsagePriority::Matrix => None,
                            };
                            tx.execute(
                                "UPDATE threads SET pinned_pool_id = ?1, updated_at_ms = ?2 WHERE id = ?3",
                                params![derived_pinned, now, &tid_q],
                            )?;
                        }
                    }

                    if let Some(ref pid) = pinned_clone {
                        tx.execute(
                            "UPDATE threads SET pinned_pool_id = ?1, updated_at_ms = ?2 WHERE id = ?3",
                            params![pid, now, &tid_q],
                        )?;
                    }

                    if let Some(ref employee_id) = emp_clone {
                        let raw_hub: String = tx.query_row(
                            "SELECT model_hub_json FROM employees WHERE id = ?1",
                            [employee_id],
                            |r| r.get(0),
                        )?;
                        let next_model_hub_json = if let Some(ref usage) = usage_clone {
                            let mut hub_cfg: ModelCombinationHub = serde_json::from_str(&raw_hub)
                                .map_err(|e| {
                                    tx_app_err = Some(AppError::Database(format!(
                                        "corrupt employee `{employee_id}` model_hub_json: {e}"
                                    )));
                                    os_db::DbError::InvalidData(
                                        "corrupt employee model_hub_json".into(),
                                    )
                                })?;
                            hub_cfg.usage_priority = usage.clone();
                            serde_json::to_string(&hub_cfg).map_err(|e| {
                                os_db::DbError::Sqlite(
                                    os_db::rusqlite::Error::ToSqlConversionFailure(Box::new(e)),
                                )
                            })?
                        } else {
                            raw_hub
                        };
                        tx.execute(
                            "UPDATE employees SET combo_hub_id = ?1, model_hub_json = ?2, updated_at_ms = ?3 WHERE id = ?4",
                            params![hub_id_q.as_deref(), next_model_hub_json, now, employee_id],
                        )?;
                        tx.execute(
                            "DELETE FROM config_notices WHERE scope_kind = 'employee' AND scope_id = ?1",
                            [employee_id],
                        )?;
                    }

                    let preserve_existing_track = hub_record
                        .as_ref()
                        .is_some_and(|h| h.primary_track.is_none())
                        && usage_clone.is_none()
                        && pinned_clone.is_none();

                    let next_track = if preserve_existing_track {
                        match serde_json::from_str::<os_runtime::ExecutionTrack>(&thread.track_json) {
                            Ok(existing) => existing,
                            Err(_) => {
                                let plan = crate::config_resolver::resolve_thread_effective_track_tx(
                                    tx,
                                    &endpoints,
                                    Some(healthy_endpoints.clone()),
                                    Some(&quota_guards),
                                    &tid_q,
                                )
                                .map_err(|e| {
                                    let err = AppError::Runtime(e.to_string());
                                    tx_app_err = Some(err);
                                    os_db::DbError::InvalidData("resolve track failed".into())
                                })?;
                                let encoded_track = serde_json::to_string(&plan.track).map_err(|e| {
                                    os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                                        Box::new(e),
                                    ))
                                })?;
                                tx.execute(
                                    "UPDATE threads SET track_json = ?1, updated_at_ms = ?2 WHERE id = ?3",
                                    params![encoded_track, now, &tid_q],
                                )?;
                                plan.track
                            }
                        }
                    } else {
                        let plan = crate::config_resolver::resolve_thread_effective_track_tx(
                            tx,
                            &endpoints,
                            Some(healthy_endpoints.clone()),
                            Some(&quota_guards),
                            &tid_q,
                        )
                        .map_err(|e| {
                            let err = AppError::Runtime(e.to_string());
                            tx_app_err = Some(err);
                            os_db::DbError::InvalidData("resolve track failed".into())
                        })?;

                        let encoded_track = serde_json::to_string(&plan.track).map_err(|e| {
                            os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                                Box::new(e),
                            ))
                        })?;
                        tx.execute(
                            "UPDATE threads SET track_json = ?1, updated_at_ms = ?2 WHERE id = ?3",
                            params![encoded_track, now, &tid_q],
                        )?;
                        plan.track
                    };
                    let _ = OsDb::bump_config_version_conn(tx)?;
                    let updated_row = tx.query_row(
                        "SELECT * FROM threads WHERE id = ?1",
                        [&tid_q],
                        os_db::Thread::read,
                    )?;
                    let missing_notice = OsDb::get_config_notice_conn(tx, "thread", &tid_q)?;
                    Ok((updated_row, hub_record, next_track, missing_notice))
                });
                match tx_res {
                    Ok(ok) => Ok::<_, AppError>(ok),
                    Err(err) => Err(tx_app_err.unwrap_or_else(|| AppError::from(err))),
                }
            })
            .await
            .map_err(|e| AppError::Runtime(format!("switch thread combo hub failed: {e}")))??;

        #[cfg(test)]
        self.maybe_pause_after_commit().await;

        if let Some(ref hub) = hub_record {
            for slot in &hub.step_assignments {
                crate::register_fallback_guard(
                    &self.quota_guards,
                    &slot.primary_pool_id,
                    &slot.fallback_pool_ids,
                );
            }
        }
        crate::sync_track_quota_guard(&self.quota_guards, &effective_track);
        self.runtime
            .sync_cached_track(&tid, effective_track)
            .await?;

        thread_summary_from_db(updated_row, missing_notice)
    }
}

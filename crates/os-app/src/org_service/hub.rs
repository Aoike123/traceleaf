// Rust guideline compliant 2026-10-09

use std::collections::HashSet;

use os_core::time::now_ms;
use os_db::{ComboHub, OsDb, rusqlite::params};
use os_runtime::{AgentRuntime, ExecutionTrack};
use uuid::Uuid;

use super::{
    MAX_THREAD_LOCK_RETRIES, binding_to_dto, combo_hub_to_record, snapshot_endpoints_async,
};
use crate::{
    MeridianApp,
    dto::{ComboHubRecord, MethodComboBinding, UpsertComboHubRequest},
    error::AppError,
    turn_service::validate_execution_track,
};

impl MeridianApp {
    /// IPC #65: `list_combo_hubs`
    pub async fn list_combo_hubs(&self) -> Result<Vec<ComboHubRecord>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            db.list_combo_hubs()?
                .into_iter()
                .map(combo_hub_to_record)
                .collect::<Result<Vec<_>, _>>()
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list combo hubs failed: {e}")))?
    }

    /// IPC #66: `upsert_combo_hub`
    pub async fn upsert_combo_hub(
        &self,
        request: UpsertComboHubRequest,
    ) -> Result<ComboHubRecord, AppError> {
        let name = request.name.trim().to_string();
        if name.is_empty() {
            return Err(AppError::InvalidArgument(
                "combo hub name must not be empty".into(),
            ));
        }
        if let Some(ref track) = request.primary_track {
            validate_execution_track(track)?;
        }
        let app = self.clone();
        tokio::spawn(async move {
            let db = app.db.clone();
            let record = tokio::task::spawn_blocking(move || {
                let now = now_ms();
                let id = request
                    .id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("hub_{}", Uuid::new_v4().simple()));
                let existing = db.combo_hub(&id)?;
                let primary_track_json = match request.primary_track {
                    Some(ref track) => serde_json::to_string(track)
                        .map_err(|e| AppError::InvalidArgument(e.to_string()))?,
                    None => "null".to_string(),
                };
                let step_assignments_json = serde_json::to_string(&request.step_assignments)
                    .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
                let row = ComboHub {
                    id,
                    name,
                    description: request.description,
                    primary_track_json,
                    step_assignments_json,
                    param_priority: request.param_priority.as_str().to_string(),
                    is_builtin: existing.as_ref().is_some_and(|h| h.is_builtin),
                    created_at_ms: existing.as_ref().map_or(now, |h| h.created_at_ms),
                    updated_at_ms: now,
                };
                db.save_combo_hub(&row)?;
                let _ = db.bump_config_version()?;
                combo_hub_to_record(row)
            })
            .await
            .map_err(|e| AppError::Runtime(format!("upsert combo hub failed: {e}")))??;

            if let Some(track) = record.primary_track.as_ref() {
                crate::sync_track_quota_guard(&app.quota_guards, track);
            }
            for slot in &record.step_assignments {
                crate::register_fallback_guard(
                    &app.quota_guards,
                    &slot.primary_pool_id,
                    &slot.fallback_pool_ids,
                );
            }
            Ok(record)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("upsert combo hub task failed: {e}")))?
    }

    /// IPC #67: `delete_combo_hub`
    pub async fn delete_combo_hub(&self, id: &str) -> Result<(), AppError> {
        let hub_id = id.trim().to_string();
        if hub_id.is_empty() {
            return Err(AppError::InvalidArgument(
                "combo hub id must not be empty".into(),
            ));
        }
        let app = self.clone();
        tokio::spawn(async move { app.delete_combo_hub_supervised(hub_id).await })
            .await
            .map_err(|e| AppError::Runtime(format!("delete combo hub task failed: {e}")))?
    }

    async fn delete_combo_hub_supervised(&self, hub_id: String) -> Result<(), AppError> {
        let mut locked_tids: Vec<String> = {
            let db = self.db.clone();
            let hid = hub_id.clone();
            tokio::task::spawn_blocking(move || {
                db.with_conn(|conn| OsDb::combo_hub_affected_threads_conn(conn, &hid))
            })
            .await
            .map_err(|e| AppError::Runtime(format!("query hub threads failed: {e}")))??
        };

        for attempt in 0..MAX_THREAD_LOCK_RETRIES {
            locked_tids.sort();
            locked_tids.dedup();
            let mut thread_locks = Vec::with_capacity(locked_tids.len());
            for tid in &locked_tids {
                thread_locks.push(self.lock_thread_config(tid).await);
            }

            let (endpoints, healthy_endpoints) =
                snapshot_endpoints_async(&self.pool_router).await?;

            let db = self.db.clone();
            let hid = hub_id.clone();
            let qg = self.quota_guards.clone();
            let locked_set_owned = locked_tids.clone();

            enum DeleteHubOutcome {
                Committed(Vec<(String, ExecutionTrack)>),
                RetryWithLocks(Vec<String>),
            }

            let outcome = tokio::task::spawn_blocking(move || {
                let locked_set: HashSet<&str> =
                    locked_set_owned.iter().map(String::as_str).collect();
                let mut tx_app_err: Option<AppError> = None;
                let mut retry_tids: Option<Vec<String>> = None;
                let res = db.write_transaction(|tx| {
                    let current_affected = OsDb::combo_hub_affected_threads_conn(tx, &hid)?;
                    if current_affected
                        .iter()
                        .any(|tid| !locked_set.contains(tid.as_str()))
                    {
                        retry_tids = Some(current_affected);
                        return Err(os_db::DbError::Conflict("retry thread locks".into()));
                    }

                    let Some(affected_threads) = OsDb::delete_custom_combo_hub_tx(tx, &hid)?
                    else {
                        tx_app_err =
                            Some(AppError::NotFound(format!("combo_hub `{hid}` not found")));
                        return Err(os_db::DbError::InvalidData("not found".into()));
                    };

                    let mut updated = Vec::with_capacity(affected_threads.len());
                    for tid_q in affected_threads {
                        let plan = crate::config_resolver::resolve_thread_effective_track_tx(
                            tx,
                            &endpoints,
                            Some(healthy_endpoints.clone()),
                            Some(&qg),
                            &tid_q,
                        )
                        .map_err(|e| os_db::DbError::InvalidData(e.to_string()))?;
                        let encoded = serde_json::to_string(&plan.track).map_err(|e| {
                            os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                                Box::new(e),
                            ))
                        })?;
                        tx.execute(
                            "UPDATE threads SET track_json = ?1, updated_at_ms = max(updated_at_ms, ?2) WHERE id = ?3",
                            params![encoded, now_ms(), &tid_q],
                        )?;
                        updated.push((tid_q, plan.track));
                    }
                    Ok(updated)
                });
                if let Some(next_tids) = retry_tids {
                    return Ok::<_, AppError>(DeleteHubOutcome::RetryWithLocks(next_tids));
                }
                match res {
                    Ok(updated) => Ok(DeleteHubOutcome::Committed(updated)),
                    Err(os_db::DbError::Conflict(msg)) => {
                        Err(tx_app_err.unwrap_or(AppError::InvalidArgument(msg)))
                    }
                    Err(err) => Err(tx_app_err.unwrap_or_else(|| AppError::from(err))),
                }
            })
            .await
            .map_err(|e| AppError::Runtime(format!("delete combo hub failed: {e}")))??;

            match outcome {
                DeleteHubOutcome::RetryWithLocks(next_tids) => {
                    drop(thread_locks);
                    locked_tids = next_tids;
                    if attempt + 1 >= MAX_THREAD_LOCK_RETRIES {
                        return Err(AppError::Conflict(
                            "delete_combo_hub exceeded thread lock retry limit under concurrent thread binding".into(),
                        ));
                    }
                }
                DeleteHubOutcome::Committed(updated_tracks) => {
                    if !updated_tracks.is_empty() {
                        #[cfg(test)]
                        self.maybe_pause_after_commit().await;
                    }
                    for (tid, plan) in updated_tracks {
                        crate::sync_track_quota_guard(&self.quota_guards, &plan);
                        if !self.runtime.evict_thread(&tid).await {
                            self.runtime.sync_cached_track(&tid, plan).await?;
                        }
                    }
                    drop(thread_locks);
                    return Ok(());
                }
            }
        }
        unreachable!("loop returns on commit or retry cap")
    }

    /// IPC #68: `link_method_combo_hub`
    pub async fn link_method_combo_hub(
        &self,
        method_id: &str,
        combo_hub_id: &str,
        is_recommended: Option<bool>,
        sort_order: Option<i32>,
        unlink: Option<bool>,
    ) -> Result<Vec<MethodComboBinding>, AppError> {
        let mid = method_id.trim().to_string();
        let cid = combo_hub_id.trim().to_string();
        if mid.is_empty() || cid.is_empty() {
            return Err(AppError::InvalidArgument(
                "method_id and combo_hub_id must not be empty".into(),
            ));
        }
        let do_unlink = unlink.unwrap_or(false);
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            if !do_unlink {
                if db.sop_method(&mid)?.is_none() {
                    return Err(AppError::NotFound(format!("method `{mid}` not found")));
                }
                if db.combo_hub(&cid)?.is_none() {
                    return Err(AppError::NotFound(format!("combo_hub `{cid}` not found")));
                }
            }
            let rows = db.set_method_combo_binding(
                &mid,
                &cid,
                is_recommended.unwrap_or(true),
                i64::from(sort_order.unwrap_or(0)),
                do_unlink,
            )?;
            let _ = db.bump_config_version()?;
            Ok::<_, AppError>(rows.into_iter().map(binding_to_dto).collect())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("link method combo hub failed: {e}")))?
    }
}

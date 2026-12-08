use std::path::PathBuf;

use os_db::{OsDb, rusqlite::OptionalExtension};
use os_runtime::{
    AgentRuntime, CreateThreadSpec, ExecutionTrack, RuntimeEvent, SteerMessage, ThreadHandle,
    TurnInput,
};

use crate::{
    MeridianApp,
    dto::{SendTurnResult, ThreadHistoryView, ThreadNodeView, ThreadSummary, UsagePriority},
    error::AppError,
};

pub(super) fn thread_summary_from_db(
    row: os_db::Thread,
    missing_combo_hub: Option<String>,
) -> Result<ThreadSummary, AppError> {
    let track: ExecutionTrack = serde_json::from_str(&row.track_json)
        .map_err(|e| AppError::Runtime(format!("corrupt thread track_json: {e}")))?;
    let usage_priority: UsagePriority = serde_json::from_str(&row.usage_priority_json)
        .map_err(|e| AppError::Database(format!("corrupt thread usage_priority_json: {e}")))?;
    Ok(ThreadSummary {
        id: row.id,
        workspace_id: row.workspace_id,
        studio_id: row.studio_id,
        parent_thread_id: row.parent_thread_id,
        role_id: row.role_id,
        title: row.title,
        active_leaf_id: row.active_leaf_id,
        track,
        ext_session_id: row.ext_session_id,
        isolation_ref: row.isolation_ref,
        status: row.status,
        archived: row.archived,
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
        combo_hub_id: row.combo_hub_id,
        employee_id: row.employee_id,
        usage_priority,
        usage_priority_explicit: row.usage_priority_explicit,
        pinned_pool_id: row.pinned_pool_id,
        missing_combo_hub,
    })
}

pub(crate) async fn registered_root(
    db: &OsDb,
    workspace_id: &str,
    studio_id: &str,
) -> Result<PathBuf, AppError> {
    let ws_id = workspace_id.to_owned();
    let workspace = db
        .run(move |conn| {
            conn.query_row(
                "SELECT id, studio_id, root_path FROM workspaces WHERE id = ?1",
                [&ws_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(os_db::DbError::from)
        })
        .await?
        .ok_or_else(|| AppError::NotFound(format!("workspace `{workspace_id}` not found")))?;

    if workspace.1 != studio_id {
        return Err(AppError::InvalidArgument(
            "workspace belongs to a different studio".into(),
        ));
    }
    Ok(PathBuf::from(workspace.2))
}

pub(crate) fn validate_execution_track(track: &ExecutionTrack) -> Result<(), AppError> {
    match track {
        ExecutionTrack::Native { pool_id, model, .. } => {
            if pool_id.trim().is_empty() || model.trim().is_empty() {
                return Err(AppError::InvalidArgument(
                    "Native track requires non-empty pool_id and model".into(),
                ));
            }
        }
        ExecutionTrack::ExternalCli { pool_id, .. } => {
            if pool_id.trim().is_empty() {
                return Err(AppError::InvalidArgument(
                    "ExternalCli track requires non-empty pool_id".into(),
                ));
            }
        }
        ExecutionTrack::Adaptive { pool_chain, .. } => {
            if pool_chain.is_empty() || pool_chain.iter().any(|p| p.trim().is_empty()) {
                return Err(AppError::InvalidArgument(
                    "Adaptive track requires non-empty pool_id entries in pool_chain".into(),
                ));
            }
        }
    }
    Ok(())
}

impl MeridianApp {
    pub async fn create_thread(
        &self,
        mut spec: CreateThreadSpec,
    ) -> Result<ThreadHandle, AppError> {
        if spec.workspace_id.trim().is_empty() || spec.studio_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "workspace_id and studio_id must not be empty".into(),
            ));
        }
        registered_root(&self.db, &spec.workspace_id, &spec.studio_id).await?;
        if let Some(ref raw_emp_id) = spec.employee_id {
            let trimmed = raw_emp_id.trim().to_string();
            if trimmed.is_empty() {
                spec.employee_id = None;
            } else {
                let db = self.db.clone();
                let eid = trimmed.clone();
                let studio_id = spec.studio_id.clone();
                let workspace_id = spec.workspace_id.clone();
                let caller_role = spec.role_id.trim().to_string();
                let hub_check = spec.combo_hub_id.clone();
                let derived_role = tokio::task::spawn_blocking(move || {
                    db.with_conn(|conn| {
                        let emp = conn
                            .query_row(
                                "SELECT * FROM employees WHERE id = ?1",
                                [&eid],
                                os_db::Employee::read,
                            )
                            .optional()?;
                        let Some(emp) = emp else {
                            return Ok(Err(AppError::NotFound(format!("employee `{eid}` not found"))));
                        };
                        if emp.view_kind != studio_id {
                            return Ok(Err(AppError::InvalidArgument(format!(
                                "employee `{eid}` studio `{}` does not match thread studio `{studio_id}`",
                                emp.view_kind
                            ))));
                        }
                        if emp.workspace_id.as_deref().is_some_and(|w| w != workspace_id) {
                            return Ok(Err(AppError::InvalidArgument(format!(
                                "employee `{eid}` belongs to a different workspace than thread"
                            ))));
                        }
                        if !caller_role.is_empty() && caller_role != emp.role_id {
                            return Ok(Err(AppError::Unauthorized(format!(
                                "caller role_id `{caller_role}` does not match employee `{eid}` role `{}`",
                                emp.role_id
                            ))));
                        }
                        if let Some(ref cid) = hub_check
                            && !cid.trim().is_empty()
                        {
                            let exists: bool = conn.query_row(
                                "SELECT EXISTS(SELECT 1 FROM combo_hubs WHERE id = ?1)",
                                [cid.trim()],
                                |r| r.get(0),
                            )?;
                            if !exists {
                                return Ok(Err(AppError::NotFound(format!(
                                    "combo_hub `{}` not found",
                                    cid.trim()
                                ))));
                            }
                        }
                        Ok(Ok(emp.role_id))
                    })
                    .map_err(AppError::from)?
                })
                .await
                .map_err(|e| AppError::Runtime(format!("validate employee_id failed: {e}")))??;
                spec.employee_id = Some(trimmed);
                spec.role_id = derived_role;
            }
        }
        if spec.role_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "role_id must not be empty".into(),
            ));
        }
        validate_execution_track(&spec.track)?;
        if let Some(ref pinned) = spec.pinned_pool_id
            && !pinned.trim().is_empty()
            && !track_compatible_with_pin(&spec.track, pinned.trim())
        {
            return Err(AppError::Conflict(format!(
                "pinned_pool_conflict: track does not match pinned_pool_id `{}`",
                pinned.trim()
            )));
        }
        if let Some(UsagePriority::Pinned { ref pool_id }) = spec.usage_priority {
            if pool_id.trim().is_empty() {
                return Err(AppError::InvalidArgument(
                    "usage_priority.pinned pool_id must not be empty".into(),
                ));
            }
            if !track_compatible_with_pin(&spec.track, pool_id.trim()) {
                return Err(AppError::Conflict(format!(
                    "pinned_pool_conflict: track does not match usage_priority pinned `{}`",
                    pool_id.trim()
                )));
            }
        }
        crate::sync_track_quota_guard(&self.quota_guards, &spec.track);
        #[cfg(test)]
        self.maybe_pause_before_create_thread().await;
        Ok(self.runtime.create_thread(spec).await?)
    }

    pub async fn fork_thread(
        &self,
        thread_id: &str,
        from_node_id: &str,
        title: Option<String>,
    ) -> Result<ThreadHandle, AppError> {
        if thread_id.trim().is_empty() || from_node_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id and from_node_id must not be empty".into(),
            ));
        }
        let tid = thread_id.to_owned();
        let node_id = from_node_id.to_owned();
        let belongs = self
            .db
            .run(move |conn| {
                conn.query_row(
                    "SELECT thread_id FROM thread_nodes WHERE id = ?1",
                    [&node_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;
        if belongs.as_deref() != Some(thread_id) {
            return Err(AppError::NotFound(format!(
                "node `{from_node_id}` not found in thread `{thread_id}`"
            )));
        }

        let handle = self.runtime.fork_thread(&tid, from_node_id, title).await?;
        let child_id = handle.thread_id.clone();
        let fork_leaf = handle.active_leaf_id.clone();
        self.db
            .write_async(move |tx| {
                let changed = tx.execute(
                    "UPDATE threads SET status='idle' WHERE id=?1 AND archived=0 AND active_leaf_id IS ?2",
                    (&child_id, fork_leaf),
                )?;
                if changed != 1 {
                    return Err(os_db::DbError::Conflict(format!("forked thread `{child_id}` changed")));
                }
                Ok(())
            })
            .await?;
        Ok(handle)
    }

    pub async fn send_turn(
        &self,
        thread_id: &str,
        input: TurnInput,
    ) -> Result<SendTurnResult, AppError> {
        if thread_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id must not be empty".into(),
            ));
        }
        if input.text.trim().is_empty() && input.image_paths.is_empty() {
            return Err(AppError::InvalidArgument(
                "turn input requires text or image_paths".into(),
            ));
        }

        let _thread_lock = self.lock_thread_config(thread_id.trim()).await;
        let tid = thread_id.to_owned();
        let thread = self
            .db
            .run(move |conn| {
                conn.query_row(
                    "SELECT workspace_id, studio_id, track_json, archived FROM threads WHERE id = ?1",
                    [&tid],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, bool>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?
            .ok_or_else(|| AppError::NotFound(format!("thread `{thread_id}` not found")))?;

        let (workspace_id, studio_id, track_json, archived) = thread;
        if archived {
            return Err(AppError::InvalidArgument(format!(
                "thread `{thread_id}` is archived"
            )));
        }
        registered_root(&self.db, &workspace_id, &studio_id).await?;
        let track: ExecutionTrack = serde_json::from_str(&track_json)
            .map_err(|e| AppError::Runtime(format!("corrupt thread track_json: {e}")))?;

        let turn_id = self.runtime.send_turn(thread_id, input).await?;

        let tid_q = thread_id.to_owned();
        let turn_q = turn_id.clone();
        let (user_node_id, parent_node_id, turn_seq) = self
            .db
            .run(move |conn| {
                conn.query_row(
                    "SELECT id, parent_node_id, turn_seq
                     FROM thread_nodes
                     WHERE thread_id = ?1
                       AND json_extract(payload_json, '$.turn_id') = ?2
                       AND json_extract(payload_json, '$.role') = 'user'
                     ORDER BY turn_seq DESC LIMIT 1",
                    os_db::rusqlite::params![&tid_q, &turn_q],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, i64>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?
            .ok_or_else(|| {
                AppError::Database(format!(
                    "admitted user node missing for thread `{thread_id}` turn `{turn_id}`"
                ))
            })?;

        Ok(SendTurnResult {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.clone(),
            user_node_id,
            turn_seq,
            event: RuntimeEvent::TurnStarted {
                thread_id: thread_id.to_owned(),
                turn_id,
                parent_node_id,
                track,
            },
        })
    }

    pub async fn steer_turn(&self, thread_id: &str, message: SteerMessage) -> Result<(), AppError> {
        self.runtime
            .steer(thread_id, message)
            .await
            .map_err(AppError::from)
    }

    pub async fn cancel_turn(&self, thread_id: &str) -> Result<(), AppError> {
        self.runtime.cancel(thread_id).await.map_err(AppError::from)
    }

    /// IPC #54: `switch_track`
    pub async fn switch_track(
        &self,
        thread_id: &str,
        track: ExecutionTrack,
        unpin_pool: Option<bool>,
    ) -> Result<ThreadSummary, AppError> {
        if thread_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id must not be empty".into(),
            ));
        }
        validate_execution_track(&track)?;
        let tid = thread_id.trim().to_owned();
        let _thread_lock = self.lock_thread_config(&tid).await;
        validate_execution_track(&track)?;
        crate::sync_track_quota_guard(&self.quota_guards, &track);

        let db = self.db.clone();
        let tid_q = tid.clone();
        let track_clone = track.clone();
        let unpin = unpin_pool.unwrap_or(false);
        let (row, missing) = tokio::task::spawn_blocking(move || {
            let mut tx_app_err: Option<AppError> = None;
            let res = db.write_transaction(|tx| {
                let Some(existing) = tx
                    .query_row(
                        "SELECT * FROM threads WHERE id = ?1",
                        [&tid_q],
                        os_db::Thread::read,
                    )
                    .optional()?
                else {
                    tx_app_err = Some(AppError::NotFound(format!("thread `{tid_q}` not found")));
                    return Err(os_db::DbError::InvalidData("not found".into()));
                };

                let encoded_track = serde_json::to_string(&track_clone).map_err(|e| {
                    os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                        Box::new(e),
                    ))
                })?;
                let now = os_core::time::now_ms();

                if let Some(ref pinned) = existing.pinned_pool_id
                    && !pinned.trim().is_empty()
                {
                    if unpin {
                        let matrix_json =
                            serde_json::to_string(&UsagePriority::Matrix).map_err(|e| {
                                os_db::DbError::Sqlite(
                                    os_db::rusqlite::Error::ToSqlConversionFailure(Box::new(e)),
                                )
                            })?;
                        tx.execute(
                            "UPDATE threads
                             SET track_json = ?1,
                                 pinned_pool_id = NULL,
                                 usage_priority_json = ?2,
                                 usage_priority_explicit = 1,
                                 updated_at_ms = max(updated_at_ms, ?3)
                             WHERE id = ?4",
                            os_db::rusqlite::params![encoded_track, matrix_json, now, &tid_q],
                        )?;
                    } else if !track_compatible_with_pin(&track_clone, pinned.trim()) {
                        tx_app_err = Some(AppError::Conflict(format!(
                            "pinned_pool_conflict: thread `{tid_q}` is pinned to `{}`",
                            pinned.trim()
                        )));
                        return Err(os_db::DbError::Conflict("pinned_pool_conflict".into()));
                    } else {
                        tx.execute(
                            "UPDATE threads SET track_json = ?1, updated_at_ms = max(updated_at_ms, ?2) WHERE id = ?3",
                            os_db::rusqlite::params![encoded_track, now, &tid_q],
                        )?;
                    }
                } else {
                    tx.execute(
                        "UPDATE threads SET track_json = ?1, updated_at_ms = max(updated_at_ms, ?2) WHERE id = ?3",
                        os_db::rusqlite::params![encoded_track, now, &tid_q],
                    )?;
                }

                let row = tx.query_row(
                    "SELECT * FROM threads WHERE id = ?1",
                    [&tid_q],
                    os_db::Thread::read,
                )?;
                let missing = os_db::OsDb::get_config_notice_conn(tx, "thread", &tid_q)?;
                Ok((row, missing))
            });
            match res {
                Ok(ok) => Ok::<_, AppError>(ok),
                Err(err) => Err(tx_app_err.unwrap_or_else(|| AppError::from(err))),
            }
        })
        .await
        .map_err(|e| AppError::Runtime(format!("switch track failed: {e}")))??;

        self.runtime.sync_cached_track(&tid, track).await?;
        thread_summary_from_db(row, missing)
    }

    pub async fn list_thread_nodes(&self, thread_id: &str) -> Result<ThreadHistoryView, AppError> {
        if thread_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id must not be empty".into(),
            ));
        }
        let tid = thread_id.to_owned();
        let db = self.db.clone();
        let (thread_row, nodes, leaves, missing) = tokio::task::spawn_blocking(move || {
            let thread = db.thread(&tid)?;
            let nodes = db.list_thread_nodes(&tid)?;
            let leaves = db.list_branch_leaves(&tid)?;
            let missing = db.get_config_notice("thread", &tid)?;
            Ok::<_, os_db::DbError>((thread, nodes, leaves, missing))
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list thread nodes failed: {e}")))??;

        let thread = thread_row
            .ok_or_else(|| AppError::NotFound(format!("thread `{thread_id}` not found")))?;
        Ok(ThreadHistoryView {
            thread: thread_summary_from_db(thread, missing)?,
            nodes: nodes
                .into_iter()
                .map(|n| ThreadNodeView {
                    id: n.id,
                    thread_id: n.thread_id,
                    parent_node_id: n.parent_node_id,
                    turn_seq: n.turn_seq,
                    kind: n.kind,
                    payload_json: n.payload_json,
                    created_at_ms: n.created_at_ms,
                })
                .collect(),
            branch_leaves: leaves.into_iter().map(|l| l.id).collect(),
        })
    }

    pub async fn switch_branch(
        &self,
        thread_id: &str,
        leaf_node_id: &str,
    ) -> Result<ThreadSummary, AppError> {
        if thread_id.trim().is_empty() || leaf_node_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id and leaf_node_id must not be empty".into(),
            ));
        }

        let tid = thread_id.to_owned();
        let node_id = leaf_node_id.to_owned();
        let (thread_row, node_thread) = self
            .db
            .run(move |conn| {
                let thread = conn
                    .query_row("SELECT archived FROM threads WHERE id = ?1", [&tid], |r| {
                        r.get::<_, bool>(0)
                    })
                    .optional()
                    .map_err(os_db::DbError::from)?;
                let node_thread = conn
                    .query_row(
                        "SELECT thread_id FROM thread_nodes WHERE id = ?1",
                        [&node_id],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(os_db::DbError::from)?;
                Ok((thread, node_thread))
            })
            .await?;

        let archived = thread_row
            .ok_or_else(|| AppError::NotFound(format!("thread `{thread_id}` not found")))?;
        if archived {
            return Err(AppError::InvalidArgument(format!(
                "thread `{thread_id}` is archived"
            )));
        }
        if node_thread.as_deref() != Some(thread_id) {
            return Err(AppError::NotFound(format!(
                "node `{leaf_node_id}` not found in thread `{thread_id}`"
            )));
        }

        self.runtime.switch_branch(thread_id, leaf_node_id).await?;
        let tid = thread_id.to_owned();
        let db = self.db.clone();
        let (updated, missing) = tokio::task::spawn_blocking(move || {
            let row = db.thread(&tid)?;
            let missing = db.get_config_notice("thread", &tid)?;
            Ok::<_, os_db::DbError>((row, missing))
        })
        .await
        .map_err(|e| AppError::Runtime(format!("load thread failed: {e}")))??;
        let updated =
            updated.ok_or_else(|| AppError::NotFound(format!("thread `{thread_id}` not found")))?;
        thread_summary_from_db(updated, missing)
    }
}

fn track_compatible_with_pin(target: &ExecutionTrack, pinned: &str) -> bool {
    match target {
        ExecutionTrack::Native { pool_id, .. } | ExecutionTrack::ExternalCli { pool_id, .. } => {
            pool_id == pinned
        }
        ExecutionTrack::Adaptive { pool_chain, .. } => {
            pool_chain.len() == 1 && pool_chain[0] == pinned
        }
    }
}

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
                tokio::task::spawn_blocking(move || {
                    let emp = db
                        .employee(&eid)?
                        .ok_or_else(|| AppError::NotFound(format!("employee `{eid}` not found")))?;
                    if emp.view_kind != studio_id {
                        return Err(AppError::InvalidArgument(format!(
                            "employee `{eid}` studio `{}` does not match thread studio `{studio_id}`",
                            emp.view_kind
                        )));
                    }
                    if emp.workspace_id.as_deref().is_some_and(|w| w != workspace_id) {
                        return Err(AppError::InvalidArgument(format!(
                            "employee `{eid}` belongs to a different workspace than thread"
                        )));
                    }
                    Ok::<_, AppError>(())
                })
                .await
                .map_err(|e| AppError::Runtime(format!("validate employee_id failed: {e}")))??;
                spec.employee_id = Some(trimmed);
            }
        }
        crate::sync_track_quota_guard(&self.quota_guards, &spec.track);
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
    ) -> Result<ThreadSummary, AppError> {
        if thread_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id must not be empty".into(),
            ));
        }
        validate_execution_track(&track)?;
        let _thread_lock = self.lock_thread_config(thread_id.trim()).await;
        crate::sync_track_quota_guard(&self.quota_guards, &track);
        self.runtime.switch_track(thread_id, track).await?;
        let tid = thread_id.to_owned();
        let db = self.db.clone();
        let (row, missing) = tokio::task::spawn_blocking(move || {
            let row = db
                .thread(&tid)?
                .ok_or_else(|| AppError::NotFound(format!("thread `{tid}` not found")))?;
            let missing = db.get_config_notice("thread", &tid)?;
            Ok::<_, AppError>((row, missing))
        })
        .await
        .map_err(|e| AppError::Runtime(format!("reload thread failed: {e}")))??;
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

use std::path::PathBuf;

use os_db::{OsDb, rusqlite::OptionalExtension};
use os_runtime::{
    AgentRuntime, CreateThreadSpec, ExecutionTrack, RuntimeEvent, SteerMessage, ThreadHandle,
    TurnInput,
};

use crate::{MeridianApp, dto::SendTurnResult, error::AppError};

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

impl MeridianApp {
    pub async fn create_thread(&self, spec: CreateThreadSpec) -> Result<ThreadHandle, AppError> {
        if spec.workspace_id.trim().is_empty() || spec.studio_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "workspace_id and studio_id must not be empty".into(),
            ));
        }
        registered_root(&self.db, &spec.workspace_id, &spec.studio_id).await?;
        let handle = self.runtime.create_thread(spec).await?;
        let tid = handle.thread_id.clone();
        self.db
            .run(move |conn| {
                conn.execute("UPDATE threads SET status='idle' WHERE id=?1", [&tid])?;
                Ok(())
            })
            .await?;
        Ok(handle)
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
        self.db
            .run(move |conn| {
                conn.execute("UPDATE threads SET status='idle' WHERE id=?1", [&child_id])?;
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
}

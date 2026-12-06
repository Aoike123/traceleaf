//! Thread lifecycle and scoped tool dispatch against registered studio roots.

use super::{AppState, CommandError, SendTurnResult, now_ms};
use crate::runtime::ThreadSession;
use os_runtime::{
    AgentRuntime, CreateThreadSpec, ExecutionTrack, RuntimeEvent, ThreadHandle, TurnInput,
};
use os_studio_sdk::{StudioPlugin, StudioSessionCtx, ToolCall, ToolResult};
use rusqlite::params;
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) fn registered_root(
    state: &AppState,
    workspace_id: &str,
    studio_id: &str,
) -> Result<PathBuf, CommandError> {
    let workspace = state
        .db
        .workspace(workspace_id)?
        .ok_or_else(|| CommandError::NotFound(format!("workspace `{workspace_id}` not found")))?;
    if workspace.studio_id != studio_id {
        return Err(CommandError::InvalidArgument(
            "workspace belongs to a different studio".into(),
        ));
    }
    Ok(PathBuf::from(workspace.root_path))
}

pub async fn create_thread_impl(
    state: &AppState,
    spec: CreateThreadSpec,
) -> Result<ThreadHandle, CommandError> {
    if spec.workspace_id.trim().is_empty() || spec.studio_id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "workspace_id and studio_id must not be empty".into(),
        ));
    }
    let root = registered_root(state, &spec.workspace_id, &spec.studio_id)?;
    let mut sessions = state.sessions.lock().await;
    let workspace_id = spec.workspace_id.clone();
    let runtime = state.workspace_runtime(&workspace_id, &root, &sessions);
    let handle = runtime.create_thread(spec).await?;
    state.db.with_conn(|conn| {
        conn.execute(
            "UPDATE threads SET status='idle' WHERE id=?1",
            [&handle.thread_id],
        )?;
        Ok(())
    })?;
    sessions.insert(
        handle.thread_id.clone(),
        ThreadSession {
            runtime,
            runtime_id: handle.thread_id.clone(),
            workspace_id,
            root,
        },
    );
    Ok(handle)
}

pub fn fork_thread_impl(
    state: &AppState,
    thread_id: &str,
    from_node_id: &str,
    title: Option<String>,
) -> Result<ThreadHandle, CommandError> {
    if thread_id.trim().is_empty() || from_node_id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "thread_id and from_node_id must not be empty".into(),
        ));
    }
    if state
        .db
        .thread_node(from_node_id)?
        .is_none_or(|node| node.thread_id != thread_id)
    {
        return Err(CommandError::NotFound(format!(
            "node `{from_node_id}` not found in thread `{thread_id}`"
        )));
    }
    let id = format!("thr_{}", uuid::Uuid::new_v4().simple());
    let fork = state
        .db
        .fork_thread(thread_id, from_node_id, &id, title.as_deref(), now_ms())?;
    state.db.with_conn(|conn| {
        conn.execute("UPDATE threads SET status='idle' WHERE id=?1", [&fork.id])?;
        Ok(())
    })?;
    let track =
        serde_json::from_str(&fork.track_json).map_err(|e| CommandError::Runtime(e.to_string()))?;
    Ok(ThreadHandle {
        thread_id: id,
        active_leaf_id: fork.active_leaf_id,
        track,
    })
}

pub async fn send_turn_impl(
    state: &AppState,
    thread_id: &str,
    input: TurnInput,
) -> Result<SendTurnResult, CommandError> {
    if input.text.trim().is_empty() && input.image_paths.is_empty() {
        return Err(CommandError::InvalidArgument(
            "turn input must contain text or image_paths".into(),
        ));
    }
    let mut sessions = state.sessions.lock().await;
    let thread = state
        .db
        .thread(thread_id)?
        .filter(|t| !t.archived)
        .ok_or_else(|| CommandError::NotFound(format!("thread `{thread_id}` not found")))?;
    let root = registered_root(state, &thread.workspace_id, &thread.studio_id)?;
    let track: ExecutionTrack = serde_json::from_str(&thread.track_json)
        .map_err(|e| CommandError::Runtime(e.to_string()))?;
    let mut dispatch = input.clone();
    let session = if let Some(session) = sessions.get(thread_id).filter(|s| s.root == root) {
        session.clone()
    } else {
        let runtime = state.workspace_runtime(&thread.workspace_id, &root, &sessions);
        // The public kernel API creates in-memory sessions. Restore committed
        // history as context on first use, without executing historical turns.
        if let Some(leaf) = &thread.active_leaf_id {
            let history = state
                .db
                .trace_ancestry(leaf)?
                .into_iter()
                .map(|node| serde_json::from_str::<Value>(&node.payload_json))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| CommandError::Database(e.to_string()))?;
            dispatch.text = format!(
                "Previous conversation (JSON):\n{}\n\n{}",
                json!(history),
                dispatch.text
            );
        }
        let handle = runtime
            .create_thread(CreateThreadSpec {
                workspace_id: thread.workspace_id.clone(),
                studio_id: thread.studio_id.clone(),
                role_id: thread.role_id.clone(),
                title: thread.title.clone(),
                track: track.clone(),
                parent_thread_id: thread.parent_thread_id.clone(),
            })
            .await?;
        state.db.with_conn(|conn| {
            conn.execute("UPDATE threads SET archived=1, status='runtime_session', parent_thread_id=?2 WHERE id=?1",
                params![handle.thread_id, thread_id])?;
            Ok(())
        })?;
        let session = ThreadSession {
            runtime,
            runtime_id: handle.thread_id,
            workspace_id: thread.workspace_id,
            root,
        };
        sessions.insert(thread_id.into(), session.clone());
        session
    };

    // Serialize admission with TurnStarted so even an immediately completed
    // turn has its durable user node and public correlation ID before delivery.
    let mut submitted = state.runtime_services.submitted.lock().await;
    let user_node_id = format!("node_{}", uuid::Uuid::new_v4().simple());
    let (parent_node_id, turn_seq) = state.db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let parent: Option<String> = tx.query_row("SELECT active_leaf_id FROM threads WHERE id=?1", [thread_id], |r| r.get(0))?;
        let seq: i64 = tx.query_row("SELECT COALESCE(MAX(turn_seq),0)+1 FROM thread_nodes WHERE thread_id=?1",
            [thread_id], |r| r.get(0))?;
        let now = now_ms();
        let payload = json!({"role":"user", "text":input.text, "image_paths":input.image_paths, "focus_json":input.focus_json});
        tx.execute("INSERT INTO thread_nodes(id,thread_id,parent_node_id,turn_seq,kind,payload_json,created_at_ms)
                VALUES (?1,?2,?3,?4,'message',?5,?6)",
            params![user_node_id, thread_id, parent, seq, payload.to_string(), now])?;
        tx.execute("UPDATE threads SET active_leaf_id=?2, status='running', updated_at_ms=?3 WHERE id=?1",
            params![thread_id, user_node_id, now])?;
        tx.commit()?;
        Ok((parent, seq))
    })?;
    let turn_id = match session
        .runtime
        .send_turn(&session.runtime_id, dispatch)
        .await
    {
        Ok(id) => id,
        Err(error) => {
            state.db.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                tx.execute("UPDATE threads SET active_leaf_id=(SELECT parent_node_id FROM thread_nodes WHERE id=?2),
                    status=?3 WHERE id=?1 AND active_leaf_id=?2", params![thread_id, user_node_id, thread.status])?;
                tx.execute("DELETE FROM thread_nodes WHERE id=?1", [&user_node_id])?;
                tx.commit()?;
                Ok(())
            })?;
            return Err(error.into());
        }
    };
    let result = SendTurnResult {
        thread_id: thread_id.into(),
        turn_id: turn_id.clone(),
        user_node_id,
        turn_seq,
        event: RuntimeEvent::TurnStarted {
            thread_id: thread_id.into(),
            turn_id: turn_id.clone(),
            parent_node_id,
            track,
        },
    };
    submitted.insert(turn_id, result.clone());
    Ok(result)
}

pub async fn video_call_tool_impl(
    state: &AppState,
    ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    call_studio_tool(state, &*state.video_studio, ctx, call).await
}

pub async fn code_call_tool_impl(
    state: &AppState,
    ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    call_studio_tool(state, &*state.code_studio, ctx, call).await
}

async fn call_studio_tool(
    state: &AppState,
    studio: &dyn StudioPlugin,
    mut ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    let studio_id = studio.manifest().id;
    let root = registered_root(state, &ctx.workspace_id, &studio_id)?;
    if ctx.studio_id != studio_id || ctx.root_path != root {
        return Err(CommandError::InvalidArgument(
            "session studio or root_path differs from the registered workspace".into(),
        ));
    }
    ctx.root_path = root;
    let thread = state.db.thread(&ctx.thread_id)?;
    if let Some(t) = &thread
        && (t.workspace_id != ctx.workspace_id
            || t.studio_id != ctx.studio_id
            || t.role_id != ctx.role_id
            || t.archived)
    {
        return Err(CommandError::InvalidArgument(
            "session scope differs from the registered thread".into(),
        ));
    }
    let def = studio
        .list_tools(&ctx)
        .await?
        .into_iter()
        .find(|t| t.name == call.name)
        .ok_or_else(|| {
            CommandError::InvalidArgument(format!("unknown studio tool {}", call.name))
        })?;
    if def.is_write {
        if thread.is_none() {
            return Err(CommandError::NotFound(format!(
                "write requires registered thread {}",
                ctx.thread_id
            )));
        }
        // Undisclosed arguments must not override the resource selected by the schema.
        let args = call.arguments.as_object().ok_or_else(|| {
            CommandError::InvalidArgument("expected tool arguments object".into())
        })?;
        if def.parameters_schema["additionalProperties"] == false
            && args
                .keys()
                .any(|k| def.parameters_schema["properties"].get(k).is_none())
        {
            return Err(CommandError::InvalidArgument(
                "unknown write tool argument".into(),
            ));
        }
        return state
            .runtime_services
            .leases
            .call_write(studio, &ctx, call)
            .await;
    }
    Ok(studio.call_tool(&ctx, call).await?)
}

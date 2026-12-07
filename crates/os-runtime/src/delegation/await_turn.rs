//! Turn completion waiting and child outcome extraction for delegation tools.

// Rust guideline compliant 2026-10-09

use super::{OrchestratedStudioPlugin, required_trimmed_str};
use crate::{
    AgentRuntime, AgentRuntimeImpl, CanonicalMessage, CanonicalTranscript, RuntimeEvent,
    TurnFinishStatus, runtime::ThreadSnapshot,
};
use os_studio_sdk::{StudioError, StudioSessionCtx, ToolResult};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

const DEFAULT_DELEGATE_TIMEOUT_MS: u64 = 300_000;

impl OrchestratedStudioPlugin {
    pub(super) async fn delegate_wait(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let child_thread_id = required_trimmed_str(args, "child_thread_id")?;
        let timeout_ms = optional_timeout_ms(args)?;
        let mut rx = runtime.subscribe();
        let snap = runtime
            .thread_snapshot(&child_thread_id)
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;
        ensure_child_ownership(&snap, &ctx.thread_id, &child_thread_id)?;

        if let Some(target_turn_id) = snap.queued_turn_ids.last().cloned().or(snap.active_turn_id) {
            await_turn_result(
                runtime,
                &mut rx,
                &child_thread_id,
                &target_turn_id,
                timeout_ms,
                &self.cancel,
            )
            .await
        } else if let Some((tid, finish)) = snap.last_turn {
            build_turn_outcome(
                runtime,
                &child_thread_id,
                Some(&tid),
                finish.as_str(),
                finish == TurnFinishStatus::Completed,
            )
            .await
        } else {
            Err(StudioError::Message(format!(
                "delegated thread `{child_thread_id}` has no turns"
            )))
        }
    }
}

pub(super) async fn await_turn_result(
    runtime: &AgentRuntimeImpl,
    rx: &mut broadcast::Receiver<RuntimeEvent>,
    child_thread_id: &str,
    target_turn_id: &str,
    timeout_ms: u64,
    cancel: &CancellationToken,
) -> Result<ToolResult, StudioError> {
    let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms));
    tokio::pin!(deadline);

    let finish_status = loop {
        if cancel.is_cancelled() {
            let _ = runtime.cancel(child_thread_id).await;
            return Err(StudioError::Message("turn cancelled".into()));
        }
        let snap = runtime
            .thread_snapshot(child_thread_id)
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;
        if let Some(status) = snap.turn_statuses.get(target_turn_id) {
            break status.clone();
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = runtime.cancel(child_thread_id).await;
                return Err(StudioError::Message("turn cancelled".into()));
            }
            _ = &mut deadline => {
                return Err(StudioError::Message(format!(
                    "delegated thread `{child_thread_id}` turn `{target_turn_id}` timed out after {timeout_ms}ms"
                )));
            }
            recv = rx.recv() => match recv {
                Ok(RuntimeEvent::TurnCompleted { thread_id, turn_id, status, .. })
                    if thread_id == child_thread_id && turn_id == target_turn_id =>
                {
                    break status;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(StudioError::Message("runtime event stream closed".into()));
                }
            }
        }
    };

    build_turn_outcome(
        runtime,
        child_thread_id,
        Some(target_turn_id),
        finish_status.as_str(),
        finish_status == TurnFinishStatus::Completed,
    )
    .await
}

pub(super) async fn build_turn_outcome(
    runtime: &AgentRuntimeImpl,
    child_thread_id: &str,
    turn_id: Option<&str>,
    status: &str,
    ok: bool,
) -> Result<ToolResult, StudioError> {
    let (transcript, error) = runtime
        .turn_outcome(child_thread_id, turn_id)
        .await
        .map_err(|e| StudioError::Message(e.to_string()))?;
    let text = final_assistant_text(&transcript);
    Ok(ToolResult {
        ok,
        content: vec![json!({
            "child_thread_id": child_thread_id,
            "turn_id": turn_id,
            "status": status,
            "text": text,
            "error": error,
        })],
        wrote_targets: vec![],
        workspace_released: false,
    })
}

fn final_assistant_text(transcript: &CanonicalTranscript) -> String {
    transcript
        .messages
        .iter()
        .rev()
        .find_map(|msg| match msg {
            CanonicalMessage::Assistant { text, .. } if !text.is_empty() => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

pub(super) fn ensure_child_ownership(
    snap: &ThreadSnapshot,
    parent_thread_id: &str,
    child_thread_id: &str,
) -> Result<(), StudioError> {
    if snap.parent_thread_id.as_deref() == Some(parent_thread_id) {
        Ok(())
    } else {
        Err(StudioError::Message(format!(
            "thread `{child_thread_id}` is not a child of `{parent_thread_id}`"
        )))
    }
}

pub(super) fn optional_timeout_ms(args: &Value) -> Result<u64, StudioError> {
    match args.get("timeout_ms") {
        None | Some(Value::Null) => Ok(DEFAULT_DELEGATE_TIMEOUT_MS),
        Some(v) => v
            .as_u64()
            .filter(|&ms| ms > 0)
            .ok_or_else(|| StudioError::Validation("invalid `timeout_ms`".into())),
    }
}

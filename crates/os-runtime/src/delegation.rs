//! Role-based OS delegation tools (`os_delegate_*`) with anti-recursion depth guards.

use crate::{
    AgentRuntime, AgentRuntimeImpl, CanonicalMessage, CanonicalTranscript, CreateThreadSpec,
    ExecutionTrack, RuntimeError, RuntimeEvent, TurnFinishStatus, TurnInput,
    runtime::{ThreadSnapshot, WeakRuntimeHandle},
};
use async_trait::async_trait;
use os_studio_sdk::{
    PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest, StudioPlugin,
    StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

const DEFAULT_DELEGATE_TIMEOUT_MS: u64 = 300_000;

pub const DELEGATION_TOOL_NAMES: &[&str] = &[
    "os_delegate",
    "os_delegate_start",
    "os_delegate_status",
    "os_delegate_wait",
    "os_delegate_cancel",
];

#[derive(Clone, Debug)]
pub struct DelegationResolveReq {
    pub role_id: String,
    pub studio_id: String,
    pub workspace_id: String,
    pub pool_id: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DelegationTarget {
    pub studio_id: String,
    pub workspace_id: String,
    pub role_id: String,
    pub track: ExecutionTrack,
}

#[async_trait]
pub trait DelegationResolver: Send + Sync {
    async fn resolve(&self, req: &DelegationResolveReq) -> Result<DelegationTarget, RuntimeError>;
}

#[derive(Clone, Debug)]
pub struct DelegationPolicy {
    pub max_depth: u8,
    pub enabled_roles: HashSet<String>,
}

impl Default for DelegationPolicy {
    fn default() -> Self {
        Self {
            max_depth: 1,
            enabled_roles: ["orchestrator", "ceo", "director", "lead"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        }
    }
}

impl DelegationPolicy {
    pub fn role_allowed(&self, role_id: &str) -> bool {
        let trimmed = role_id.trim();
        !trimmed.is_empty()
            && self
                .enabled_roles
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(trimmed))
    }
}

/// Ephemeral per-turn StudioPlugin wrapper that injects `os_delegate_*` tools
/// only for allowed roles below `policy.max_depth`.
pub(crate) struct OrchestratedStudioPlugin {
    inner: Arc<dyn StudioPlugin>,
    runtime: WeakRuntimeHandle,
    resolver: Arc<dyn DelegationResolver>,
    policy: DelegationPolicy,
    depth: u8,
    cancel: CancellationToken,
}

impl OrchestratedStudioPlugin {
    pub(crate) fn new(
        inner: Arc<dyn StudioPlugin>,
        runtime: WeakRuntimeHandle,
        resolver: Arc<dyn DelegationResolver>,
        policy: DelegationPolicy,
        depth: u8,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            inner,
            runtime,
            resolver,
            policy,
            depth,
            cancel,
        }
    }

    fn can_delegate(&self, role_id: &str) -> bool {
        self.depth < self.policy.max_depth && self.policy.role_allowed(role_id)
    }

    async fn spawn_child_turn(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
        subscribe_before_send: bool,
    ) -> Result<(String, String, Option<broadcast::Receiver<RuntimeEvent>>), StudioError> {
        let role_id = required_trimmed_str(args, "role_id")?;
        let prompt = required_nonempty_str(args, "prompt")?;
        let studio_id = optional_trimmed_str(args, "studio_id")?;
        let workspace_id = optional_trimmed_str(args, "workspace_id")?;
        let pool_id = optional_trimmed_str(args, "pool_id")?;
        let model = optional_trimmed_str(args, "model")?;
        let reasoning_effort = optional_trimmed_str(args, "reasoning_effort")?;
        let title = optional_trimmed_str(args, "title")?;

        let req = DelegationResolveReq {
            role_id,
            studio_id: studio_id.unwrap_or_else(|| ctx.studio_id.clone()),
            workspace_id: workspace_id.unwrap_or_else(|| ctx.workspace_id.clone()),
            pool_id,
            model,
            reasoning_effort,
        };
        let target = crate::native_loop::interruptible(&self.cancel, self.resolver.resolve(&req))
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;

        let child = runtime
            .create_thread(CreateThreadSpec {
                workspace_id: target.workspace_id,
                studio_id: target.studio_id,
                role_id: target.role_id.clone(),
                title: title.unwrap_or_else(|| format!("Delegate: {}", target.role_id)),
                track: target.track,
                parent_thread_id: Some(ctx.thread_id.clone()),
            })
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;

        let rx = subscribe_before_send.then(|| runtime.subscribe());
        let turn_id = runtime
            .send_turn(
                &child.thread_id,
                TurnInput {
                    text: prompt,
                    image_paths: vec![],
                    focus_json: None,
                },
            )
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;

        Ok((child.thread_id, turn_id, rx))
    }

    async fn delegate_sync(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let timeout_ms = optional_timeout_ms(args)?;
        let (child_thread_id, turn_id, rx) =
            self.spawn_child_turn(runtime, ctx, args, true).await?;
        let mut rx = rx.expect("subscribed before send_turn");
        await_turn_result(
            runtime,
            &mut rx,
            &child_thread_id,
            &turn_id,
            timeout_ms,
            &self.cancel,
        )
        .await
    }

    async fn delegate_start(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let (child_thread_id, turn_id, _) =
            self.spawn_child_turn(runtime, ctx, args, false).await?;
        Ok(ToolResult {
            ok: true,
            content: vec![json!({
                "child_thread_id": child_thread_id,
                "turn_id": turn_id,
                "status": "running",
            })],
            wrote_targets: vec![],
            workspace_released: false,
        })
    }

    async fn delegate_status(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let child_thread_id = required_trimmed_str(args, "child_thread_id")?;
        let snap = runtime
            .thread_snapshot(&child_thread_id)
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;
        ensure_child_ownership(&snap, &ctx.thread_id, &child_thread_id)?;

        let (turn_id, status) = if let Some(tid) = snap.active_turn_id {
            (Some(tid), "running")
        } else if let Some(tid) = snap.queued_turn_ids.first().cloned() {
            (Some(tid), "queued")
        } else if let Some((tid, finish)) = snap.last_turn {
            (Some(tid), finish.as_str())
        } else {
            (None, "idle")
        };
        build_turn_outcome(runtime, &child_thread_id, turn_id.as_deref(), status, true).await
    }

    async fn delegate_wait(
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

    async fn delegate_cancel(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let child_thread_id = required_trimmed_str(args, "child_thread_id")?;
        let snap = runtime
            .thread_snapshot(&child_thread_id)
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;
        ensure_child_ownership(&snap, &ctx.thread_id, &child_thread_id)?;
        runtime
            .cancel(&child_thread_id)
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;
        Ok(ToolResult {
            ok: true,
            content: vec![json!({
                "child_thread_id": child_thread_id,
                "turn_id": snap.active_turn_id,
                "cancelled": true,
            })],
            wrote_targets: vec![],
            workspace_released: false,
        })
    }
}

#[async_trait]
impl StudioPlugin for OrchestratedStudioPlugin {
    fn manifest(&self) -> StudioManifest {
        self.inner.manifest()
    }

    async fn list_tools(&self, ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        let mut tools = self.inner.list_tools(ctx).await?;
        if self.can_delegate(&ctx.role_id) {
            tools.extend(delegation_tool_defs());
        }
        Ok(tools)
    }

    async fn call_tool(
        &self,
        ctx: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        if !DELEGATION_TOOL_NAMES.contains(&call.name.as_str()) {
            return self.inner.call_tool(ctx, call).await;
        }
        if !self.can_delegate(&ctx.role_id) {
            return Err(StudioError::Message(
                if self.depth >= self.policy.max_depth {
                    format!(
                        "delegation depth limit reached (depth {} >= max_depth {})",
                        self.depth, self.policy.max_depth
                    )
                } else {
                    format!("role `{}` is not allowed to delegate", ctx.role_id)
                },
            ));
        }
        let runtime = self
            .runtime
            .upgrade()
            .map_err(|e| StudioError::Message(e.to_string()))?;
        match call.name.as_str() {
            "os_delegate" => self.delegate_sync(&runtime, ctx, &call.arguments).await,
            "os_delegate_start" => self.delegate_start(&runtime, ctx, &call.arguments).await,
            "os_delegate_status" => self.delegate_status(&runtime, ctx, &call.arguments).await,
            "os_delegate_wait" => self.delegate_wait(&runtime, ctx, &call.arguments).await,
            "os_delegate_cancel" => self.delegate_cancel(&runtime, ctx, &call.arguments).await,
            _ => unreachable!(),
        }
    }

    async fn cancel_tool(&self, ctx: &StudioSessionCtx, call_id: &str) -> Result<(), StudioError> {
        self.inner.cancel_tool(ctx, call_id).await
    }

    async fn render_context(
        &self,
        ctx: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        self.inner.render_context(ctx).await
    }

    fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String> {
        if DELEGATION_TOOL_NAMES.contains(&tool) {
            vec![]
        } else {
            self.inner.resolve_lease_keys(tool, args)
        }
    }

    async fn verify_edits(
        &self,
        ctx: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError> {
        self.inner.verify_edits(ctx, targets).await
    }

    async fn prepare_workspace(
        &self,
        req: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError> {
        self.inner.prepare_workspace(req).await
    }

    async fn release_workspace(&self, handle_id: &str) -> Result<(), StudioError> {
        self.inner.release_workspace(handle_id).await
    }
}

fn delegation_tool_defs() -> Vec<ToolDef> {
    let target_properties = || {
        json!({
            "role_id": {
                "type": "string",
                "description": "Target role ID for the delegated child thread."
            },
            "prompt": {
                "type": "string",
                "description": "Initial prompt dispatched to the child thread."
            },
            "studio_id": {
                "type": "string",
                "description": "Optional target studio ID (defaults to current studio)."
            },
            "workspace_id": {
                "type": "string",
                "description": "Optional target workspace ID (defaults to current workspace)."
            },
            "pool_id": {
                "type": "string",
                "description": "Optional pool ID override."
            },
            "model": {
                "type": "string",
                "description": "Optional model override."
            },
            "reasoning_effort": {
                "type": "string",
                "description": "Optional reasoning effort override."
            },
            "title": {
                "type": "string",
                "description": "Optional title for the child thread."
            }
        })
    };

    let mut sync_props = target_properties();
    sync_props.as_object_mut().unwrap().insert(
        "timeout_ms".into(),
        json!({
            "type": "integer",
            "description": "Optional wait timeout in milliseconds (defaults to 300000)."
        }),
    );

    vec![
        ToolDef {
            name: "os_delegate".into(),
            description: "Delegate a task synchronously to a child agent thread and wait for completion.".into(),
            parameters_schema: json!({
                "type": "object",
                "required": ["role_id", "prompt"],
                "properties": sync_props,
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
        ToolDef {
            name: "os_delegate_start".into(),
            description: "Start an asynchronous delegation on a child agent thread and return its child_thread_id and turn_id immediately.".into(),
            parameters_schema: json!({
                "type": "object",
                "required": ["role_id", "prompt"],
                "properties": target_properties(),
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
        ToolDef {
            name: "os_delegate_status".into(),
            description: "Inspect the current status, latest assistant text, and error of a delegated child thread.".into(),
            parameters_schema: json!({
                "type": "object",
                "required": ["child_thread_id"],
                "properties": {
                    "child_thread_id": {
                        "type": "string",
                        "description": "Child thread ID returned by os_delegate_start."
                    }
                },
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
        ToolDef {
            name: "os_delegate_wait".into(),
            description: "Wait for a delegated child thread turn to complete and return its status, text, and error.".into(),
            parameters_schema: json!({
                "type": "object",
                "required": ["child_thread_id"],
                "properties": {
                    "child_thread_id": {
                        "type": "string",
                        "description": "Child thread ID returned by os_delegate_start."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "description": "Optional wait timeout in milliseconds (defaults to 300000)."
                    }
                },
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
        ToolDef {
            name: "os_delegate_cancel".into(),
            description: "Cancel an active delegated child thread.".into(),
            parameters_schema: json!({
                "type": "object",
                "required": ["child_thread_id"],
                "properties": {
                    "child_thread_id": {
                        "type": "string",
                        "description": "Child thread ID to cancel."
                    }
                },
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
    ]
}

async fn await_turn_result(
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

async fn build_turn_outcome(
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

fn ensure_child_ownership(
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

fn required_trimmed_str(args: &Value, key: &str) -> Result<String, StudioError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| StudioError::Validation(format!("missing or empty `{key}`")))
}

fn required_nonempty_str(args: &Value, key: &str) -> Result<String, StudioError> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| StudioError::Validation(format!("missing or empty `{key}`")))
}

fn optional_trimmed_str(args: &Value, key: &str) -> Result<Option<String>, StudioError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        Some(_) => Err(StudioError::Validation(format!(
            "invalid string argument `{key}`"
        ))),
    }
}

fn optional_timeout_ms(args: &Value) -> Result<u64, StudioError> {
    match args.get("timeout_ms") {
        None | Some(Value::Null) => Ok(DEFAULT_DELEGATE_TIMEOUT_MS),
        Some(v) => v
            .as_u64()
            .filter(|&ms| ms > 0)
            .ok_or_else(|| StudioError::Validation("invalid `timeout_ms`".into())),
    }
}

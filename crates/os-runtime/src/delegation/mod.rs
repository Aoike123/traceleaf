//! Role-based OS delegation tools (`os_delegate_*`) with anti-recursion depth guards.

// Rust guideline compliant 2026-10-09

mod await_turn;
mod dispatch;

use crate::{ExecutionTrack, RuntimeError, runtime::WeakRuntimeHandle};
use async_trait::async_trait;
use os_studio_sdk::{
    PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest, StudioPlugin,
    StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};
use tokio_util::sync::CancellationToken;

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
    pub parent_thread_id: Option<String>,
    pub employee_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DelegationTarget {
    pub studio_id: String,
    pub workspace_id: String,
    pub role_id: String,
    pub track: ExecutionTrack,
    pub employee_id: Option<String>,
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
            enabled_roles: [
                "orchestrator",
                "director",
                "lead",
                "dept_head",
                "rust_architect",
                "video_director",
                "voice_actor",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        }
    }
}

impl DelegationPolicy {
    #[must_use]
    pub fn role_allowed(&self, role_id: &str) -> bool {
        let trimmed = role_id.trim();
        !trimmed.is_empty()
            && self
                .enabled_roles
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(trimmed))
    }
}

/// Ephemeral per-turn `StudioPlugin` wrapper that injects `os_delegate_*` tools
/// only for allowed roles below `policy.max_depth`.
pub(crate) struct OrchestratedStudioPlugin {
    pub(super) inner: Arc<dyn StudioPlugin>,
    pub(super) runtime: WeakRuntimeHandle,
    pub(super) resolver: Arc<dyn DelegationResolver>,
    pub(super) policy: DelegationPolicy,
    pub(super) depth: u8,
    pub(super) cancel: CancellationToken,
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

    pub(super) fn can_delegate(&self, role_id: &str) -> bool {
        self.depth < self.policy.max_depth && self.policy.role_allowed(role_id)
    }
}

#[async_trait]
impl StudioPlugin for OrchestratedStudioPlugin {
    fn manifest(&self) -> StudioManifest {
        self.inner.manifest()
    }

    fn capabilities(&self) -> os_studio_sdk::StudioCapabilities {
        self.inner.capabilities()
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
            },
            "employee_id": {
                "type": "string",
                "description": "Optional target employee ID for scoped configuration resolution."
            }
        })
    };

    let mut sync_props = target_properties();
    if let Some(obj) = sync_props.as_object_mut() {
        obj.insert(
            "timeout_ms".into(),
            json!({
                "type": "integer",
                "description": "Optional wait timeout in milliseconds (defaults to 300000)."
            }),
        );
    }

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

pub(super) fn required_trimmed_str(args: &Value, key: &str) -> Result<String, StudioError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| StudioError::Validation(format!("missing or empty `{key}`")))
}

pub(super) fn required_nonempty_str(args: &Value, key: &str) -> Result<String, StudioError> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| StudioError::Validation(format!("missing or empty `{key}`")))
}

pub(super) fn optional_trimmed_str(args: &Value, key: &str) -> Result<Option<String>, StudioError> {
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

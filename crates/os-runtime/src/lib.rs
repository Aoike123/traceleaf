//! Dual-Track Execution Kernel:
//! - Track A: Pure Rust pi-style NativeLoop (direct-connect 4 wire protocols + exact pre-request context telemetry)
//! - Track B: External CLI Orchestrator (codex app-server / gemini / dsh) via Scoped MCP Gate + turn-end verify steer

use async_trait::async_trait;
use os_pool::CliBackend;
use os_telemetry::{ContextBreakdown, LlmCallTelemetry};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "track", rename_all = "snake_case")]
pub enum ExecutionTrack {
    Native {
        pool_id: String,
        model: String,
        reasoning_effort: Option<String>,
    },
    ExternalCli {
        backend: CliBackend,
        pool_id: String,
        model: Option<String>,
        reasoning_effort: Option<String>,
    },
    Adaptive {
        pool_chain: Vec<String>,
        model: Option<String>,
        reasoning_effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preferred_cli_backend: Option<CliBackend>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaChannel {
    Text,
    Reasoning,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnFinishStatus {
    Completed,
    Cancelled,
    Failed,
    Interrupted,
}

impl TurnFinishStatus {
    #[must_use]
    fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeEvent {
    TurnStarted {
        thread_id: String,
        turn_id: String,
        parent_node_id: Option<String>,
        track: ExecutionTrack,
    },
    ContextSnapshot {
        thread_id: String,
        turn_id: String,
        exact: bool,
        breakdown: ContextBreakdown,
    },
    StreamDelta {
        thread_id: String,
        turn_id: String,
        channel: DeltaChannel,
        text: String,
    },
    ToolCallStarted {
        thread_id: String,
        turn_id: String,
        call_id: String,
        tool: String,
        args_preview: String,
    },
    ToolCallFinished {
        thread_id: String,
        turn_id: String,
        call_id: String,
        tool: String,
        ok: bool,
        duration_ms: u64,
        wrote_targets: Vec<String>,
    },
    ApprovalRequested {
        attention_id: String,
        thread_id: String,
        tool: String,
        command_or_args: Value,
    },
    AskUserRequested {
        attention_id: String,
        thread_id: String,
        questions: Value,
    },
    PoolFailover {
        thread_id: String,
        from_endpoint: String,
        to_endpoint: String,
        reason: String,
    },
    UsageRecorded {
        call: Box<LlmCallTelemetry>,
    },
    TurnCompleted {
        thread_id: String,
        turn_id: String,
        node_id: String,
        status: TurnFinishStatus,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateThreadSpec {
    pub workspace_id: String,
    pub studio_id: String,
    pub role_id: String,
    pub title: String,
    pub track: ExecutionTrack,
    pub parent_thread_id: Option<String>,
    #[serde(default)]
    pub employee_id: Option<String>,
    #[serde(default)]
    pub combo_hub_id: Option<String>,
    #[serde(default)]
    pub usage_priority: Option<UsagePriority>,
    #[serde(default)]
    pub usage_priority_explicit: Option<bool>,
    #[serde(default)]
    pub pinned_pool_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadHandle {
    pub thread_id: String,
    pub active_leaf_id: Option<String>,
    pub track: ExecutionTrack,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TurnInput {
    pub text: String,
    pub image_paths: Vec<String>,
    pub focus_json: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SteerMessage {
    pub source: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScopedMcpGateConfig {
    pub session_token: String,
    pub thread_id: String,
    pub studio_id: String,
    pub workspace_id: String,
    pub max_verify_steer_retries: u8,
}

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("thread not found: {0}")]
    ThreadNotFound(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("database error: {0}")]
    Database(#[from] os_db::DbError),
    #[error("studio error: {0}")]
    Studio(#[from] os_studio_sdk::StudioError),
    #[error("pool error: {0}")]
    Pool(#[from] os_pool::PoolError),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("runtime error: {0}")]
    Internal(String),
}

impl From<os_core::OsError> for RuntimeError {
    fn from(value: os_core::OsError) -> Self {
        match value {
            os_core::OsError::Conflict(msg) => Self::Conflict(msg),
            os_core::OsError::InvalidArgument(msg) => Self::InvalidArgument(msg),
            os_core::OsError::NotFound(msg) => Self::NotFound(msg),
            os_core::OsError::Unauthorized(msg) => Self::Unauthorized(msg),
            os_core::OsError::Storage(msg) | os_core::OsError::Internal(msg) => Self::Internal(msg),
        }
    }
}

impl From<crate::wire::WireError> for RuntimeError {
    fn from(value: crate::wire::WireError) -> Self {
        Self::Protocol(value.to_string())
    }
}

#[async_trait]
pub trait AgentRuntime: Send + Sync {
    async fn create_thread(&self, spec: CreateThreadSpec) -> Result<ThreadHandle, RuntimeError>;
    async fn fork_thread(
        &self,
        thread_id: &str,
        from_node_id: &str,
        title: Option<String>,
    ) -> Result<ThreadHandle, RuntimeError>;
    async fn switch_branch(
        &self,
        thread_id: &str,
        leaf_node_id: &str,
    ) -> Result<ThreadHandle, RuntimeError>;
    async fn send_turn(&self, thread_id: &str, input: TurnInput) -> Result<String, RuntimeError>;
    async fn steer(&self, thread_id: &str, message: SteerMessage) -> Result<(), RuntimeError>;
    async fn enqueue_followup(
        &self,
        thread_id: &str,
        input: TurnInput,
    ) -> Result<String, RuntimeError>;
    async fn cancel(&self, thread_id: &str) -> Result<(), RuntimeError>;
    async fn switch_track(&self, thread_id: &str, next: ExecutionTrack)
    -> Result<(), RuntimeError>;
    async fn sync_cached_track(
        &self,
        thread_id: &str,
        next: ExecutionTrack,
    ) -> Result<(), RuntimeError>;
}

pub mod cli_orchestrator;
mod context;
pub mod delegation;
mod guardrails;
mod mcp_http;
pub mod native_loop;
mod redaction;
mod runtime;
pub mod scoped_mcp;
mod sse;
pub mod wire;
pub use delegation::{
    DelegationPolicy, DelegationResolveReq, DelegationResolver, DelegationTarget,
};
pub use guardrails::{SubagentPolicy, TurnGuardrails};
pub use os_core::UsagePriority;
pub use runtime::{AgentRuntimeImpl, RuntimeConfig};
pub use wire::{CanonicalMessage, CanonicalTranscript};

fn error(message: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::Internal(message.to_string())
}

pub(crate) enum DriverFailure {
    ClaimFailed {
        reason: String,
        error: RuntimeError,
    },
    Attempted {
        endpoint_id: String,
        reason: String,
        error: RuntimeError,
    },
    Terminal(RuntimeError),
}

impl DriverFailure {
    pub(crate) fn into_runtime_error(self) -> RuntimeError {
        match self {
            Self::ClaimFailed { error, .. }
            | Self::Attempted { error, .. }
            | Self::Terminal(error) => error,
        }
    }
}

impl From<RuntimeError> for DriverFailure {
    fn from(error: RuntimeError) -> Self {
        Self::Terminal(error)
    }
}
fn now_ms() -> i64 {
    os_core::time::now_ms()
}
fn id(kind: &str) -> String {
    os_core::id::next_id(kind)
}
#[cfg(test)]
mod tests;

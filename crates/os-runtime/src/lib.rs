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
        call: LlmCallTelemetry,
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
    #[error("runtime error: {0}")]
    Internal(String),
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
}

pub mod cli_orchestrator;
mod context;
pub mod delegation;
mod mcp_http;
pub mod native_loop;
mod redaction;
mod runtime;
pub mod scoped_mcp;
mod sse;
pub mod wire;
pub use delegation::{DelegationPolicy, DelegationResolveReq, DelegationResolver, DelegationTarget};
pub use runtime::{AgentRuntimeImpl, RuntimeConfig};
pub use wire::{CanonicalMessage, CanonicalTranscript};

fn error(message: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::Internal(message.to_string())
}
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
fn id(kind: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!(
        "{kind}-{:x}-{:x}-{:x}",
        now_ms(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}
#[cfg(test)]
mod tests;

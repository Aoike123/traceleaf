//! Thin StudioPlugin trait & out-of-process worker / Scoped MCP Gate contract.
//! Zero coupling to concrete studios (video / code / research / etc.).

use std::path::PathBuf;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConcurrencyMode {
    GitWorktree,
    ResourceLease,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StudioManifest {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub concurrency_mode: ConcurrencyMode,
    pub cost_unit_label: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StudioSessionCtx {
    pub studio_id: String,
    pub workspace_id: String,
    pub root_path: PathBuf,
    pub thread_id: String,
    pub role_id: String,
    pub focus_json: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters_schema: Value,
    pub is_write: bool,
    pub is_concurrency_safe: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub ok: bool,
    pub content: Vec<Value>,
    pub wrote_targets: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StudioContextBlock {
    pub guide: String,
    pub state: String,
    pub state_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrepareWorkspaceReq {
    pub workspace_id: String,
    pub root_path: PathBuf,
    pub thread_id: String,
    pub role_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceHandle {
    pub handle_id: String,
    pub effective_cwd: PathBuf,
    pub isolation_ref: String,
}

#[derive(Debug, Error)]
pub enum StudioError {
    #[error("studio error: {0}")]
    Message(String),
    #[error("lease conflict on `{0}`")]
    LeaseConflict(String),
    #[error("validation failed: {0}")]
    Validation(String),
}

/// A studio advertises tools for a session and verifies the targets its writes report.
/// The host resolves lease keys before dispatch and uses the workspace handle for isolation.
#[async_trait]
pub trait StudioPlugin: Send + Sync {
    fn manifest(&self) -> StudioManifest;

    async fn list_tools(&self, ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError>;
    async fn call_tool(&self, ctx: &StudioSessionCtx, call: ToolCall) -> Result<ToolResult, StudioError>;
    async fn render_context(&self, ctx: &StudioSessionCtx) -> Result<StudioContextBlock, StudioError>;

    fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String>;
    async fn verify_edits(&self, ctx: &StudioSessionCtx, targets: &[String]) -> Result<Vec<String>, StudioError>;

    async fn prepare_workspace(&self, req: PrepareWorkspaceReq) -> Result<WorkspaceHandle, StudioError>;
    async fn release_workspace(&self, handle_id: &str) -> Result<(), StudioError>;
}

//! Thin StudioPlugin trait & out-of-process worker / Scoped MCP Gate contract.
//! Zero coupling to concrete studios (video / code / research / etc.).

pub mod lifecycle;
pub mod plugin;
mod regex;
pub mod schema;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

#[doc(inline)]
pub use plugin::{ShutdownReport, StudioPlugin, StudioRegistry};
#[doc(inline)]
pub use schema::{CompiledToolSchema, validate_tool_arguments, validate_tool_schema};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConcurrencyMode {
    GitWorktree,
    ResourceLease,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StudioCapabilities {
    pub supports_canvas: bool,
    pub supports_timeline: bool,
    pub supports_worktree: bool,
    pub supports_media_drivers: bool,
    pub supports_tts: bool,
    pub supports_browser_session: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_role_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_zh: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crumb_root_zh: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub extra: Value,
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
pub struct StudioDescriptor {
    #[serde(flatten)]
    pub manifest: StudioManifest,
    #[serde(default)]
    pub capabilities: StudioCapabilities,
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

impl ToolDef {
    /// Compiles and validates this tool's `parameters_schema`.
    ///
    /// # Errors
    ///
    /// Returns [`StudioError::Validation`] if the schema or any `pattern` regex is invalid.
    pub fn compile_schema(&self) -> Result<CompiledToolSchema, StudioError> {
        CompiledToolSchema::compile(&self.parameters_schema)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ToolResult {
    pub ok: bool,
    pub content: Vec<Value>,
    pub wrote_targets: Vec<String>,
    #[serde(default)]
    pub workspace_released: bool,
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

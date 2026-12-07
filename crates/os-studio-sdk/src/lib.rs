//! Thin StudioPlugin trait & out-of-process worker / Scoped MCP Gate contract.
//! Zero coupling to concrete studios (video / code / research / etc.).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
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

    async fn shutdown(&self) -> Result<(), StudioError> {
        Ok(())
    }
}

/// Ordered registry of mounted studio plugins keyed by `manifest().id`.
#[derive(Clone, Default)]
pub struct StudioRegistry {
    order: Vec<String>,
    plugins: HashMap<String, Arc<dyn StudioPlugin>>,
}

impl StudioRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, plugin: Arc<dyn StudioPlugin>) {
        let id = plugin.manifest().id;
        if !self.plugins.contains_key(&id) {
            self.order.push(id.clone());
        }
        self.plugins.insert(id, plugin);
    }

    pub fn get(&self, studio_id: &str) -> Option<Arc<dyn StudioPlugin>> {
        self.plugins.get(studio_id).cloned()
    }

    pub fn manifests(&self) -> Vec<StudioManifest> {
        self.order
            .iter()
            .filter_map(|id| self.plugins.get(id).map(|p| p.manifest()))
            .collect()
    }

    pub fn as_map(&self) -> &HashMap<String, Arc<dyn StudioPlugin>> {
        &self.plugins
    }

    pub async fn shutdown_all(&self) -> Vec<(String, StudioError)> {
        let mut errors = Vec::new();
        for id in &self.order {
            if let Some(plugin) = self.plugins.get(id)
                && let Err(err) = plugin.shutdown().await
            {
                errors.push((id.clone(), err));
            }
        }
        errors
    }
}

/// Validates tool call arguments against a [`ToolDef`]'s JSON Schema.
pub fn validate_tool_arguments(def: &ToolDef, args: &Value) -> Result<(), StudioError> {
    let args = args
        .as_object()
        .ok_or_else(|| StudioError::Validation("expected tool arguments object".into()))?;
    let schema = &def.parameters_schema;
    for key in schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| k.as_str())
    {
        if !args.contains_key(key) {
            return Err(StudioError::Validation(format!(
                "missing tool argument {key}"
            )));
        }
    }
    for (key, value) in args {
        let Some(rule) = schema["properties"].get(key) else {
            if schema["additionalProperties"] == false {
                return Err(StudioError::Validation(format!(
                    "unknown tool argument {key}"
                )));
            }
            continue;
        };
        let valid = match rule["type"].as_str() {
            Some("string") => value.is_string(),
            Some("boolean") => value.is_boolean(),
            Some("integer") => value.is_i64() || value.is_u64(),
            Some("number") => value.is_number(),
            Some("object") => value.is_object(),
            Some("array") => value.is_array(),
            Some("null") => value.is_null(),
            _ => true,
        };
        if !valid || rule["enum"].as_array().is_some_and(|e| !e.contains(value)) {
            return Err(StudioError::Validation(format!(
                "invalid tool argument {key}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_tool() -> ToolDef {
        ToolDef {
            name: "render".into(),
            description: "Render sample".into(),
            parameters_schema: json!({
                "type": "object",
                "required": ["mode", "frames"],
                "additionalProperties": false,
                "properties": {
                    "mode": { "type": "string", "enum": ["draft", "final"] },
                    "frames": { "type": "integer" },
                    "flag": { "type": "boolean" }
                }
            }),
            is_write: true,
            is_concurrency_safe: false,
        }
    }

    #[test]
    fn validate_tool_arguments_enforces_schema_rules() {
        let def = sample_tool();
        assert!(validate_tool_arguments(&def, &json!({"mode": "draft", "frames": 30})).is_ok());
        assert!(validate_tool_arguments(&def, &json!("not-an-object")).is_err());
        assert!(validate_tool_arguments(&def, &json!({"mode": "draft"})).is_err());
        assert!(validate_tool_arguments(&def, &json!({"mode": "draft", "frames": "30"})).is_err());
        assert!(validate_tool_arguments(&def, &json!({"mode": "other", "frames": 30})).is_err());
        assert!(
            validate_tool_arguments(&def, &json!({"mode": "draft", "frames": 30, "extra": 1}))
                .is_err()
        );
    }
}

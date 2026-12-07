//! Thin StudioPlugin trait & out-of-process worker / Scoped MCP Gate contract.
//! Zero coupling to concrete studios (video / code / research / etc.).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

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

    fn capabilities(&self) -> StudioCapabilities {
        StudioCapabilities::default()
    }

    async fn list_tools(&self, ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError>;
    async fn call_tool(
        &self,
        ctx: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, StudioError>;
    async fn cancel_tool(
        &self,
        _ctx: &StudioSessionCtx,
        _call_id: &str,
    ) -> Result<(), StudioError> {
        Ok(())
    }
    async fn render_context(
        &self,
        ctx: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError>;

    fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String>;

    /// Normalize a resource key before the host checks for lease conflicts.
    fn normalize_lease_key(&self, _root_path: &Path, key: &str) -> Result<String, StudioError> {
        Ok(key.to_owned())
    }

    /// Validate the category-specific contents of an asset before storage.
    fn validate_asset(&self, _category: &str, _payload: &Value) -> Result<(), StudioError> {
        Ok(())
    }

    async fn verify_edits(
        &self,
        ctx: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError>;

    async fn prepare_workspace(
        &self,
        req: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError>;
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

    pub fn descriptors(&self) -> Vec<StudioDescriptor> {
        self.order
            .iter()
            .filter_map(|id| {
                self.plugins.get(id).map(|p| StudioDescriptor {
                    manifest: p.manifest(),
                    capabilities: p.capabilities(),
                })
            })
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
    if !args.is_object() {
        return Err(StudioError::Validation(
            "expected tool arguments object".into(),
        ));
    }
    validate_value(&def.parameters_schema, args, "arguments")
}

fn matches_type(value: &Value, ty: &str) -> bool {
    match ty {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value
            .as_number()
            .is_some_and(|n| n.as_i128().is_some() || n.as_f64().is_some_and(|f| f.fract() == 0.0)),
        "number" => value.is_number(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn compare_numbers(left: &Number, right: &Number) -> Option<Ordering> {
    if let (Some(a), Some(b)) = (left.as_i128(), right.as_i128()) {
        return Some(a.cmp(&b));
    }
    let a = left.as_f64()?;
    let b = right.as_f64()?;
    // A 64-bit integer can round to the adjacent float. Break such ties
    // using the original integer and the exact integral value of the float.
    Some(a.partial_cmp(&b)?.then_with(|| {
        left.as_i128()
            .unwrap_or(a as i128)
            .cmp(&right.as_i128().unwrap_or(b as i128))
    }))
}

fn enum_value_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => compare_numbers(a, b) == Some(Ordering::Equal),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| enum_value_eq(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, x)| b.get(k).is_some_and(|y| enum_value_eq(x, y)))
        }
        _ => left == right,
    }
}

fn validate_value(schema: &Value, value: &Value, path: &str) -> Result<(), StudioError> {
    let invalid =
        |reason: &str| StudioError::Validation(format!("invalid tool argument {path}: {reason}"));
    let valid_type = match schema.get("type") {
        Some(Value::String(ty)) => matches_type(value, ty),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .any(|ty| matches_type(value, ty)),
        _ => true,
    };
    if schema == false || !valid_type {
        return Err(invalid("value is not allowed by the schema"));
    }
    if let Some(choices) = schema["enum"].as_array()
        && !choices.iter().any(|choice| enum_value_eq(choice, value))
    {
        return Err(invalid("value is outside the enum"));
    }
    if let Some(n) = value.as_number() {
        if let Some(min) = schema["minimum"].as_number()
            && !compare_numbers(n, min).is_some_and(Ordering::is_ge)
        {
            return Err(invalid("value is below the minimum"));
        }
        if let Some(max) = schema["maximum"].as_number()
            && !compare_numbers(n, max).is_some_and(Ordering::is_le)
        {
            return Err(invalid("value is above the maximum"));
        }
    }
    if let Some(object) = value.as_object() {
        validate_object(schema, object, path)?;
    }
    if let (Some(array), Some(items)) = (value.as_array(), schema.get("items")) {
        for (index, item) in array.iter().enumerate() {
            validate_value(items, item, &format!("{path}[{index}]"))?;
        }
    }
    if let Some(branches) = schema["oneOf"].as_array() {
        let matches = branches
            .iter()
            .filter(|branch| validate_value(branch, value, path).is_ok());
        if matches.take(2).count() != 1 {
            return Err(invalid("expected exactly one matching oneOf branch"));
        }
    }
    Ok(())
}

fn validate_object(
    schema: &Value,
    object: &Map<String, Value>,
    path: &str,
) -> Result<(), StudioError> {
    for key in schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| k.as_str())
    {
        if !object.contains_key(key) {
            return Err(StudioError::Validation(format!(
                "missing tool argument {path}.{key}"
            )));
        }
    }
    for (key, value) in object {
        if let Some(rule) = schema["properties"].get(key) {
            validate_value(rule, value, &format!("{path}.{key}"))?;
        } else if let Some(extra) = schema.get("additionalProperties") {
            if extra == false {
                return Err(StudioError::Validation(format!(
                    "unknown tool argument {path}.{key}"
                )));
            }
            if extra.is_object() {
                validate_value(extra, value, &format!("{path}.{key}"))?;
            }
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

    fn tool_with_input(rule: Value) -> ToolDef {
        ToolDef {
            parameters_schema: json!({"required": ["input"], "properties": {"input": rule}}),
            ..sample_tool()
        }
    }

    #[test]
    fn validates_nested_array_items_properties_and_enums() {
        let tool = tool_with_input(json!({
            "type": "array", "items": {
                "type": "object", "required": ["mode"], "additionalProperties": false,
                "properties": {
                    "mode": {"type": ["string", "null"], "enum": ["draft", null]},
                    "labels": {"type": "object", "additionalProperties": {"enum": [["score", 1]]}}
                }
            }
        }));
        let validate = |items: Value| validate_tool_arguments(&tool, &json!({"input": items}));
        assert!(
            validate(json!([{"mode":"draft"}, {"mode":null, "labels":{"a":["score", 1.0]}}]))
                .is_ok()
        );
        for (items, path) in [
            (json!([{"mode":null}, {}]), "input[1].mode"),
            (json!([{"mode":"final"}]), "input[0].mode"),
            (json!([{"mode":false}]), "input[0].mode"),
            (json!([{"mode":null, "extra":1}]), "input[0].extra"),
            (
                json!([{"mode":null, "labels":{"a":["score", 2]}}]),
                "input[0].labels.a",
            ),
            (json!([null]), "input[0]"),
        ] {
            assert!(validate(items).unwrap_err().to_string().contains(path));
        }
    }

    #[test]
    fn numeric_bounds_are_inclusive_and_preserve_integer_precision() {
        for (min, max, valid, invalid) in [
            (json!(-3), json!(0), json!(-3), json!(-4)),
            (json!(-1.25), json!(2.5), json!(2.5), json!(2.51)),
            (json!(-1.25), json!(2.5), json!(-1.25), json!(-1.5)),
            (
                json!(u64::MAX - 1),
                json!(u64::MAX),
                json!(u64::MAX),
                json!(u64::MAX - 2),
            ),
            (
                json!(i64::MIN + 1),
                json!(0.0),
                json!(i64::MIN + 1),
                json!(i64::MIN),
            ),
            (
                json!(0),
                json!(9007199254740992.0),
                json!(9007199254740992_u64),
                json!(9007199254740993_u64),
            ),
            (
                json!(9007199254740993_u64),
                json!(u64::MAX),
                json!(9007199254740994.0),
                json!(9007199254740992.0),
            ),
            (
                json!(0),
                json!(u64::MAX),
                json!(u64::MAX),
                json!(18446744073709551616.0),
            ),
        ] {
            let tool = tool_with_input(json!({"type":"number", "minimum":min, "maximum":max}));
            assert!(
                validate_tool_arguments(&tool, &json!({"input": valid})).is_ok(),
                "{valid}"
            );
            assert!(
                validate_tool_arguments(&tool, &json!({"input": invalid})).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn one_of_requires_exactly_one_branch_and_applies_sibling_rules() {
        let tool = tool_with_input(json!({
            "additionalProperties": false,
            "properties": {"text": {}, "patch": {}},
            "oneOf": [
                {"type":"object", "required":["text"], "properties":{"text":{"type":"string"}}},
                {"type":"object", "required":["patch"], "properties":{"patch":{"type":"array", "items":{"type":"string"}}}}
            ]
        }));
        for input in [json!({"text":"a"}), json!({"patch":["a"]})] {
            assert!(validate_tool_arguments(&tool, &json!({"input":input})).is_ok());
        }
        for input in [
            json!({}),
            json!(null),
            json!({"text":"a", "patch":[]}),
            json!({"patch":[1]}),
            json!({"text":"a", "extra":0}),
        ] {
            assert!(validate_tool_arguments(&tool, &json!({"input":input})).is_err());
        }
    }
}

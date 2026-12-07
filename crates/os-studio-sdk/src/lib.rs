//! Thin StudioPlugin trait & out-of-process worker / Scoped MCP Gate contract.
//! Zero coupling to concrete studios (video / code / research / etc.).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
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

/// Result of a bounded [`StudioRegistry::shutdown_all_with_timeout`] sweep.
#[derive(Debug, Default)]
pub struct ShutdownReport {
    pub completed_plugins: Vec<String>,
    pub timed_out_plugins: Vec<String>,
    pub errors: Vec<(String, StudioError)>,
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

    /// Shuts down every registered plugin, bounding each plugin's shutdown future by
    /// `per_plugin_timeout` so one hung plugin never stalls subsequent plugins.
    pub async fn shutdown_all_with_timeout(&self, per_plugin_timeout: Duration) -> ShutdownReport {
        let mut report = ShutdownReport::default();
        for id in &self.order {
            let Some(plugin) = self.plugins.get(id) else {
                continue;
            };
            match run_with_timeout(per_plugin_timeout, plugin.shutdown()).await {
                Ok(Ok(())) => report.completed_plugins.push(id.clone()),
                Ok(Err(err)) => report.errors.push((id.clone(), err)),
                Err(()) => {
                    report.timed_out_plugins.push(id.clone());
                    report.errors.push((
                        id.clone(),
                        StudioError::Message(format!(
                            "plugin `{id}` shutdown timed out after {}ms",
                            per_plugin_timeout.as_millis()
                        )),
                    ));
                }
            }
        }
        report
    }
}

struct TimeoutState {
    done: bool,
    fired: bool,
    waker: Option<std::task::Waker>,
}

struct TimeoutGuard(Arc<(Mutex<TimeoutState>, Condvar)>);

impl Drop for TimeoutGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        if let Ok(mut state) = lock.lock() {
            state.done = true;
            cvar.notify_one();
        }
    }
}

async fn run_with_timeout<F, T>(duration: Duration, fut: F) -> Result<T, ()>
where
    F: std::future::Future<Output = T>,
{
    let shared = Arc::new((
        Mutex::new(TimeoutState {
            done: false,
            fired: false,
            waker: None,
        }),
        Condvar::new(),
    ));
    let _guard = TimeoutGuard(Arc::clone(&shared));
    let mut pinned = std::pin::pin!(fut);
    let mut spawned = false;

    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(val) = pinned.as_mut().poll(cx) {
            return std::task::Poll::Ready(Ok(val));
        }
        if duration.is_zero() {
            return std::task::Poll::Ready(Err(()));
        }
        let (lock, _) = &*shared;
        let mut state = lock.lock().expect("shutdown timeout mutex poisoned");
        if state.fired {
            return std::task::Poll::Ready(Err(()));
        }
        state.waker = Some(cx.waker().clone());
        if !spawned {
            spawned = true;
            let thread_shared = Arc::clone(&shared);
            drop(state);
            if std::thread::Builder::new()
                .name("studio-shutdown-timeout".into())
                .spawn(move || {
                    let (lock, cvar) = &*thread_shared;
                    let mut state = lock.lock().expect("shutdown timeout mutex poisoned");
                    let deadline = std::time::Instant::now() + duration;
                    while !state.done {
                        let now = std::time::Instant::now();
                        if now >= deadline {
                            state.fired = true;
                            if let Some(waker) = state.waker.take() {
                                drop(state);
                                waker.wake();
                            }
                            return;
                        }
                        let (guard, _) = cvar
                            .wait_timeout(state, deadline.saturating_duration_since(now))
                            .expect("shutdown timeout mutex poisoned");
                        state = guard;
                    }
                })
                .is_err()
            {
                return std::task::Poll::Ready(Err(()));
            }
        }
        std::task::Poll::Pending
    })
    .await
}

const SUPPORTED_SCHEMA_TYPES: &[&str] = &[
    "string", "boolean", "integer", "number", "object", "array", "null",
];

const ALLOWED_SCHEMA_KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "oneOf",
    "description",
    "default",
    "title",
    "minLength",
    "maxLength",
    "pattern",
    "minimum",
    "maximum",
    "minItems",
    "maxItems",
];

/// Validates that a tool's JSON Schema uses only supported structural, metadata, and enforced constraint keywords.
///
/// Rejects unrecognized constraint keywords (such as `exclusiveMinimum`, `uniqueItems`, `allOf`)
/// so unsupported constraints are never silently ignored during argument validation.
///
/// # Errors
///
/// Returns [`StudioError::Validation`] if `schema` contains an unsupported keyword or malformed constraint.
pub fn validate_tool_schema(schema: &Value) -> Result<(), StudioError> {
    if schema.is_boolean() {
        return Ok(());
    }
    let Some(obj) = schema.as_object() else {
        return Err(StudioError::Validation(
            "tool schema must be an object or boolean".into(),
        ));
    };

    for (key, value) in obj {
        if !ALLOWED_SCHEMA_KEYWORDS.contains(&key.as_str()) {
            return Err(StudioError::Validation(format!(
                "unsupported tool schema keyword `{key}`"
            )));
        }
        match key.as_str() {
            "type" => match value {
                Value::String(ty) if SUPPORTED_SCHEMA_TYPES.contains(&ty.as_str()) => {}
                Value::Array(types) if !types.is_empty() => {
                    for item in types {
                        let Some(ty) = item.as_str() else {
                            return Err(StudioError::Validation(
                                "schema `type` array entries must be strings".into(),
                            ));
                        };
                        if !SUPPORTED_SCHEMA_TYPES.contains(&ty) {
                            return Err(StudioError::Validation(format!(
                                "unsupported schema `type` `{ty}`"
                            )));
                        }
                    }
                }
                _ => {
                    return Err(StudioError::Validation(
                        "schema `type` must be a valid JSON schema type string or non-empty array"
                            .into(),
                    ));
                }
            },
            "properties" => {
                let Some(props) = value.as_object() else {
                    return Err(StudioError::Validation(
                        "schema `properties` must be an object".into(),
                    ));
                };
                for subschema in props.values() {
                    validate_tool_schema(subschema)?;
                }
            }
            "required" => {
                let Some(req) = value.as_array() else {
                    return Err(StudioError::Validation(
                        "schema `required` must be an array of strings".into(),
                    ));
                };
                if req.iter().any(|item| !item.is_string()) {
                    return Err(StudioError::Validation(
                        "schema `required` entries must be strings".into(),
                    ));
                }
            }
            "additionalProperties" | "items" => {
                validate_tool_schema(value)?;
            }
            "enum" => {
                let Some(choices) = value.as_array() else {
                    return Err(StudioError::Validation(
                        "schema `enum` must be a non-empty array".into(),
                    ));
                };
                if choices.is_empty() {
                    return Err(StudioError::Validation(
                        "schema `enum` must not be empty".into(),
                    ));
                }
            }
            "oneOf" => {
                let Some(branches) = value.as_array() else {
                    return Err(StudioError::Validation(
                        "schema `oneOf` must be a non-empty array".into(),
                    ));
                };
                if branches.is_empty() {
                    return Err(StudioError::Validation(
                        "schema `oneOf` must not be empty".into(),
                    ));
                }
                for branch in branches {
                    validate_tool_schema(branch)?;
                }
            }
            "description" | "title" => {
                if !value.is_string() {
                    return Err(StudioError::Validation(format!(
                        "schema `{key}` must be a string"
                    )));
                }
            }
            "default" => {}
            "minLength" | "maxLength" | "minItems" | "maxItems" => {
                if value.as_u64().is_none() {
                    return Err(StudioError::Validation(format!(
                        "schema `{key}` must be a non-negative integer"
                    )));
                }
            }
            "minimum" | "maximum" => {
                if !value.is_number() {
                    return Err(StudioError::Validation(format!(
                        "schema `{key}` must be a number"
                    )));
                }
            }
            "pattern" => {
                let Some(pat) = value.as_str() else {
                    return Err(StudioError::Validation(
                        "schema `pattern` must be a string".into(),
                    ));
                };
                compile_pattern(pat)?;
            }
            _ => {}
        }
    }

    if let (Some(min_len), Some(max_len)) = (
        obj.get("minLength").and_then(Value::as_u64),
        obj.get("maxLength").and_then(Value::as_u64),
    ) && min_len > max_len
    {
        return Err(StudioError::Validation(
            "schema `minLength` cannot exceed `maxLength`".into(),
        ));
    }
    if let (Some(min_items), Some(max_items)) = (
        obj.get("minItems").and_then(Value::as_u64),
        obj.get("maxItems").and_then(Value::as_u64),
    ) && min_items > max_items
    {
        return Err(StudioError::Validation(
            "schema `minItems` cannot exceed `maxItems`".into(),
        ));
    }
    if let (Some(min_num), Some(max_num)) = (
        obj.get("minimum").and_then(Value::as_number),
        obj.get("maximum").and_then(Value::as_number),
    ) && compare_numbers(min_num, max_num) == Some(Ordering::Greater)
    {
        return Err(StudioError::Validation(
            "schema `minimum` cannot exceed `maximum`".into(),
        ));
    }

    Ok(())
}

/// Validates tool call arguments against a [`ToolDef`]'s JSON Schema.
pub fn validate_tool_arguments(def: &ToolDef, args: &Value) -> Result<(), StudioError> {
    validate_tool_schema(&def.parameters_schema)?;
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
    if let Some(allow) = schema.as_bool() {
        return if allow {
            Ok(())
        } else {
            Err(invalid("value is not allowed by the schema"))
        };
    }
    let valid_type = match schema.get("type") {
        Some(Value::String(ty)) => matches_type(value, ty),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .any(|ty| matches_type(value, ty)),
        _ => true,
    };
    if !valid_type {
        return Err(invalid("value is not allowed by the schema"));
    }
    if let Some(choices) = schema.get("enum").and_then(Value::as_array)
        && !choices.iter().any(|choice| enum_value_eq(choice, value))
    {
        return Err(invalid("value is outside the enum"));
    }
    if let Some(text) = value.as_str() {
        let char_len = text.chars().count() as u64;
        if let Some(min_len) = schema.get("minLength").and_then(Value::as_u64)
            && char_len < min_len
        {
            return Err(invalid("string length is below minLength"));
        }
        if let Some(max_len) = schema.get("maxLength").and_then(Value::as_u64)
            && char_len > max_len
        {
            return Err(invalid("string length exceeds maxLength"));
        }
        if let Some(pat) = schema.get("pattern").and_then(Value::as_str) {
            let compiled = compile_pattern(pat)?;
            if !compiled.is_match(text) {
                return Err(invalid("string does not match pattern"));
            }
        }
    }
    if let Some(n) = value.as_number() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_number)
            && !compare_numbers(n, min).is_some_and(Ordering::is_ge)
        {
            return Err(invalid("value is below the minimum"));
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_number)
            && !compare_numbers(n, max).is_some_and(Ordering::is_le)
        {
            return Err(invalid("value is above the maximum"));
        }
    }
    if let Some(object) = value.as_object() {
        validate_object(schema, object, path)?;
    }
    if let Some(array) = value.as_array() {
        let len = array.len() as u64;
        if let Some(min_items) = schema.get("minItems").and_then(Value::as_u64)
            && len < min_items
        {
            return Err(invalid("array length is below minItems"));
        }
        if let Some(max_items) = schema.get("maxItems").and_then(Value::as_u64)
            && len > max_items
        {
            return Err(invalid("array length exceeds maxItems"));
        }
        if let Some(items) = schema.get("items") {
            for (index, item) in array.iter().enumerate() {
                validate_value(items, item, &format!("{path}[{index}]"))?;
            }
        }
    }
    if let Some(branches) = schema.get("oneOf").and_then(Value::as_array) {
        let matches = branches
            .iter()
            .filter(|branch| validate_value(branch, value, path).is_ok());
        if matches.take(2).count() != 1 {
            return Err(invalid("expected exactly one matching oneOf branch"));
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
enum CharMatcher {
    AnyNonNewline,
    Literal(char),
    Digit,
    NotDigit,
    Word,
    NotWord,
    Space,
    NotSpace,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
        nested: Vec<CharMatcher>,
    },
}

impl CharMatcher {
    fn matches(&self, ch: char) -> bool {
        match self {
            Self::AnyNonNewline => ch != '\n',
            Self::Literal(c) => ch == *c,
            Self::Digit => ch.is_ascii_digit(),
            Self::NotDigit => !ch.is_ascii_digit(),
            Self::Word => ch.is_ascii_alphanumeric() || ch == '_',
            Self::NotWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
            Self::Space => ch.is_whitespace(),
            Self::NotSpace => !ch.is_whitespace(),
            Self::Class {
                negated,
                ranges,
                nested,
            } => {
                let hit = ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi)
                    || nested.iter().any(|m| m.matches(ch));
                if *negated { !hit } else { hit }
            }
        }
    }
}

#[derive(Clone, Debug)]
enum NfaState {
    Match,
    Char(CharMatcher, usize),
    Jump(usize),
    Split(usize, usize),
    AnchorStart(usize),
    AnchorEnd(usize),
}

struct Nfa {
    states: Vec<NfaState>,
    start: usize,
}

#[derive(Clone, Debug)]
enum Ast {
    Empty,
    AnchorStart,
    AnchorEnd,
    Matcher(CharMatcher),
    Seq(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat {
        inner: Box<Ast>,
        min: usize,
        max: Option<usize>,
    },
}

struct PatternParser<'a> {
    chars: Vec<char>,
    pos: usize,
    raw: &'a str,
}

impl<'a> PatternParser<'a> {
    fn new(raw: &'a str) -> Self {
        Self {
            chars: raw.chars().collect(),
            pos: 0,
            raw,
        }
    }

    fn err(&self, msg: &str) -> StudioError {
        StudioError::Validation(format!("invalid schema pattern `{}`: {msg}", self.raw))
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse(&mut self) -> Result<Ast, StudioError> {
        let ast = self.parse_alt()?;
        if let Some(ch) = self.peek() {
            return Err(self.err(&format!("unexpected `{ch}`")));
        }
        Ok(ast)
    }

    fn parse_alt(&mut self) -> Result<Ast, StudioError> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().expect("non-empty branches"))
        } else {
            Ok(Ast::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> Result<Ast, StudioError> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            let atom = self.parse_atom()?;
            let repeated = self.parse_quantifier(atom)?;
            items.push(repeated);
        }
        if items.is_empty() {
            Ok(Ast::Empty)
        } else if items.len() == 1 {
            Ok(items.pop().expect("non-empty seq"))
        } else {
            Ok(Ast::Seq(items))
        }
    }

    fn parse_atom(&mut self) -> Result<Ast, StudioError> {
        let Some(ch) = self.next() else {
            return Err(self.err("unexpected end of pattern"));
        };
        match ch {
            '^' => Ok(Ast::AnchorStart),
            '$' => Ok(Ast::AnchorEnd),
            '.' => Ok(Ast::Matcher(CharMatcher::AnyNonNewline)),
            '(' => {
                if self.peek() == Some('?') {
                    self.pos += 1;
                    if self.next() != Some(':') {
                        return Err(self.err("unsupported group prefix"));
                    }
                }
                let inner = self.parse_alt()?;
                if self.next() != Some(')') {
                    return Err(self.err("unclosed group `(`"));
                }
                Ok(inner)
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape(),
            '*' | '+' | '?' | '{' => Err(self.err(&format!("dangling quantifier `{ch}`"))),
            other => Ok(Ast::Matcher(CharMatcher::Literal(other))),
        }
    }

    fn parse_escape(&mut self) -> Result<Ast, StudioError> {
        let Some(ch) = self.next() else {
            return Err(self.err("trailing backslash"));
        };
        let matcher = match ch {
            'd' => CharMatcher::Digit,
            'D' => CharMatcher::NotDigit,
            'w' => CharMatcher::Word,
            'W' => CharMatcher::NotWord,
            's' => CharMatcher::Space,
            'S' => CharMatcher::NotSpace,
            'n' => CharMatcher::Literal('\n'),
            'r' => CharMatcher::Literal('\r'),
            't' => CharMatcher::Literal('\t'),
            other => CharMatcher::Literal(other),
        };
        Ok(Ast::Matcher(matcher))
    }

    fn parse_class(&mut self) -> Result<Ast, StudioError> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        let mut nested = Vec::new();
        let mut first = true;
        loop {
            let Some(ch) = self.next() else {
                return Err(self.err("unclosed character class `[`"));
            };
            if ch == ']' && !first {
                break;
            }
            first = false;
            if ch == '\\' {
                let Some(esc) = self.next() else {
                    return Err(self.err("trailing backslash in character class"));
                };
                match esc {
                    'd' => nested.push(CharMatcher::Digit),
                    'D' => nested.push(CharMatcher::NotDigit),
                    'w' => nested.push(CharMatcher::Word),
                    'W' => nested.push(CharMatcher::NotWord),
                    's' => nested.push(CharMatcher::Space),
                    'S' => nested.push(CharMatcher::NotSpace),
                    'n' => ranges.push(('\n', '\n')),
                    'r' => ranges.push(('\r', '\r')),
                    't' => ranges.push(('\t', '\t')),
                    other => ranges.push((other, other)),
                }
                continue;
            }
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&c| c != ']') {
                self.pos += 1;
                let end = match self.next() {
                    Some('\\') => match self.next() {
                        Some('n') => '\n',
                        Some('r') => '\r',
                        Some('t') => '\t',
                        Some(other) => other,
                        None => return Err(self.err("trailing backslash in character range")),
                    },
                    Some(c) => c,
                    None => return Err(self.err("unclosed character range")),
                };
                if ch > end {
                    return Err(self.err("out-of-order character range"));
                }
                ranges.push((ch, end));
            } else {
                ranges.push((ch, ch));
            }
        }
        Ok(Ast::Matcher(CharMatcher::Class {
            negated,
            ranges,
            nested,
        }))
    }

    fn parse_quantifier(&mut self, atom: Ast) -> Result<Ast, StudioError> {
        let Some(q) = self.peek() else {
            return Ok(atom);
        };
        let (min, max) = match q {
            '*' => {
                self.pos += 1;
                (0, None)
            }
            '+' => {
                self.pos += 1;
                (1, None)
            }
            '?' => {
                self.pos += 1;
                (0, Some(1))
            }
            '{' => {
                self.pos += 1;
                let min = self.parse_digits()?;
                let max = match self.next() {
                    Some('}') => Some(min),
                    Some(',') => {
                        if self.peek() == Some('}') {
                            self.pos += 1;
                            None
                        } else {
                            let max_val = self.parse_digits()?;
                            if self.next() != Some('}') {
                                return Err(self.err("unclosed `{m,n}` quantifier"));
                            }
                            if max_val < min {
                                return Err(self.err("invalid `{m,n}` quantifier range"));
                            }
                            Some(max_val)
                        }
                    }
                    _ => return Err(self.err("malformed `{...}` quantifier")),
                };
                if min > 1_024 || max.is_some_and(|m| m > 1_024) {
                    return Err(self.err("quantifier repetition count exceeds limit (1024)"));
                }
                (min, max)
            }
            _ => return Ok(atom),
        };
        if matches!(atom, Ast::AnchorStart | Ast::AnchorEnd) {
            return Err(self.err("cannot quantify anchor"));
        }
        // Consume optional lazy modifier (`*?`, `+?`, `??`, `{m,n}?`); NFA only checks existence.
        if self.peek() == Some('?') {
            self.pos += 1;
        }
        Ok(Ast::Repeat {
            inner: Box::new(atom),
            min,
            max,
        })
    }

    fn parse_digits(&mut self) -> Result<usize, StudioError> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(self.err("expected integer in `{...}` quantifier"));
        }
        let s: String = self.chars[start..self.pos].iter().collect();
        s.parse::<usize>()
            .map_err(|_| self.err("quantifier integer overflow"))
    }
}

struct NfaCompiler {
    states: Vec<NfaState>,
}

impl NfaCompiler {
    fn new() -> Self {
        Self { states: Vec::new() }
    }

    fn push(&mut self, state: NfaState) -> usize {
        let idx = self.states.len();
        self.states.push(state);
        idx
    }

    fn compile_into(&mut self, ast: &Ast, next: usize) -> usize {
        match ast {
            Ast::Empty => next,
            Ast::AnchorStart => self.push(NfaState::AnchorStart(next)),
            Ast::AnchorEnd => self.push(NfaState::AnchorEnd(next)),
            Ast::Matcher(m) => self.push(NfaState::Char(m.clone(), next)),
            Ast::Seq(items) => {
                let mut target = next;
                for item in items.iter().rev() {
                    target = self.compile_into(item, target);
                }
                target
            }
            Ast::Alt(branches) => {
                let mut current = self.compile_into(branches.last().expect("non-empty alt"), next);
                for branch in branches[..branches.len() - 1].iter().rev() {
                    let b = self.compile_into(branch, next);
                    current = self.push(NfaState::Split(b, current));
                }
                current
            }
            Ast::Repeat { inner, min, max } => {
                let mut target = match max {
                    None => {
                        let split = self.push(NfaState::Jump(0));
                        let body = self.compile_into(inner, split);
                        self.states[split] = NfaState::Split(body, next);
                        split
                    }
                    Some(max_count) => {
                        let mut tail = next;
                        let optional = max_count.saturating_sub(*min);
                        for _ in 0..optional {
                            let body = self.compile_into(inner, tail);
                            tail = self.push(NfaState::Split(body, tail));
                        }
                        tail
                    }
                };
                for _ in 0..*min {
                    target = self.compile_into(inner, target);
                }
                target
            }
        }
    }
}

fn compile_pattern(raw: &str) -> Result<Nfa, StudioError> {
    let ast = PatternParser::new(raw).parse()?;
    let mut compiler = NfaCompiler::new();
    let match_state = compiler.push(NfaState::Match);
    let start = compiler.compile_into(&ast, match_state);
    Ok(Nfa {
        states: compiler.states,
        start,
    })
}

impl Nfa {
    fn eps_closure(&self, seeds: &[usize], pos: usize, len: usize) -> Vec<usize> {
        let mut visited = HashSet::new();
        let mut stack = Vec::new();
        let mut out = Vec::new();
        for &s in seeds {
            if visited.insert(s) {
                stack.push(s);
            }
        }
        while let Some(idx) = stack.pop() {
            match &self.states[idx] {
                NfaState::Jump(next) => {
                    if visited.insert(*next) {
                        stack.push(*next);
                    }
                }
                NfaState::Split(a, b) => {
                    if visited.insert(*a) {
                        stack.push(*a);
                    }
                    if visited.insert(*b) {
                        stack.push(*b);
                    }
                }
                NfaState::AnchorStart(next) => {
                    if pos == 0 && visited.insert(*next) {
                        stack.push(*next);
                    }
                }
                NfaState::AnchorEnd(next) => {
                    if pos == len && visited.insert(*next) {
                        stack.push(*next);
                    }
                }
                NfaState::Match | NfaState::Char(_, _) => {
                    out.push(idx);
                }
            }
        }
        out
    }

    fn is_match(&self, input: &str) -> bool {
        let chars: Vec<char> = input.chars().collect();
        let len = chars.len();
        for start_pos in 0..=len {
            let mut active = self.eps_closure(&[self.start], start_pos, len);
            if active
                .iter()
                .any(|&idx| matches!(self.states[idx], NfaState::Match))
            {
                return true;
            }
            for (pos, &ch) in chars.iter().enumerate().skip(start_pos) {
                if active.is_empty() {
                    break;
                }
                let mut next_seeds = Vec::new();
                for &idx in &active {
                    if let NfaState::Char(matcher, next) = &self.states[idx]
                        && matcher.matches(ch)
                    {
                        next_seeds.push(*next);
                    }
                }
                active = self.eps_closure(&next_seeds, pos + 1, len);
                if active
                    .iter()
                    .any(|&idx| matches!(self.states[idx], NfaState::Match))
                {
                    return true;
                }
            }
        }
        false
    }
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

    #[test]
    fn schema_validation_enforces_string_array_constraints_and_rejects_unsupported_keywords() {
        // Metadata keywords (`description`, `default`, `title`) and enforced constraints pass.
        let valid_tool = ToolDef {
            name: "create_clip".into(),
            description: "Create clip".into(),
            parameters_schema: json!({
                "type": "object",
                "title": "CreateClipArgs",
                "description": "Validated parameters",
                "required": ["slug", "tags"],
                "additionalProperties": false,
                "properties": {
                    "slug": {
                        "type": "string",
                        "description": "Clip slug",
                        "default": "clip-1",
                        "minLength": 3,
                        "maxLength": 12,
                        "pattern": "^[a-z0-9-]+$"
                    },
                    "tags": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 3,
                        "items": { "type": "string", "pattern": "^(intro|outro|\\w+)$" }
                    }
                }
            }),
            is_write: true,
            is_concurrency_safe: false,
        };
        assert!(validate_tool_schema(&valid_tool.parameters_schema).is_ok());
        assert!(
            validate_tool_arguments(
                &valid_tool,
                &json!({"slug": "clip-01", "tags": ["intro", "scene_2"]})
            )
            .is_ok()
        );

        // Enforce minLength, maxLength, pattern, minItems, maxItems.
        for bad in [
            json!({"slug": "ab", "tags": ["intro"]}),
            json!({"slug": "too-long-slug-name", "tags": ["intro"]}),
            json!({"slug": "Bad_Slug", "tags": ["intro"]}),
            json!({"slug": "clip-01", "tags": []}),
            json!({"slug": "clip-01", "tags": ["a", "b", "c", "d"]}),
            json!({"slug": "clip-01", "tags": ["bad-tag!"]}),
        ] {
            assert!(
                validate_tool_arguments(&valid_tool, &bad).is_err(),
                "expected rejection for {bad}"
            );
        }

        // Unrecognized constraint keywords MUST be rejected rather than silently ignored.
        for unsupported in [
            json!({"type": "object", "properties": {"fps": {"type": "number", "exclusiveMinimum": 0}}}),
            json!({"type": "object", "properties": {"items": {"type": "array", "uniqueItems": true}}}),
            json!({"allOf": [{"type": "object"}]}),
            json!({"type": "object", "properties": {"name": {"type": "string", "pattern": "[unclosed"}}}),
        ] {
            let err = validate_tool_schema(&unsupported)
                .expect_err("unsupported or invalid schema must fail validation");
            assert!(matches!(err, StudioError::Validation(_)));
        }
    }

    #[test]
    fn shutdown_all_with_timeout_bounds_hung_plugins_without_blocking_siblings() {
        struct MockPlugin {
            id: &'static str,
            hang: bool,
            fail: bool,
            shut_down: std::sync::Arc<std::sync::atomic::AtomicBool>,
        }

        #[async_trait]
        impl StudioPlugin for MockPlugin {
            fn manifest(&self) -> StudioManifest {
                StudioManifest {
                    id: self.id.into(),
                    label: self.id.into(),
                    icon: "box".into(),
                    concurrency_mode: ConcurrencyMode::ResourceLease,
                    cost_unit_label: None,
                }
            }
            async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
                Ok(vec![])
            }
            async fn call_tool(
                &self,
                _: &StudioSessionCtx,
                _: ToolCall,
            ) -> Result<ToolResult, StudioError> {
                Ok(ToolResult::default())
            }
            async fn render_context(
                &self,
                _: &StudioSessionCtx,
            ) -> Result<StudioContextBlock, StudioError> {
                Ok(StudioContextBlock {
                    guide: String::new(),
                    state: String::new(),
                    state_hash: String::new(),
                })
            }
            fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
                vec![]
            }
            async fn verify_edits(
                &self,
                _: &StudioSessionCtx,
                _: &[String],
            ) -> Result<Vec<String>, StudioError> {
                Ok(vec![])
            }
            async fn prepare_workspace(
                &self,
                _: PrepareWorkspaceReq,
            ) -> Result<WorkspaceHandle, StudioError> {
                unreachable!()
            }
            async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
                Ok(())
            }
            async fn shutdown(&self) -> Result<(), StudioError> {
                if self.hang {
                    std::future::pending::<()>().await;
                }
                self.shut_down
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                if self.fail {
                    Err(StudioError::Message("boom".into()))
                } else {
                    Ok(())
                }
            }
        }

        let hung_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ok_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let err_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let mut registry = StudioRegistry::new();
        registry.register(Arc::new(MockPlugin {
            id: "hung-studio",
            hang: true,
            fail: false,
            shut_down: Arc::clone(&hung_flag),
        }));
        registry.register(Arc::new(MockPlugin {
            id: "healthy-studio",
            hang: false,
            fail: false,
            shut_down: Arc::clone(&ok_flag),
        }));
        registry.register(Arc::new(MockPlugin {
            id: "failing-studio",
            hang: false,
            fail: true,
            shut_down: Arc::clone(&err_flag),
        }));

        // Run against a minimal inline poll loop without requiring tokio in os-studio-sdk.
        let fut = registry.shutdown_all_with_timeout(Duration::from_millis(40));
        let mut pinned = std::pin::pin!(fut);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let start = std::time::Instant::now();
        let report = loop {
            match pinned.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(report) => break report,
                std::task::Poll::Pending => {
                    assert!(
                        start.elapsed() < Duration::from_secs(2),
                        "shutdown_all_with_timeout blocked too long"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };

        assert_eq!(report.timed_out_plugins, vec!["hung-studio"]);
        assert_eq!(report.completed_plugins, vec!["healthy-studio"]);
        assert_eq!(report.errors.len(), 2);
        assert!(!hung_flag.load(std::sync::atomic::Ordering::SeqCst));
        assert!(ok_flag.load(std::sync::atomic::Ordering::SeqCst));
        assert!(err_flag.load(std::sync::atomic::Ordering::SeqCst));
    }
}

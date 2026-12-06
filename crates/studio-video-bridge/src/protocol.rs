//! JSON-RPC 2.0 newline-delimited codec, strictly mirroring
//! `workers/video-node/src/protocol.ts`.
//!
//! Wire contract (from the Node worker):
//! - every frame is a single JSON object terminated by `\n` (NDJSON over stdio);
//! - `jsonrpc` must be exactly `"2.0"`;
//! - `id` is `string | number | null` and is **optional** on requests;
//! - `params` must be a JSON object (never an array);
//! - responses are either `{jsonrpc,id,result}` or `{jsonrpc,id,error:{code,message,data?}}`;
//! - error codes are the five standard JSON-RPC codes plus the worker's parse code.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Protocol version string required on every frame.
pub const JSONRPC_VERSION: &str = "2.0";

/// Invalid JSON received.
pub const RPC_ERR_PARSE: i32 = -32700;
/// Envelope is not a valid JSON-RPC 2.0 request.
pub const RPC_ERR_INVALID_REQUEST: i32 = -32600;
/// Method does not exist.
pub const RPC_ERR_METHOD_NOT_FOUND: i32 = -32601;
/// Params are malformed.
pub const RPC_ERR_INVALID_PARAMS: i32 = -32602;
/// Internal worker failure.
pub const RPC_ERR_INTERNAL: i32 = -32603;

// ---------------------------------------------------------------------------
// Method names
// ---------------------------------------------------------------------------

/// Worker liveness probe (`ping` is the bridge-side alias of `worker/health`).
pub const METHOD_PING: &str = "ping";
/// Workspace scan alias; canonically `studio/call_tool` with `vw_workspace_scan`.
pub const METHOD_SCAN_WORKSPACE: &str = "scan_workspace";
/// Driver listing alias; canonically `drivers/list`.
pub const METHOD_LIST_DRIVERS: &str = "list_drivers";
/// Render queue status alias; canonically `render/status`.
pub const METHOD_QUEUE_STATUS: &str = "queue_status";
/// Read one canvas node.
pub const METHOD_NODE_READ: &str = "node/read";
/// Write one canvas node.
pub const METHOD_NODE_WRITE: &str = "node/write";
/// Update a voice track / voice settings.
pub const METHOD_VOICE_UPDATE: &str = "voice/update";
/// Enqueue a Remotion MP4 export.
pub const METHOD_RENDER_EXPORT: &str = "render/export";

/// Canonical worker methods implemented by `workers/video-node/src/rpc.ts`.
pub const METHOD_WORKER_HEALTH: &str = "worker/health";
/// `studio/manifest`
pub const METHOD_STUDIO_MANIFEST: &str = "studio/manifest";
/// `studio/list_tools`
pub const METHOD_STUDIO_LIST_TOOLS: &str = "studio/list_tools";
/// `studio/call_tool`
pub const METHOD_STUDIO_CALL_TOOL: &str = "studio/call_tool";
/// `studio/render_context`
pub const METHOD_STUDIO_RENDER_CONTEXT: &str = "studio/render_context";
/// `studio/resolve_lease_keys`
pub const METHOD_STUDIO_RESOLVE_LEASE_KEYS: &str = "studio/resolve_lease_keys";
/// `studio/verify_edits`
pub const METHOD_STUDIO_VERIFY_EDITS: &str = "studio/verify_edits";
/// `drivers/list`
pub const METHOD_DRIVERS_LIST: &str = "drivers/list";
/// `drivers/describe`
pub const METHOD_DRIVERS_DESCRIBE: &str = "drivers/describe";
/// `legacy/scan_home`
pub const METHOD_LEGACY_SCAN_HOME: &str = "legacy/scan_home";
/// `render/enqueue`
pub const METHOD_RENDER_ENQUEUE: &str = "render/enqueue";
/// `render/status`
pub const METHOD_RENDER_STATUS: &str = "render/status";

/// Maps a bridge-side method name onto the canonical worker method.
///
/// Aliases keep the Rust tool surface stable while the Node worker keeps its
/// `studio/*` / `drivers/*` / `render/*` namespaces.
pub fn canonical_method(method: &str) -> &str {
    match method {
        METHOD_PING => METHOD_WORKER_HEALTH,
        METHOD_SCAN_WORKSPACE => METHOD_STUDIO_CALL_TOOL,
        METHOD_LIST_DRIVERS => METHOD_DRIVERS_LIST,
        METHOD_QUEUE_STATUS => METHOD_RENDER_STATUS,
        METHOD_NODE_READ | METHOD_NODE_WRITE | METHOD_VOICE_UPDATE => METHOD_STUDIO_CALL_TOOL,
        METHOD_RENDER_EXPORT => METHOD_RENDER_ENQUEUE,
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Envelope types
// ---------------------------------------------------------------------------

/// `string | number | null` — mirrors `JsonRpcId`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum JsonRpcId {
    /// Explicit `null` id (used for parse errors / notifications).
    Null,
    /// Numeric id.
    Number(i64),
    /// String id.
    Text(String),
}

impl JsonRpcId {
    /// Builds an id from any `serde_json::Value`, mapping unsupported shapes to `Null`.
    pub fn from_value(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Number(n) => n.as_i64().map(Self::Number).unwrap_or(Self::Null),
            Value::String(s) => Self::Text(s.clone()),
            _ => Self::Null,
        }
    }

    /// Converts back to JSON.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Number(n) => Value::from(*n),
            Self::Text(s) => Value::String(s.clone()),
        }
    }

    /// True when the id is JSON `null`.
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
}

impl fmt::Display for JsonRpcId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => write!(f, "null"),
            Self::Number(n) => write!(f, "{n}"),
            Self::Text(s) => write!(f, "{s}"),
        }
    }
}

impl Serialize for JsonRpcId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_none(),
            Self::Number(n) => serializer.serialize_i64(*n),
            Self::Text(s) => serializer.serialize_str(s),
        }
    }
}

impl<'de> Deserialize<'de> for JsonRpcId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(Self::from_value(&value))
    }
}

/// Outbound request frame.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    /// Always `"2.0"`.
    pub jsonrpc: String,
    /// Optional correlation id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<JsonRpcId>,
    /// Method name.
    pub method: String,
    /// Object params (never an array).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcRequest {
    /// Builds a request with an explicit id.
    pub fn new(id: JsonRpcId, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id: Some(id),
            method: method.into(),
            params: Some(params),
        }
    }

    /// Builds a notification (no id).
    pub fn notification(method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id: None,
            method: method.into(),
            params: Some(params),
        }
    }

    /// Validates the envelope exactly like the Node `handleRequest`.
    pub fn validate(&self) -> Result<(), CodecError> {
        if self.jsonrpc != JSONRPC_VERSION {
            return Err(CodecError::InvalidRequest(
                "invalid JSON-RPC 2.0 request envelope".to_string(),
            ));
        }
        if self.method.is_empty() {
            return Err(CodecError::InvalidRequest(
                "invalid JSON-RPC 2.0 request envelope".to_string(),
            ));
        }
        if let Some(params) = &self.params {
            if !params.is_object() {
                return Err(CodecError::InvalidParams(
                    "params must be a JSON object".to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Builds the exact `params` object for `studio/call_tool` on the worker.
    pub fn studio_call_tool_params(ctx: &WorkerSessionCtx, call: &WorkerToolCall) -> Value {
        serde_json::json!({ "ctx": ctx, "call": call })
    }

    /// Builds the exact `params` object for `studio/render_context` on the worker.
    pub fn studio_render_context_params(ctx: &WorkerSessionCtx) -> Value {
        serde_json::json!({ "ctx": ctx })
    }

    /// Builds the exact `params` object for `studio/verify_edits` on the worker.
    pub fn studio_verify_edits_params(ctx: &WorkerSessionCtx, targets: &[String]) -> Value {
        serde_json::json!({ "ctx": ctx, "targets": targets })
    }

    /// Builds the exact `params` object for `studio/resolve_lease_keys` on the worker.
    pub fn studio_resolve_lease_keys_params(tool: &str, args: &Value) -> Value {
        serde_json::json!({ "tool": tool, "args": args })
    }
}

/// Error object — mirrors `JsonRpcErrorObject`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JsonRpcErrorObject {
    /// Numeric error code.
    pub code: i32,
    /// Human readable message.
    pub message: String,
    /// Optional structured payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcErrorObject {
    /// Builds an error object.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Attaches structured data.
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
}

/// Inbound response frame.
#[derive(Clone, Debug)]
pub enum JsonRpcResponse {
    /// `{"jsonrpc":"2.0","id":…,"result":…}`
    Success {
        /// Correlation id (`null` when the worker could not determine one).
        id: JsonRpcId,
        /// Method result.
        result: Value,
    },
    /// `{"jsonrpc":"2.0","id":…,"error":{…}}`
    Failure {
        /// Correlation id.
        id: JsonRpcId,
        /// Error object.
        error: JsonRpcErrorObject,
    },
}

impl JsonRpcResponse {
    /// Correlation id.
    pub fn id(&self) -> &JsonRpcId {
        match self {
            Self::Success { id, .. } | Self::Failure { id, .. } => id,
        }
    }

    /// `result` when successful.
    pub fn result(&self) -> Option<&Value> {
        match self {
            Self::Success { result, .. } => Some(result),
            Self::Failure { .. } => None,
        }
    }

    /// `error` when failed.
    pub fn error(&self) -> Option<&JsonRpcErrorObject> {
        match self {
            Self::Success { .. } => None,
            Self::Failure { error, .. } => Some(error),
        }
    }

    /// True when the frame carries a `result`.
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Success { .. })
    }

    /// Builds a success frame.
    pub fn success(id: JsonRpcId, result: Value) -> Self {
        Self::Success { id, result }
    }

    /// Builds a failure frame.
    pub fn failure(id: JsonRpcId, error: JsonRpcErrorObject) -> Self {
        Self::Failure { id, error }
    }

    /// Serializes to the exact wire object.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Success { id, result } => {
                let mut map = Map::new();
                map.insert("jsonrpc".into(), Value::String(JSONRPC_VERSION.into()));
                map.insert("id".into(), id.to_value());
                map.insert("result".into(), result.clone());
                Value::Object(map)
            }
            Self::Failure { id, error } => {
                let mut map = Map::new();
                map.insert("jsonrpc".into(), Value::String(JSONRPC_VERSION.into()));
                map.insert("id".into(), id.to_value());
                map.insert(
                    "error".into(),
                    serde_json::to_value(error).unwrap_or(Value::Null),
                );
                Value::Object(map)
            }
        }
    }
}

/// Codec failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// The line was not valid JSON (`-32700`).
    Parse(String),
    /// The envelope was not a valid JSON-RPC 2.0 request (`-32600`).
    InvalidRequest(String),
    /// `params` was not an object (`-32602`).
    InvalidParams(String),
    /// The response frame was malformed.
    MalformedResponse(String),
}

impl CodecError {
    /// JSON-RPC code for this failure.
    pub fn code(&self) -> i32 {
        match self {
            Self::Parse(_) => RPC_ERR_PARSE,
            Self::InvalidRequest(_) => RPC_ERR_INVALID_REQUEST,
            Self::InvalidParams(_) => RPC_ERR_INVALID_PARAMS,
            Self::MalformedResponse(_) => RPC_ERR_INTERNAL,
        }
    }
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(m) => write!(f, "parse error: {m}"),
            Self::InvalidRequest(m) => write!(f, "invalid request: {m}"),
            Self::InvalidParams(m) => write!(f, "invalid params: {m}"),
            Self::MalformedResponse(m) => write!(f, "malformed response: {m}"),
        }
    }
}

impl std::error::Error for CodecError {}

// ---------------------------------------------------------------------------
// Line codec
// ---------------------------------------------------------------------------

/// Encodes any serializable frame as a single NDJSON line (trailing `\n` included).
///
/// Embedded newlines are escaped by `serde_json`, so the output never contains a
/// raw line break — which is what the Node worker's `readline` requires.
pub fn encode_line<T: Serialize>(frame: &T) -> Result<String, CodecError> {
    let json = serde_json::to_string(frame)
        .map_err(|e| CodecError::MalformedResponse(format!("cannot serialize frame: {e}")))?;
    debug_assert!(!json.contains('\n'));
    Ok(format!("{json}\n"))
}

/// Encodes a response frame as an NDJSON line.
pub fn encode_response_line(response: &JsonRpcResponse) -> Result<String, CodecError> {
    encode_line(&response.to_value())
}

/// Decodes one NDJSON line into a request, applying the worker's validation rules.
pub fn decode_request_line(line: &str) -> Result<JsonRpcRequest, CodecError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(CodecError::Parse("empty frame".to_string()));
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|e| CodecError::Parse(format!("invalid JSON: {e}")))?;
    let Value::Object(map) = value else {
        return Err(CodecError::InvalidRequest(
            "request must be a JSON object".to_string(),
        ));
    };
    let request = JsonRpcRequest {
        jsonrpc: map
            .get("jsonrpc")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        id: map.get("id").map(JsonRpcId::from_value),
        method: map
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        params: map.get("params").cloned(),
    };
    request.validate()?;
    Ok(request)
}

/// Decodes one NDJSON line into a response frame.
pub fn decode_response_line(line: &str) -> Result<JsonRpcResponse, CodecError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(CodecError::MalformedResponse("empty frame".to_string()));
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|e| CodecError::MalformedResponse(format!("invalid JSON: {e}")))?;
    let Value::Object(map) = value else {
        return Err(CodecError::MalformedResponse(
            "response must be a JSON object".to_string(),
        ));
    };
    let version = map
        .get("jsonrpc")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if version != JSONRPC_VERSION {
        return Err(CodecError::MalformedResponse(format!(
            "unexpected jsonrpc version: {version:?}"
        )));
    }
    let id = map
        .get("id")
        .map(JsonRpcId::from_value)
        .unwrap_or(JsonRpcId::Null);

    if let Some(error) = map.get("error") {
        let error: JsonRpcErrorObject = serde_json::from_value(error.clone())
            .map_err(|e| CodecError::MalformedResponse(format!("malformed error object: {e}")))?;
        return Ok(JsonRpcResponse::Failure { id, error });
    }
    match map.get("result") {
        Some(result) => Ok(JsonRpcResponse::Success {
            id,
            result: result.clone(),
        }),
        None => Err(CodecError::MalformedResponse(
            "response has neither `result` nor `error`".to_string(),
        )),
    }
}

// ---------------------------------------------------------------------------
// Payload types (mirror protocol.ts)
// ---------------------------------------------------------------------------

/// `StudioManifest` as emitted by the Node worker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerManifest {
    /// Always `"video"`.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Icon token.
    pub icon: String,
    /// Always `"resource_lease"`.
    pub concurrency_mode: String,
    /// Cost unit label (`成片导出`).
    pub cost_unit_label: String,
}

/// `StudioSessionCtx` as serialized toward the worker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerSessionCtx {
    /// Studio id (`video`).
    pub studio_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Absolute workspace base.
    pub root_path: String,
    /// Thread id.
    pub thread_id: String,
    /// Role id.
    pub role_id: String,
    /// Optional focus payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_json: Option<Value>,
}

/// `ToolDef` as serialized toward the worker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerToolDef {
    /// Tool name.
    pub name: String,
    /// Description.
    pub description: String,
    /// JSON-Schema parameter object.
    pub parameters_schema: Value,
    /// Mutates the workspace.
    pub is_write: bool,
    /// Safe to run concurrently.
    pub is_concurrency_safe: bool,
}

/// `ToolCall` as serialized toward the worker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerToolCall {
    /// Call id.
    pub call_id: String,
    /// Tool name.
    pub name: String,
    /// Argument object.
    pub arguments: Value,
}

/// `ToolResult` as returned by the worker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerToolResult {
    /// Success flag.
    pub ok: bool,
    /// Content blocks.
    #[serde(default)]
    pub content: Vec<Value>,
    /// Written targets.
    #[serde(default)]
    pub wrote_targets: Vec<String>,
}

/// `StudioContextBlock` as returned by the worker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerContextBlock {
    /// Guide text.
    pub guide: String,
    /// State text.
    pub state: String,
    /// State hash.
    pub state_hash: String,
}

/// `DriverSummary` — mirrors the Node `summarizeDriver` output.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriverSummary {
    /// Driver id (`dashscope`, `ark`, ...).
    pub id: String,
    /// Display label.
    pub label: String,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Supported categories.
    #[serde(default)]
    pub categories: Vec<String>,
    /// Category → capability list.
    #[serde(default)]
    pub supports: Map<String, Value>,
    /// Declared parameter fields.
    #[serde(default)]
    pub fields: Vec<DriverField>,
    /// Category → default model ids.
    #[serde(default)]
    pub default_models: Map<String, Value>,
    /// Managed voice support.
    #[serde(default)]
    pub supports_managed_voice: bool,
    /// Inline asset transport.
    #[serde(default)]
    pub inline_assets: bool,
}

/// One driver parameter field.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriverField {
    /// Field key.
    pub key: String,
    /// Display label.
    pub label: String,
    /// Declared type (`type` is a Rust keyword).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub field_type: Option<String>,
    /// Whether the field is optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
}

/// `RenderJobStatus`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RenderJobStatus {
    /// Waiting for a semaphore slot.
    Queued,
    /// Currently rendering.
    Running,
    /// Finished successfully.
    Completed,
    /// Finished with an error.
    Failed,
}

impl RenderJobStatus {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

/// `RenderJobSpec` — enqueue payload.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenderJobSpec {
    /// Optional caller-supplied job id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    /// Owning workspace id.
    pub workspace_id: String,
    /// Absolute workspace root.
    pub root_path: String,
    /// Remotion composition id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_id: Option<String>,
    /// Workspace-relative MP4 output path.
    pub output_rel_path: String,
    /// Optional deliverable id for cost attribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
}

/// `RenderJobRecord`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenderJobRecord {
    /// Job id.
    pub job_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace root.
    pub root_path: String,
    /// Resolved composition id.
    pub composition_id: String,
    /// Workspace-relative output path.
    pub output_rel_path: String,
    /// Optional deliverable id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
    /// Current status.
    pub status: RenderJobStatus,
    /// Creation timestamp (epoch millis).
    pub created_at_ms: i64,
    /// Start timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    /// Finish timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
    /// Failure reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Absolute output path once completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
}

/// `RenderQueueStats`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenderQueueStats {
    /// Clamped concurrency limit (`1..=2`).
    pub limit: u32,
    /// Currently rendering jobs.
    pub active: u32,
    /// Jobs waiting for a slot.
    pub queued: u32,
    /// Successfully completed jobs.
    pub completed: u32,
    /// Failed jobs.
    pub failed: u32,
    /// Highest observed `active`.
    pub peak_active: u32,
}

/// `WorkspaceScanSummary` — mirrors `workspace-scanner.ts`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceScanSummary {
    /// Resolved root path.
    pub root_path: String,
    /// Whether `canvas.json` exists.
    pub has_canvas: bool,
    /// Number of scanned files.
    pub total_files: u64,
    /// Whether the scan hit `MAX_SCAN_ENTRIES`.
    pub truncated: bool,
    /// Extension histogram.
    #[serde(default)]
    pub by_extension: Map<String, Value>,
    /// First N relative paths.
    #[serde(default)]
    pub sample_files: Vec<String>,
    /// 16-char state hash.
    pub state_hash: String,
}

/// `node/read` params.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeReadParams {
    /// Absolute workspace root.
    pub root_path: String,
    /// Node id inside `canvas.json`.
    pub node_id: String,
}

/// `node/write` params.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeWriteParams {
    /// Absolute workspace root.
    pub root_path: String,
    /// Node id inside `canvas.json`.
    pub node_id: String,
    /// Node payload (free-form JSON owned by the video domain).
    pub node: Value,
    /// Optional CAS guard: expected `state_hash` before the write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_state_hash: Option<String>,
}

/// `voice/update` params.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VoiceUpdateParams {
    /// Absolute workspace root.
    pub root_path: String,
    /// Owning node id.
    pub node_id: String,
    /// Voice track / voice asset id.
    pub voice: String,
    /// Workspace-relative asset path the voice writes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Voice settings payload (free-form JSON).
    pub settings: Value,
}

/// `render/export` params.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenderExportParams {
    /// Workspace id.
    pub workspace_id: String,
    /// Absolute workspace root.
    pub root_path: String,
    /// Remotion composition id (defaults to `Main` in the worker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_id: Option<String>,
    /// Workspace-relative MP4 output path.
    pub output_rel_path: String,
    /// Optional deliverable id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
    /// Optional caller-supplied job id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

/// `queue_status` / `render/status` params.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueStatusParams {
    /// Optional single-job filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

/// Envelope returned by `render/enqueue` and `render/status`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenderStatusEnvelope {
    /// Single job (when `job_id` was supplied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<RenderJobRecord>,
    /// All jobs (when no `job_id` was supplied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs: Option<Vec<RenderJobRecord>>,
    /// Queue stats.
    pub stats: RenderQueueStats,
}

/// `worker/health` result.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerHealth {
    /// Always `true` on a healthy worker.
    pub ok: bool,
    /// Worker package name.
    pub worker: String,
    /// Worker version.
    pub version: String,
    /// `process.version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// Built-in driver ids.
    #[serde(default)]
    pub driver_ids: Vec<String>,
    /// Render queue stats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<RenderQueueStats>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn constants_match_the_typescript_protocol() {
        assert_eq!(JSONRPC_VERSION, "2.0");
        assert_eq!(RPC_ERR_PARSE, -32700);
        assert_eq!(RPC_ERR_INVALID_REQUEST, -32600);
        assert_eq!(RPC_ERR_METHOD_NOT_FOUND, -32601);
        assert_eq!(RPC_ERR_INVALID_PARAMS, -32602);
        assert_eq!(RPC_ERR_INTERNAL, -32603);
    }

    #[test]
    fn request_roundtrip_preserves_id_method_and_params() {
        let request = JsonRpcRequest::new(
            JsonRpcId::Number(7),
            METHOD_SCAN_WORKSPACE,
            json!({ "root_path": "D:/proj", "deep": { "a": 1 } }),
        );
        let line = encode_line(&request).expect("encode");
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1, "NDJSON must be single-line");

        let decoded = decode_request_line(&line).expect("decode");
        assert_eq!(decoded.jsonrpc, JSONRPC_VERSION);
        assert_eq!(decoded.id, Some(JsonRpcId::Number(7)));
        assert_eq!(decoded.method, METHOD_SCAN_WORKSPACE);
        assert_eq!(decoded.params.as_ref().unwrap()["root_path"], "D:/proj");
    }

    #[test]
    fn string_and_null_ids_roundtrip() {
        for id in [JsonRpcId::Text("abc".into()), JsonRpcId::Null] {
            let request = JsonRpcRequest::new(id.clone(), METHOD_PING, json!({}));
            let line = encode_line(&request).expect("encode");
            let decoded = decode_request_line(&line).expect("decode");
            assert_eq!(decoded.id, Some(id));
        }
    }

    #[test]
    fn notifications_omit_the_id_field() {
        let request = JsonRpcRequest::notification(METHOD_PING, json!({}));
        let line = encode_line(&request).expect("encode");
        assert!(!line.contains("\"id\""));
        let decoded = decode_request_line(&line).expect("decode");
        assert_eq!(decoded.id, None);
    }

    #[test]
    fn invalid_envelopes_are_rejected_like_the_worker() {
        assert_eq!(
            decode_request_line("{not json").unwrap_err().code(),
            RPC_ERR_PARSE
        );
        assert_eq!(
            decode_request_line("   ").unwrap_err().code(),
            RPC_ERR_PARSE
        );
        assert_eq!(
            decode_request_line("[1,2]").unwrap_err().code(),
            RPC_ERR_INVALID_REQUEST
        );
        assert_eq!(
            decode_request_line(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#)
                .unwrap_err()
                .code(),
            RPC_ERR_INVALID_REQUEST
        );
        assert_eq!(
            decode_request_line(r#"{"jsonrpc":"2.0","id":1}"#)
                .unwrap_err()
                .code(),
            RPC_ERR_INVALID_REQUEST
        );
        assert_eq!(
            decode_request_line(r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":[1]}"#)
                .unwrap_err()
                .code(),
            RPC_ERR_INVALID_PARAMS
        );
    }

    #[test]
    fn success_response_roundtrip() {
        let response = JsonRpcResponse::success(
            JsonRpcId::Number(1),
            json!({ "ok": true, "worker": "@meridian/video-node" }),
        );
        let line = encode_response_line(&response).expect("encode");
        let decoded = decode_response_line(&line).expect("decode");
        assert!(decoded.is_success());
        assert_eq!(decoded.id(), &JsonRpcId::Number(1));
        assert_eq!(decoded.result().unwrap()["ok"], json!(true));
        assert!(decoded.error().is_none());
    }

    #[test]
    fn failure_response_roundtrip_with_data() {
        let response = JsonRpcResponse::failure(
            JsonRpcId::Null,
            JsonRpcErrorObject::new(RPC_ERR_METHOD_NOT_FOUND, "method not found: nope")
                .with_data(json!({ "method": "nope" })),
        );
        let line = encode_response_line(&response).expect("encode");
        let decoded = decode_response_line(&line).expect("decode");
        let error = decoded.error().expect("error");
        assert_eq!(error.code, RPC_ERR_METHOD_NOT_FOUND);
        assert_eq!(error.message, "method not found: nope");
        assert_eq!(error.data.as_ref().unwrap()["method"], "nope");
        assert!(decoded.result().is_none());
    }

    #[test]
    fn malformed_responses_are_rejected() {
        assert!(decode_response_line("{}").is_err());
        assert!(decode_response_line(r#"{"jsonrpc":"2.0","id":1}"#).is_err());
        assert!(decode_response_line(r#"{"jsonrpc":"1.0","id":1,"result":{}}"#).is_err());
        assert!(decode_response_line("nope").is_err());
    }

    #[test]
    fn alias_methods_map_to_canonical_worker_methods() {
        assert_eq!(canonical_method(METHOD_PING), METHOD_WORKER_HEALTH);
        assert_eq!(
            canonical_method(METHOD_SCAN_WORKSPACE),
            METHOD_STUDIO_CALL_TOOL
        );
        assert_eq!(canonical_method(METHOD_LIST_DRIVERS), METHOD_DRIVERS_LIST);
        assert_eq!(canonical_method(METHOD_QUEUE_STATUS), METHOD_RENDER_STATUS);
        assert_eq!(canonical_method(METHOD_NODE_READ), METHOD_STUDIO_CALL_TOOL);
        assert_eq!(canonical_method(METHOD_NODE_WRITE), METHOD_STUDIO_CALL_TOOL);
        assert_eq!(
            canonical_method(METHOD_VOICE_UPDATE),
            METHOD_STUDIO_CALL_TOOL
        );
        assert_eq!(
            canonical_method(METHOD_RENDER_EXPORT),
            METHOD_RENDER_ENQUEUE
        );
        assert_eq!(
            canonical_method(METHOD_DRIVERS_DESCRIBE),
            METHOD_DRIVERS_DESCRIBE
        );
    }

    #[test]
    fn payload_types_roundtrip_against_the_typescript_shapes() {
        let spec = RenderJobSpec {
            job_id: Some("ren_1".into()),
            workspace_id: "ws".into(),
            root_path: "D:/proj".into(),
            composition_id: Some("Main".into()),
            output_rel_path: "out/final.mp4".into(),
            deliverable_id: Some("del_1".into()),
        };
        let value = serde_json::to_value(&spec).expect("to_value");
        assert_eq!(value["output_rel_path"], "out/final.mp4");
        assert_eq!(
            serde_json::from_value::<RenderJobSpec>(value).unwrap(),
            spec
        );

        let stats = RenderQueueStats {
            limit: 2,
            active: 1,
            queued: 3,
            completed: 4,
            failed: 0,
            peak_active: 2,
        };
        let round: RenderQueueStats =
            serde_json::from_value(serde_json::to_value(stats).unwrap()).unwrap();
        assert_eq!(round, stats);

        let record = RenderJobRecord {
            job_id: "ren_1".into(),
            workspace_id: "ws".into(),
            root_path: "D:/proj".into(),
            composition_id: "Main".into(),
            output_rel_path: "out/final.mp4".into(),
            deliverable_id: None,
            status: RenderJobStatus::Running,
            created_at_ms: 1,
            started_at_ms: Some(2),
            finished_at_ms: None,
            error: None,
            output_path: None,
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["status"], "running");
        assert!(json.get("deliverable_id").is_none());
        assert_eq!(
            serde_json::from_value::<RenderJobRecord>(json).unwrap(),
            record
        );
    }

    #[test]
    fn driver_field_uses_the_typescript_type_key() {
        let field = DriverField {
            key: "prompt".into(),
            label: "Prompt".into(),
            field_type: Some("string".into()),
            optional: Some(false),
        };
        let json = serde_json::to_value(&field).unwrap();
        assert_eq!(json["type"], "string");
        assert_eq!(serde_json::from_value::<DriverField>(json).unwrap(), field);
    }

    #[test]
    fn node_and_voice_payloads_roundtrip() {
        let read = NodeReadParams {
            root_path: "D:/p".into(),
            node_id: "n1".into(),
        };
        assert_eq!(
            serde_json::from_value::<NodeReadParams>(serde_json::to_value(&read).unwrap()).unwrap(),
            read
        );

        let write = NodeWriteParams {
            root_path: "D:/p".into(),
            node_id: "n1".into(),
            node: json!({ "kind": "generation" }),
            expected_state_hash: Some("abc123".into()),
        };
        assert_eq!(
            serde_json::from_value::<NodeWriteParams>(serde_json::to_value(&write).unwrap())
                .unwrap(),
            write
        );

        let voice = VoiceUpdateParams {
            root_path: "D:/p".into(),
            node_id: "n2".into(),
            voice: "v1".into(),
            path: Some("audio/v1.wav".into()),
            settings: json!({ "speed": 1.1 }),
        };
        assert_eq!(
            serde_json::from_value::<VoiceUpdateParams>(serde_json::to_value(&voice).unwrap())
                .unwrap(),
            voice
        );
    }

    #[test]
    fn multiline_payloads_stay_on_one_ndjson_frame() {
        let response = JsonRpcResponse::success(
            JsonRpcId::Number(2),
            json!({ "text": "line1\nline2\r\nline3" }),
        );
        let line = encode_response_line(&response).expect("encode");
        assert_eq!(line.matches('\n').count(), 1);
        let decoded = decode_response_line(&line).expect("decode");
        assert_eq!(decoded.result().unwrap()["text"], "line1\nline2\r\nline3");
    }

    #[test]
    fn studio_params_builders_match_the_worker_contract() {
        let ctx = WorkerSessionCtx {
            studio_id: "video".into(),
            workspace_id: "ws".into(),
            root_path: "D:/p".into(),
            thread_id: "t".into(),
            role_id: "director".into(),
            focus_json: None,
        };
        let call = WorkerToolCall {
            call_id: "c1".into(),
            name: "vw_workspace_scan".into(),
            arguments: json!({}),
        };
        let params = JsonRpcRequest::studio_call_tool_params(&ctx, &call);
        assert_eq!(params["ctx"]["root_path"], "D:/p");
        assert_eq!(params["call"]["name"], "vw_workspace_scan");

        assert_eq!(
            JsonRpcRequest::studio_render_context_params(&ctx)["ctx"]["studio_id"],
            "video"
        );
        assert_eq!(
            JsonRpcRequest::studio_verify_edits_params(&ctx, &["a.json".into()])["targets"][0],
            "a.json"
        );
        assert_eq!(
            JsonRpcRequest::studio_resolve_lease_keys_params(
                "vw_node_write",
                &json!({ "node": "n1" })
            )["args"]["node"],
            "n1"
        );
    }

    #[test]
    fn worker_manifest_decodes_with_the_chinese_cost_label() {
        let raw = r#"{"id":"video","label":"Video Studio","icon":"film","concurrency_mode":"resource_lease","cost_unit_label":"成片导出"}"#;
        let manifest: WorkerManifest = serde_json::from_str(raw).expect("decode");
        assert_eq!(manifest.id, "video");
        assert_eq!(manifest.concurrency_mode, "resource_lease");
        assert_eq!(manifest.cost_unit_label, "成片导出");
    }

    #[test]
    fn studio_surface_types_roundtrip() {
        let ctx = WorkerSessionCtx {
            studio_id: "video".into(),
            workspace_id: "ws".into(),
            root_path: "D:/p".into(),
            thread_id: "t".into(),
            role_id: "director".into(),
            focus_json: Some(json!({ "node": "n1" })),
        };
        assert_eq!(
            serde_json::from_value::<WorkerSessionCtx>(serde_json::to_value(&ctx).unwrap())
                .unwrap(),
            ctx
        );

        let tool = WorkerToolDef {
            name: "vw_workspace_scan".into(),
            description: "scan".into(),
            parameters_schema: json!({ "type": "object", "properties": {} }),
            is_write: false,
            is_concurrency_safe: true,
        };
        assert_eq!(
            serde_json::from_value::<WorkerToolDef>(serde_json::to_value(&tool).unwrap()).unwrap(),
            tool
        );

        let call = WorkerToolCall {
            call_id: "c1".into(),
            name: "vw_workspace_scan".into(),
            arguments: json!({}),
        };
        assert_eq!(
            serde_json::from_value::<WorkerToolCall>(serde_json::to_value(&call).unwrap()).unwrap(),
            call
        );

        let result = WorkerToolResult {
            ok: true,
            content: vec![json!({ "scan": { "total_files": 2 } })],
            wrote_targets: vec![],
        };
        assert_eq!(
            serde_json::from_value::<WorkerToolResult>(serde_json::to_value(&result).unwrap())
                .unwrap(),
            result
        );

        let block = WorkerContextBlock {
            guide: "g".into(),
            state: "s".into(),
            state_hash: "h".into(),
        };
        assert_eq!(
            serde_json::from_value::<WorkerContextBlock>(serde_json::to_value(&block).unwrap())
                .unwrap(),
            block
        );
    }

    #[test]
    fn scan_summary_and_render_status_envelope_roundtrip() {
        let raw = r#"{
            "root_path": "D:/p",
            "has_canvas": true,
            "total_files": 2,
            "truncated": false,
            "by_extension": { ".json": 1, ".mp4": 1 },
            "sample_files": ["canvas.json", "footage/clip.mp4"],
            "state_hash": "0123456789abcdef"
        }"#;
        let scan: WorkspaceScanSummary = serde_json::from_str(raw).expect("decode scan");
        assert!(scan.has_canvas);
        assert_eq!(scan.total_files, 2);
        assert_eq!(scan.state_hash.len(), 16);

        let envelope = RenderStatusEnvelope {
            job: None,
            jobs: Some(vec![]),
            stats: RenderQueueStats {
                limit: 2,
                active: 0,
                queued: 0,
                completed: 1,
                failed: 0,
                peak_active: 1,
            },
        };
        assert_eq!(
            serde_json::from_value::<RenderStatusEnvelope>(
                serde_json::to_value(&envelope).unwrap()
            )
            .unwrap(),
            envelope
        );
    }

    #[test]
    fn worker_health_decodes_with_optional_fields() {
        let raw = r#"{
            "ok": true,
            "worker": "@meridian/video-node",
            "version": "0.1.0",
            "node": "v24.0.0",
            "driver_ids": ["custom", "ark"],
            "render": { "limit": 2, "active": 0, "queued": 0, "completed": 0, "failed": 0, "peak_active": 0 }
        }"#;
        let health: WorkerHealth = serde_json::from_str(raw).expect("decode health");
        assert!(health.ok);
        assert_eq!(health.driver_ids.len(), 2);
        assert_eq!(health.render.unwrap().limit, 2);

        let minimal: WorkerHealth =
            serde_json::from_str(r#"{"ok":true,"worker":"w","version":"1"}"#).expect("minimal");
        assert!(minimal.node.is_none());
        assert!(minimal.render.is_none());
        assert!(minimal.driver_ids.is_empty());
    }
}

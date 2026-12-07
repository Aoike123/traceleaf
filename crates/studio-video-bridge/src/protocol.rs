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

mod payloads;
pub use payloads::{
    DriverField, DriverSummary, NodeReadParams, NodeWriteParams, QueueStatusParams,
    RENDER_PROTOCOL_VERSION,
    RenderExportParams, RenderJobRecord, RenderJobSpec, RenderJobStatus, RenderQueueStats,
    RenderStatusEnvelope, VoiceUpdateParams, WorkerContextBlock, WorkerHealth, WorkerManifest,
    WorkerSessionCtx, WorkerToolCall, WorkerToolDef, WorkerToolResult, WorkspaceScanSummary,
};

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

#[cfg(test)]
mod tests;

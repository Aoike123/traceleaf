//! Protocol-neutral history and direct provider requests. Credentials only travel in headers.
use crate::{RuntimeError, error};
use async_trait::async_trait;
use os_pool::LlmProtocol;
use os_studio_sdk::{ToolCall, ToolDef, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageInput {
    pub mime: String,
    pub base64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum CanonicalMessage {
    User {
        text: String,
        images: Vec<ImageInput>,
    },
    Assistant {
        text: String,
        calls: Vec<ToolCall>,
        /// Replay signed thinking / tool blocks verbatim only with the originating protocol.
        native: Option<(LlmProtocol, Vec<Value>)>,
    },
    Tool {
        call: ToolCall,
        result: ToolResult,
    },
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CanonicalTranscript {
    pub messages: Vec<CanonicalMessage>,
}
impl CanonicalTranscript {
    /// Strips provider-native replay blocks (`native: None`) across all assistant messages.
    pub fn strip_native_blocks(&mut self) {
        for message in &mut self.messages {
            if let CanonicalMessage::Assistant { native, .. } = message {
                *native = None;
            }
        }
    }

    pub(crate) fn handoff(&self) -> Result<Value, RuntimeError> {
        let mut safe = self.clone();
        safe.strip_native_blocks();
        let redactor = crate::redaction::Redactor::default();
        for message in &mut safe.messages {
            redactor.message(message);
        }
        let mut value = serde_json::to_value(safe).map_err(error)?;
        let messages = value
            .get_mut("messages")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| error("canonical transcript missing messages array"))?;
        for message in messages {
            // Signed provider blocks are replayable only on their original wire protocol.
            if let Some(obj) = message.as_object_mut() {
                obj.remove("native");
            }
        }
        Ok(value)
    }
    /// Serializes a redacted, protocol-neutral JSON value for cross-track handoff.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if transcript serialization fails.
    pub fn pack(&self) -> Result<String, RuntimeError> {
        Ok(self.handoff()?.to_string())
    }
    pub(crate) fn user(&mut self, text: String) {
        self.messages.push(CanonicalMessage::User {
            text,
            images: vec![],
        });
    }
}

pub struct WireRequest {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
}
#[derive(Debug, thiserror::Error)]
pub enum WireError {
    #[error("upstream HTTP {status}")]
    Http {
        status: u16,
        retry_after_ms: Option<u64>,
    },
    #[error("upstream quota exhausted")]
    QuotaExhausted {
        resets_at_ms: Option<i64>,
        window: os_pool::QuotaWindowKind,
    },
    #[error("{0}")]
    Protocol(String),
}
#[async_trait]
pub trait WireBody: Send {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError>;
}
#[async_trait]
pub trait WireTransport: Send + Sync {
    async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError>;
}
pub struct ReqwestWireTransport {
    client: reqwest::Client,
}
impl ReqwestWireTransport {
    /// Builds a direct-connect HTTP transport with proxy and redirect bypasses disabled.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if the underlying `reqwest::Client` cannot be constructed.
    pub fn new() -> Result<Self, RuntimeError> {
        Ok(Self {
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(error)?,
        })
    }
}
struct ResponseBody(reqwest::Response);
#[async_trait]
impl WireBody for ResponseBody {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        self.0
            .chunk()
            .await
            .map(|c| c.map(|b| b.to_vec()))
            .map_err(|e| WireError::Protocol(e.without_url().to_string()))
    }
}
#[async_trait]
impl WireTransport for ReqwestWireTransport {
    async fn send(&self, req: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
        let mut r = self
            .client
            .post(req.url)
            .header("accept", "text/event-stream")
            .json(&req.body);
        for (key, val) in req.headers {
            r = r.header(key, val);
        }
        let res = r
            .send()
            .await
            .map_err(|e| WireError::Protocol(e.without_url().to_string()))?;
        if !res.status().is_success() {
            return Err(WireError::Http {
                status: res.status().as_u16(),
                retry_after_ms: res
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                    .map(|s| s.saturating_mul(1000)),
            });
        }
        Ok(Box::new(ResponseBody(res)))
    }
}

/// Wire framing family shared by built-in and host-registered LLM protocols.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireFamily {
    OpenaiCompletions,
    OpenaiResponses,
    AnthropicMessages,
    GoogleGenerativeAi,
}

impl WireFamily {
    #[must_use]
    pub fn from_wire_family_str(raw: &str) -> Option<Self> {
        match raw.trim() {
            "openai_completions" => Some(Self::OpenaiCompletions),
            "openai_responses" => Some(Self::OpenaiResponses),
            "anthropic_messages" => Some(Self::AnthropicMessages),
            "google_generative_ai" => Some(Self::GoogleGenerativeAi),
            _ => None,
        }
    }
}

/// Extensible registry mapping custom LLM protocol IDs onto supported wire families.
#[derive(Clone, Debug, Default)]
pub struct WireProtocolRegistry {
    custom_families: HashMap<String, WireFamily>,
}

impl WireProtocolRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, protocol_id: impl Into<String>, family: WireFamily) {
        let id = protocol_id.into().trim().to_owned();
        if !id.is_empty() {
            self.custom_families.insert(id, family);
        }
    }

    #[must_use]
    pub fn resolve_family(&self, protocol: &LlmProtocol) -> Option<WireFamily> {
        match protocol {
            LlmProtocol::OpenaiCompletions => Some(WireFamily::OpenaiCompletions),
            LlmProtocol::OpenaiResponses => Some(WireFamily::OpenaiResponses),
            LlmProtocol::AnthropicMessages => Some(WireFamily::AnthropicMessages),
            LlmProtocol::GoogleGenerativeAi => Some(WireFamily::GoogleGenerativeAi),
            LlmProtocol::Unknown(raw) => self.custom_families.get(raw.trim()).copied(),
        }
    }
}

pub(crate) fn resolve_wire_family(
    registry: Option<&WireProtocolRegistry>,
    protocol: &LlmProtocol,
) -> Option<WireFamily> {
    match registry {
        Some(reg) => reg.resolve_family(protocol),
        None => match protocol {
            LlmProtocol::OpenaiCompletions => Some(WireFamily::OpenaiCompletions),
            LlmProtocol::OpenaiResponses => Some(WireFamily::OpenaiResponses),
            LlmProtocol::AnthropicMessages => Some(WireFamily::AnthropicMessages),
            LlmProtocol::GoogleGenerativeAi => Some(WireFamily::GoogleGenerativeAi),
            LlmProtocol::Unknown(_) => None,
        },
    }
}
fn tool_schema_for_family(family: Option<WireFamily>, t: &ToolDef) -> Value {
    let flat = json!({"name":t.name,"description":t.description,"parameters":t.parameters_schema});
    match family {
        Some(WireFamily::OpenaiCompletions) | None => json!({"type":"function","function":flat}),
        Some(WireFamily::OpenaiResponses) => {
            json!({"type":"function","name":t.name,"description":t.description,"parameters":t.parameters_schema})
        }
        Some(WireFamily::AnthropicMessages) => {
            json!({"name":t.name,"description":t.description,"input_schema":t.parameters_schema})
        }
        Some(WireFamily::GoogleGenerativeAi) => {
            json!({"name":t.name,"description":t.description,"parametersJsonSchema":t.parameters_schema})
        }
    }
}
fn grouped(out: &mut Vec<Value>, role: &str, key: &str, parts: Vec<Value>) {
    if let Some(last) = out.last_mut().filter(|m| m["role"] == role)
        && let Some(arr) = last.get_mut(key).and_then(Value::as_array_mut)
    {
        arr.extend(parts);
    } else {
        out.push(json!({"role":role,(key):parts}));
    }
}
/// Converts a canonical transcript into the wire message array for `p`.
#[must_use]
pub fn convert_messages(p: &LlmProtocol, history: &CanonicalTranscript) -> Vec<Value> {
    convert_messages_with_registry(None, p, history)
}

/// Converts a canonical transcript into the wire message array for `p`, consulting `registry`.
#[must_use]
pub fn convert_messages_with_registry(
    registry: Option<&WireProtocolRegistry>,
    p: &LlmProtocol,
    history: &CanonicalTranscript,
) -> Vec<Value> {
    let family = resolve_wire_family(registry, p);
    let mut out = vec![];
    let mut google_ids = std::collections::HashSet::<String>::new();
    for m in &history.messages {
        match m {
            CanonicalMessage::User { text, images } => {
                let mut parts = vec![match family {
                    Some(WireFamily::OpenaiResponses) => json!({"type":"input_text","text":text}),
                    Some(WireFamily::GoogleGenerativeAi) => json!({"text":text}),
                    _ => json!({"type":"text","text":text}),
                }];
                for img in images {
                    let url = || format!("data:{};base64,{}", img.mime, img.base64);
                    parts.push(match family {
                        Some(WireFamily::OpenaiCompletions) | None => {
                            json!({"type":"image_url","image_url":{"url":url()}})
                        }
                        Some(WireFamily::OpenaiResponses) => {
                            json!({"type":"input_image","image_url":url()})
                        }
                        Some(WireFamily::AnthropicMessages) => {
                            json!({"type":"image","source":{"type":"base64","media_type":img.mime,"data":img.base64}})
                        }
                        Some(WireFamily::GoogleGenerativeAi) => {
                            json!({"inlineData":{"mimeType":img.mime,"data":img.base64}})
                        }
                    });
                }
                match family {
                    Some(WireFamily::GoogleGenerativeAi) => {
                        grouped(&mut out, "user", "parts", parts)
                    }
                    Some(WireFamily::AnthropicMessages) => {
                        grouped(&mut out, "user", "content", parts)
                    }
                    _ => out.push(json!({"role":"user","content":parts})),
                }
            }
            CanonicalMessage::Assistant {
                text,
                calls,
                native,
            } => {
                let original = native
                    .as_ref()
                    .filter(|(proto, _)| proto == p)
                    .map(|(_, v)| v);
                match family {
                    Some(WireFamily::OpenaiCompletions) | None => {
                        let mut msg = json!({"role":"assistant","content":text});
                        if !calls.is_empty() {
                            msg["tool_calls"] = calls.iter().map(|c| json!({
                                "id":c.call_id, "type":"function",
                                "function":{"name":c.name,"arguments":c.arguments.to_string()}
                            })).collect();
                        }
                        out.push(msg);
                    }
                    Some(WireFamily::OpenaiResponses) => {
                        if let Some(items) = original {
                            out.extend(items.iter().cloned());
                            continue;
                        }
                        if !text.is_empty() {
                            out.push(json!({"role":"assistant","content":text}));
                        }
                        out.extend(calls.iter().map(|c|json!({"type":"function_call","call_id":c.call_id,"name":c.name,"arguments":c.arguments.to_string()})));
                    }
                    Some(WireFamily::AnthropicMessages | WireFamily::GoogleGenerativeAi) => {
                        let google = family == Some(WireFamily::GoogleGenerativeAi);
                        let parts = original.cloned().unwrap_or_else(|| {
                            let mut parts = vec![];
                            if !text.is_empty() {
                                parts.push(if google {json!({"text":text})} else {json!({"type":"text","text":text})});
                            }
                            for call in calls {
                                let block=if google {
                                    json!({"functionCall":{"name":call.name,"args":call.arguments}})
                                } else {
                                    json!({"type":"tool_use","id":call.call_id,"name":call.name,"input":call.arguments})
                                };
                                parts.push(block);
                            }
                            parts
                        });
                        if google {
                            google_ids.extend(parts.iter().filter_map(|part| {
                                part.pointer("/functionCall/id")?
                                    .as_str()
                                    .map(str::to_owned)
                            }));
                            grouped(&mut out, "model", "parts", parts);
                        } else {
                            grouped(&mut out, "assistant", "content", parts);
                        }
                    }
                }
            }
            CanonicalMessage::Tool { call: c, result: r } => {
                let result = json!({"ok":r.ok,"content":r.content,"wrote_targets":r.wrote_targets});
                match family {
                    Some(WireFamily::OpenaiCompletions) | None => out.push(
                        json!({"role":"tool","tool_call_id":c.call_id,"content":result.to_string()}),
                    ),
                    Some(WireFamily::OpenaiResponses) => out.push(
                        json!({"type":"function_call_output","call_id":c.call_id,"output":result.to_string()}),
                    ),
                    Some(WireFamily::AnthropicMessages) => grouped(
                        &mut out,
                        "user",
                        "content",
                        vec![json!({"type":"tool_result","tool_use_id":c.call_id,"is_error":!r.ok,"content":result.to_string()})],
                    ),
                    Some(WireFamily::GoogleGenerativeAi) => {
                        let mut fr=json!({"name":c.name,"response":result});
                        // Only echo IDs supplied by Gemini; older Gemini models use positional matching.
                        if google_ids.remove(&c.call_id) { fr["id"]=json!(c.call_id); }
                        grouped(&mut out,"user","parts",vec![json!({"functionResponse":fr})]);
                    }
                }
            }
        }
    }
    out
}

/// Builds an HTTP request for `p` using credentials only in headers.
///
/// # Errors
/// Returns [`RuntimeError`] if the protocol is unregistered or the model name is invalid.
#[expect(
    clippy::too_many_arguments,
    reason = "constructs provider wire request from explicit turn parameters"
)]
pub fn build_request(
    p: &LlmProtocol,
    base: &str,
    secret: Option<&str>,
    model: &str,
    effort: Option<&str>,
    system: &str,
    history: &CanonicalTranscript,
    tools: &[ToolDef],
) -> Result<WireRequest, RuntimeError> {
    build_request_with_registry(None, p, base, secret, model, effort, system, history, tools)
}

/// Builds an HTTP request for `p`, consulting `registry` for host-registered custom protocols.
///
/// # Errors
/// Returns [`RuntimeError`] if the protocol is unregistered or the model name is invalid.
#[expect(
    clippy::too_many_arguments,
    reason = "constructs provider wire request from explicit turn parameters"
)]
pub fn build_request_with_registry(
    registry: Option<&WireProtocolRegistry>,
    p: &LlmProtocol,
    base: &str,
    secret: Option<&str>,
    model: &str,
    effort: Option<&str>,
    system: &str,
    history: &CanonicalTranscript,
    tools: &[ToolDef],
) -> Result<WireRequest, RuntimeError> {
    let Some(family) = resolve_wire_family(registry, p) else {
        return Err(RuntimeError::Protocol(format!(
            "unsupported LLM protocol `{}`",
            p.as_str()
        )));
    };
    let mut msgs = convert_messages_with_registry(registry, p, history);
    let defs: Vec<_> = tools
        .iter()
        .map(|t| tool_schema_for_family(Some(family), t))
        .collect();
    let mut headers = BTreeMap::new();
    if let Some(secret) = secret {
        let (k, v) = match family {
            WireFamily::AnthropicMessages => ("x-api-key", secret.to_owned()),
            WireFamily::GoogleGenerativeAi => ("x-goog-api-key", secret.to_owned()),
            _ => ("authorization", format!("Bearer {secret}")),
        };
        headers.insert(k.into(), v);
    }
    let (version, route, mut body) = match family {
        WireFamily::OpenaiCompletions => {
            msgs.insert(0, json!({"role":"system","content":system}));
            (
                "v1",
                "chat/completions".into(),
                json!({"model":model,"messages":msgs,"stream":true,"stream_options":{"include_usage":true}}),
            )
        }
        WireFamily::OpenaiResponses => (
            "v1",
            "responses".into(),
            json!({"model":model,"instructions":system,"input":msgs,"stream":true,"store":false,"include":["reasoning.encrypted_content"]}),
        ),
        WireFamily::AnthropicMessages => {
            headers.insert("anthropic-version".into(), "2023-06-01".into());
            (
                "v1",
                "messages".into(),
                json!({"model":model,"system":system,"messages":msgs,"stream":true,"max_tokens":8192}),
            )
        }
        WireFamily::GoogleGenerativeAi => {
            let name = model.strip_prefix("models/").unwrap_or(model);
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
            {
                return Err(RuntimeError::InvalidArgument(
                    "invalid Gemini model name".into(),
                ));
            }
            (
                "v1beta",
                format!("models/{name}:streamGenerateContent?alt=sse"),
                json!({"contents":msgs,"systemInstruction":{"parts":[{"text":system}]}}),
            )
        }
    };
    if !defs.is_empty() {
        body["tools"] = if family == WireFamily::GoogleGenerativeAi {
            json!([{"functionDeclarations":defs}])
        } else {
            json!(defs)
        };
    }
    if let Some(e) = effort {
        match family {
            WireFamily::OpenaiCompletions => body["reasoning_effort"] = json!(e),
            WireFamily::OpenaiResponses => body["reasoning"] = json!({"effort":e}),
            WireFamily::GoogleGenerativeAi => {
                body["generationConfig"] =
                    json!({"thinkingConfig":{"thinkingLevel":e.to_ascii_uppercase()}});
            }
            WireFamily::AnthropicMessages => {
                body["thinking"] = json!({"type":"adaptive"});
                body["output_config"] = json!({"effort":e});
            }
        }
    }
    let base = base.trim_end_matches('/');
    let url = if base.ends_with(&route) {
        base.to_owned()
    } else if base.ends_with(&format!("/{version}"))
        || (family == WireFamily::GoogleGenerativeAi && base.ends_with("/v1"))
    {
        format!("{base}/{route}")
    } else {
        format!("{base}/{version}/{route}")
    };
    Ok(WireRequest { url, headers, body })
}

pub use crate::sse::{SseParser, StreamOutput, Usage};

use crate::{
    DeltaChannel,
    wire::{WireError, WireFamily, WireProtocolRegistry, resolve_wire_family},
};
use os_pool::LlmProtocol;
use os_studio_sdk::ToolCall;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

const MAX_SSE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default, Clone)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}
#[derive(Default)]
pub struct StreamOutput {
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub usage: Usage,
    pub native: Option<(LlmProtocol, Vec<Value>)>,
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    args: String,
}
fn bad(msg: impl ToString) -> WireError {
    WireError::Protocol(msg.to_string())
}
fn str_at<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn count(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap_or(0)
}
fn upstream(v: &Value) -> WireError {
    let status = v["code"]
        .as_u64()
        .or_else(|| v["status_code"].as_u64())
        .and_then(|n| u16::try_from(n).ok())
        .or_else(|| {
            ["type", "code", "status"]
                .iter()
                .find_map(|key| match v[*key].as_str() {
                    Some("rate_limit_error" | "rate_limit_exceeded" | "RESOURCE_EXHAUSTED") => {
                        Some(429)
                    }
                    Some("overloaded_error" | "UNAVAILABLE") => Some(503),
                    Some("server_error" | "api_error" | "INTERNAL") => Some(500),
                    _ => None,
                })
        });
    status.map_or_else(
        || bad("provider returned a stream error"),
        |status| WireError::Http {
            status,
            retry_after_ms: None,
        },
    )
}

/// Splits bytes into SSE records before decoding UTF-8. Handles CR, LF, CRLF,
/// multiline data, comments, usage-only trailers and arbitrarily split chunks.
pub struct SseParser {
    protocol: LlmProtocol,
    family: Option<WireFamily>,
    line: Vec<u8>,
    data: String,
    event: String,
    cr: bool,
    complete: bool,
    incomplete: Option<String>,
    received_usage: bool,
    generated_events: u64,
    pub(crate) terminal: bool,
    output: StreamOutput,
    calls: BTreeMap<u64, PartialCall>,
    native: BTreeMap<u64, Value>,
}
impl SseParser {
    pub fn new(protocol: LlmProtocol) -> Self {
        Self::with_registry(protocol, None)
    }

    #[must_use]
    pub fn with_registry(protocol: LlmProtocol, registry: Option<&WireProtocolRegistry>) -> Self {
        let family = resolve_wire_family(registry, &protocol);
        Self {
            protocol,
            family,
            line: vec![],
            data: String::new(),
            event: String::new(),
            cr: false,
            complete: false,
            incomplete: None,
            received_usage: false,
            generated_events: 0,
            terminal: false,
            output: Default::default(),
            calls: Default::default(),
            native: Default::default(),
        }
    }
    pub(crate) fn generated_events(&self) -> u64 {
        self.generated_events
    }
    pub fn push(
        &mut self,
        bytes: &[u8],
        mut emit: impl FnMut(DeltaChannel, &str),
    ) -> Result<(), WireError> {
        for &b in bytes {
            if self.cr && b == b'\n' {
                self.cr = false;
                continue;
            }
            self.cr = b == b'\r';
            if self.cr || b == b'\n' {
                self.end_line(&mut emit)?;
            } else {
                if self.line.len() == MAX_SSE_BYTES {
                    return Err(bad("SSE line exceeds 4 MiB"));
                }
                self.line.push(b);
            }
        }
        Ok(())
    }
    fn end_line(&mut self, emit: &mut impl FnMut(DeltaChannel, &str)) -> Result<(), WireError> {
        if self.line.is_empty() {
            return self.dispatch(emit);
        }
        let bytes = std::mem::take(&mut self.line);
        let line = std::str::from_utf8(&bytes)
            .map_err(bad)?
            .trim_start_matches('\u{feff}');
        let (field, val) = line.split_once(':').unwrap_or((line, ""));
        let val = val.strip_prefix(' ').unwrap_or(val);
        match field {
            "data" => {
                if self.data.len() + val.len() + 1 > MAX_SSE_BYTES {
                    return Err(bad("SSE data exceeds 4 MiB"));
                }
                self.data.push_str(val);
                self.data.push('\n');
            }
            "event" => self.event = val.into(),
            _ => {}
        }
        Ok(())
    }
    fn delta(
        &mut self,
        channel: DeltaChannel,
        text: &str,
        emit: &mut impl FnMut(DeltaChannel, &str),
    ) {
        if !text.is_empty() {
            self.generated_events += 1;
            if channel == DeltaChannel::Text {
                self.output.text.push_str(text);
            }
            emit(channel, text);
        }
    }
    fn dispatch(&mut self, emit: &mut impl FnMut(DeltaChannel, &str)) -> Result<(), WireError> {
        let data = std::mem::take(&mut self.data);
        let event = std::mem::take(&mut self.event);
        if data.trim().is_empty() {
            return Ok(());
        }
        if data.trim() == "[DONE]" && self.family == Some(WireFamily::OpenaiCompletions) {
            self.terminal = true;
            return Ok(());
        }
        let v: Value = serde_json::from_str(&data).map_err(bad)?;
        let typ = v["type"].as_str().unwrap_or(&event);
        self.capture_usage(&v, typ);
        if !v["error"].is_null() {
            return Err(upstream(&v["error"]));
        }
        match self.family {
            None => {
                return Err(bad(format!(
                    "unsupported LLM protocol `{}`",
                    self.protocol.as_str()
                )));
            }
            Some(WireFamily::OpenaiCompletions) => {
                let c = &v["choices"][0];
                let d = &c["delta"];
                self.delta(DeltaChannel::Text, str_at(d, "content"), emit);
                self.delta(DeltaChannel::Text, str_at(d, "refusal"), emit);
                self.delta(
                    DeltaChannel::Reasoning,
                    str_at(d, "reasoning_content"),
                    emit,
                );
                for t in d["tool_calls"].as_array().into_iter().flatten() {
                    self.generated_events += 1;
                    let a = self.calls.entry(count(t, "index")).or_default();
                    a.id.push_str(str_at(t, "id"));
                    a.name.push_str(str_at(&t["function"], "name"));
                    a.args.push_str(str_at(&t["function"], "arguments"));
                }
                if let Some(stop) = c["finish_reason"].as_str() {
                    match stop {
                        "stop" | "tool_calls" => self.complete = true,
                        // Chat Completions sends usage in a trailer after the finish reason.
                        _ => self.incomplete = Some(format!("incomplete completion: {stop}")),
                    }
                }
            }
            Some(WireFamily::OpenaiResponses) => {
                let idx = count(&v, "output_index");
                match typ {
                    "response.output_text.delta" | "response.refusal.delta" => {
                        self.delta(DeltaChannel::Text, str_at(&v, "delta"), emit)
                    }
                    "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                        self.delta(DeltaChannel::Reasoning, str_at(&v, "delta"), emit)
                    }
                    "response.output_item.added" if v["item"]["type"] == "function_call" => {
                        self.generated_events += 1;
                        let a = self.calls.entry(idx).or_default();
                        a.id = str_at(&v["item"], "call_id").into();
                        a.name = str_at(&v["item"], "name").into();
                    }
                    "response.function_call_arguments.delta" => {
                        self.generated_events += 1;
                        self.calls
                            .entry(idx)
                            .or_default()
                            .args
                            .push_str(str_at(&v, "delta"));
                    }
                    "response.function_call_arguments.done" => {
                        self.calls.entry(idx).or_default().args = str_at(&v, "arguments").into()
                    }
                    "response.output_item.done" => {
                        self.response_item(idx, &v["item"]);
                    }
                    "response.completed" => {
                        self.complete = true;
                        self.terminal = true;
                        if let Some(items) = v["response"]["output"].as_array() {
                            for (i, item) in items.iter().enumerate() {
                                self.response_item(i as u64, item);
                            }
                        }
                    }
                    "response.failed" => return Err(upstream(&v["response"]["error"])),
                    "response.incomplete" => {
                        return Err(bad(format!(
                            "incomplete response: {}",
                            v["response"]["incomplete_details"]["reason"]
                        )));
                    }
                    "error" => return Err(upstream(&v)),
                    _ => {}
                }
            }
            Some(WireFamily::AnthropicMessages) => {
                let idx = count(&v, "index");
                match typ {
                    "message_start" | "message_delta" => {
                        if let Some("max_tokens" | "refusal" | "model_context_window_exceeded") =
                            v["delta"]["stop_reason"].as_str()
                        {
                            return Err(bad("incomplete Anthropic message"));
                        }
                    }
                    "content_block_start" => {
                        let block = &v["content_block"];
                        self.native.insert(idx, block.clone());
                        if block["type"] == "tool_use" {
                            self.generated_events += 1;
                            self.calls.insert(
                                idx,
                                PartialCall {
                                    id: str_at(block, "id").into(),
                                    name: str_at(block, "name").into(),
                                    args: String::new(),
                                },
                            );
                        } else if block["type"] == "text" {
                            self.delta(DeltaChannel::Text, str_at(block, "text"), emit);
                        }
                    }
                    "content_block_delta" => {
                        let d = &v["delta"];
                        let (field, channel) = match str_at(d, "type") {
                            "thinking_delta" => ("thinking", Some(DeltaChannel::Reasoning)),
                            "text_delta" => ("text", Some(DeltaChannel::Text)),
                            "signature_delta" => ("signature", None),
                            "input_json_delta" => {
                                self.generated_events += 1;
                                self.calls
                                    .get_mut(&idx)
                                    .ok_or_else(|| bad("unknown tool block"))?
                                    .args
                                    .push_str(str_at(d, "partial_json"));
                                return Ok(());
                            }
                            _ => return Ok(()),
                        };
                        let s = str_at(d, field);
                        if let Some(ch) = channel {
                            self.delta(ch, s, emit);
                        }
                        if let Some(b) = self.native.get_mut(&idx) {
                            b[field] = json!(format!("{}{s}", str_at(b, field)));
                        }
                    }
                    "message_stop" => {
                        self.complete = true;
                        self.terminal = true;
                    }
                    "error" => return Err(upstream(&v)),
                    _ => {}
                }
            }
            Some(WireFamily::GoogleGenerativeAi) => {
                let c = &v["candidates"][0];
                for part in c["content"]["parts"].as_array().into_iter().flatten() {
                    let i = self.native.len() as u64;
                    self.native.insert(i, part.clone());
                    self.delta(
                        if part["thought"] == true {
                            DeltaChannel::Reasoning
                        } else {
                            DeltaChannel::Text
                        },
                        str_at(part, "text"),
                        emit,
                    );
                    if let Some(f) = part.get("functionCall") {
                        self.generated_events += 1;
                        self.calls.insert(
                            i,
                            PartialCall {
                                id: f["id"]
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| crate::id("call")),
                                name: str_at(f, "name").into(),
                                args: f.get("args").cloned().unwrap_or(json!({})).to_string(),
                            },
                        );
                    }
                }
                if let Some(reason) = c["finishReason"].as_str() {
                    if reason != "STOP" {
                        return Err(bad(format!("Gemini stopped: {reason}")));
                    }
                    self.complete = true;
                }
            }
        }
        Ok(())
    }
    fn response_item(&mut self, i: u64, item: &Value) {
        if item["type"] == "function_call" {
            if !self.calls.contains_key(&i) {
                self.generated_events += 1;
            }
            self.calls.insert(
                i,
                PartialCall {
                    id: str_at(item, "call_id").into(),
                    name: str_at(item, "name").into(),
                    args: str_at(item, "arguments").into(),
                },
            );
        }
        self.native.insert(i, item.clone());
    }
    fn capture_usage(&mut self, v: &Value, typ: &str) {
        let raw = match self.family {
            Some(WireFamily::OpenaiResponses) => &v["response"]["usage"],
            Some(WireFamily::AnthropicMessages) if typ == "message_start" => &v["message"]["usage"],
            Some(WireFamily::GoogleGenerativeAi) => &v["usageMetadata"],
            _ => &v["usage"],
        };
        if !raw.is_object() {
            return;
        }
        self.received_usage = true;
        let u = &mut self.output.usage;
        let set = |dest: &mut u64, value: &Value| {
            if let Some(n) = value.as_u64() {
                *dest = n;
            }
        };
        match self.family {
            Some(WireFamily::OpenaiCompletions | WireFamily::OpenaiResponses) => {
                let (input, output, ind, outd) = if self.family == Some(WireFamily::OpenaiResponses)
                {
                    (
                        "input_tokens",
                        "output_tokens",
                        "input_tokens_details",
                        "output_tokens_details",
                    )
                } else {
                    (
                        "prompt_tokens",
                        "completion_tokens",
                        "prompt_tokens_details",
                        "completion_tokens_details",
                    )
                };
                set(&mut u.input, &raw[input]);
                set(&mut u.output, &raw[output]);
                set(&mut u.reasoning, &raw[outd]["reasoning_tokens"]);
                set(&mut u.cache_read, &raw[ind]["cached_tokens"]);
            }
            Some(WireFamily::AnthropicMessages) => {
                set(&mut u.input, &raw["input_tokens"]);
                set(&mut u.cache_read, &raw["cache_read_input_tokens"]);
                set(&mut u.cache_write, &raw["cache_creation_input_tokens"]);
                set(&mut u.output, &raw["output_tokens"]);
                set(
                    &mut u.reasoning,
                    &raw["output_tokens_details"]["thinking_tokens"],
                );
            }
            Some(WireFamily::GoogleGenerativeAi) => {
                set(&mut u.input, &raw["promptTokenCount"]);
                set(&mut u.output, &raw["candidatesTokenCount"]);
                set(&mut u.reasoning, &raw["thoughtsTokenCount"]);
                set(&mut u.cache_read, &raw["cachedContentTokenCount"]);
            }
            None => {}
        }
    }
    pub(crate) fn received_usage(&self) -> Option<Usage> {
        self.received_usage.then(|| {
            let mut u = self.output.usage.clone();
            if self.family != Some(WireFamily::GoogleGenerativeAi) {
                u.output = u.output.saturating_sub(u.reasoning);
            }
            u
        })
    }
    pub fn finish(
        &mut self,
        mut emit: impl FnMut(DeltaChannel, &str),
    ) -> Result<StreamOutput, WireError> {
        self.end_line(&mut emit)?;
        self.dispatch(&mut emit)?;
        if let Some(reason) = &self.incomplete {
            return Err(bad(reason));
        }
        if !self.complete {
            return Err(bad("stream ended before completion"));
        }
        let mut seen = HashSet::new();
        for (index, c) in std::mem::take(&mut self.calls) {
            if c.name.is_empty() || c.id.is_empty() || !seen.insert(c.id.clone()) {
                return Err(bad("invalid tool call identity"));
            }
            let arguments = if c.args.is_empty() {
                self.native
                    .get(&index)
                    .and_then(|b| b.get("input"))
                    .cloned()
                    .unwrap_or(json!({}))
            } else {
                serde_json::from_str(&c.args).map_err(bad)?
            };
            if self.family == Some(WireFamily::AnthropicMessages)
                && let Some(b) = self.native.get_mut(&index)
            {
                b["input"] = arguments.clone();
            }
            self.output.calls.push(ToolCall {
                call_id: c.id,
                name: c.name,
                arguments,
            });
        }
        if !self.native.is_empty() {
            self.output.native = Some((
                self.protocol.clone(),
                std::mem::take(&mut self.native).into_values().collect(),
            ));
        }
        self.output.usage = self.received_usage().unwrap_or_default();
        Ok(std::mem::take(&mut self.output))
    }
}

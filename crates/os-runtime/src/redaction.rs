use crate::{CanonicalMessage, DeltaChannel, RuntimeEvent, runtime::Turn};
use os_core::RedactionDfa;
use os_studio_sdk::{ToolCall, ToolResult};
use serde_json::Value;
use tokio::sync::broadcast;
use zeroize::Zeroizing;

#[derive(Clone, Default)]
pub(crate) struct Redactor(pub(crate) Vec<Zeroizing<String>>);

// Responses summaries and Gemini parts can split one channel across several
// native blocks, even when the provider sends only a final item.
fn collect_provider_text(value: &Value, reasoning: bool, channels: &mut [String; 2]) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_provider_text(item, reasoning, channels);
            }
        }
        Value::Object(fields) => {
            let reasoning = reasoning
                || value["thought"] == true
                || matches!(
                    value["type"].as_str(),
                    Some("reasoning" | "summary_text" | "thinking")
                );
            for (key, item) in fields {
                if matches!(key.as_str(), "text" | "thinking" | "refusal")
                    && let Some(s) = item.as_str()
                {
                    channels[usize::from(reasoning || key == "thinking")].push_str(s);
                } else {
                    collect_provider_text(item, reasoning, channels);
                }
            }
        }
        _ => {}
    }
}

impl Redactor {
    pub fn add(&mut self, secret: &str) {
        if !secret.is_empty() && !self.0.iter().any(|s| s.as_str() == secret) {
            self.0.push(Zeroizing::new(secret.to_owned()));
        }
    }
    fn stream(&self) -> RedactionDfa {
        RedactionDfa::new(self.0.clone())
    }
    pub fn text(&self, s: &str) -> String {
        let mut dfa = self.stream();
        let mut safe = dfa.push_chunk(s);
        safe.push_str(&dfa.flush());
        safe
    }
    pub(crate) fn value(&self, v: &mut Value) {
        match v {
            Value::String(s) => *s = self.text(s),
            Value::Array(items) => items.iter_mut().for_each(|v| self.value(v)),
            Value::Object(map) => {
                for (key, mut child) in std::mem::take(map) {
                    if matches!(
                        key.to_ascii_lowercase().as_str(),
                        "access_token"
                            | "refresh_token"
                            | "id_token"
                            | "api_key"
                            | "password"
                            | "authorization"
                    ) {
                        child = Value::String("****".into());
                    } else {
                        self.value(&mut child);
                    }
                    map.insert(self.text(&key), child);
                }
            }
            _ => {}
        }
    }
    pub fn call(&self, call: &ToolCall) -> ToolCall {
        let mut safe = call.clone();
        safe.call_id = self.text(&safe.call_id);
        safe.name = self.text(&safe.name);
        self.value(&mut safe.arguments);
        safe
    }
    pub fn result(&self, mut r: ToolResult) -> ToolResult {
        r.content.iter_mut().for_each(|v| self.value(v));
        r.wrote_targets.iter_mut().for_each(|s| *s = self.text(s));
        r
    }
    pub fn message(&self, msg: &mut CanonicalMessage) {
        match msg {
            CanonicalMessage::User { text, .. } => *text = self.text(text),
            CanonicalMessage::Assistant {
                text,
                calls,
                native,
            } => {
                let safe_text = self.text(text);
                let mut changed = safe_text != *text;
                *text = safe_text;
                for call in calls {
                    let safe = self.call(call);
                    changed |= safe.arguments != call.arguments
                        || safe.name != call.name
                        || safe.call_id != call.call_id;
                    *call = safe;
                }
                if let Some((_, blocks)) = native {
                    // Signed provider blocks must stay byte-for-byte replayable.
                    // Use the sanitized canonical representation if any block is sensitive.
                    let mut channels = [String::new(), String::new()];
                    for block in blocks {
                        collect_provider_text(block, false, &mut channels);
                        let mut safe = block.clone();
                        self.value(&mut safe);
                        changed |= safe != *block;
                    }
                    if changed || channels.iter().any(|s| self.text(s) != *s) {
                        *native = None;
                    }
                }
            }
            CanonicalMessage::Tool { call, result } => {
                *call = self.call(call);
                *result = self.result(result.clone());
            }
        }
    }
}

pub(crate) struct DeltaStream {
    text: RedactionDfa,
    reasoning: RedactionDfa,
    events: broadcast::Sender<RuntimeEvent>,
    thread_id: String,
    turn_id: String,
}
impl DeltaStream {
    pub fn new(turn: &Turn) -> Self {
        Self {
            text: turn.redactor.stream(),
            reasoning: turn.redactor.stream(),
            events: turn.events.clone(),
            thread_id: turn.ctx.thread_id.clone(),
            turn_id: turn.id.clone(),
        }
    }
    pub fn push(&mut self, channel: DeltaChannel, raw: &str) {
        let safe = match channel {
            DeltaChannel::Text => self.text.push_chunk(raw),
            DeltaChannel::Reasoning => self.reasoning.push_chunk(raw),
        };
        self.emit(channel, safe);
    }
    fn emit(&self, channel: DeltaChannel, text: String) {
        if !text.is_empty() {
            let _ = self.events.send(RuntimeEvent::StreamDelta {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn_id.clone(),
                channel,
                text,
            });
        }
    }
}
impl Drop for DeltaStream {
    fn drop(&mut self) {
        let text = self.text.flush();
        let reasoning = self.reasoning.flush();
        self.emit(DeltaChannel::Text, text);
        self.emit(DeltaChannel::Reasoning, reasoning);
    }
}

use os_pool::LlmProtocol;
use os_telemetry::ContextBreakdown;
use serde_json::Value;

pub struct ContextSections<'a> {
    pub system_prompt: &'a str,
    pub studio_guide: &'a str,
    pub studio_state: &'a str,
    pub skills_sop: &'a str,
    pub subagents: &'a str,
}
impl ContextSections<'_> {
    fn parts(&self) -> [&str; 5] {
        [
            self.system_prompt,
            self.studio_guide,
            self.studio_state,
            self.skills_sop,
            self.subagents,
        ]
    }
    pub fn transform_context(&self) -> String {
        join(&self.parts())
    }
}
fn join(parts: &[&str]) -> String {
    parts
        .iter()
        .copied()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub struct RequestContext<'a> {
    pub protocol: &'a LlmProtocol,
    pub model: &'a str,
    pub request: &'a Value,
    pub sections: &'a ContextSections<'a>,
}
pub trait ContextEstimator: Send + Sync {
    /// Return a breakdown of this exact outgoing body, and whether counts are model-tokenizer exact.
    fn estimate(&self, ctx: &RequestContext<'_>) -> (ContextBreakdown, bool);
}
/// Count complete model input, including multimodal and message framing, with a host tokenizer.
/// The counter also receives projections of the body for marginal attribution of each category.
pub struct ModelContextEstimator<F> {
    pub context_window: u64,
    pub count_input: F,
}
impl<F> ContextEstimator for ModelContextEstimator<F>
where
    F: Fn(&LlmProtocol, &str, &Value) -> u64 + Send + Sync,
{
    fn estimate(&self, c: &RequestContext<'_>) -> (ContextBreakdown, bool) {
        (
            attribute(c, self.context_window, |body| {
                (self.count_input)(c.protocol, c.model, body)
            }),
            true,
        )
    }
}
pub struct ByteEstimator {
    pub context_window: u64,
}
impl ContextEstimator for ByteEstimator {
    fn estimate(&self, c: &RequestContext<'_>) -> (ContextBreakdown, bool) {
        let (messages, system) = fields(c.protocol);
        let breakdown = attribute(c, self.context_window, |body| {
            let mut bytes = body[messages].to_string().len();
            if *c.protocol != LlmProtocol::OpenaiCompletions {
                bytes += body.pointer(system).map_or(0, |s| s.to_string().len());
            }
            bytes += body.get("tools").map_or(0, |t| t.to_string().len());
            bytes.div_ceil(4) as u64
        });
        (breakdown, false)
    }
}
fn fields(p: &LlmProtocol) -> (&'static str, &'static str) {
    match p {
        LlmProtocol::OpenaiCompletions | LlmProtocol::Unknown(_) => {
            ("messages", "/messages/0/content")
        }
        LlmProtocol::OpenaiResponses => ("input", "/instructions"),
        LlmProtocol::AnthropicMessages => ("messages", "/system"),
        LlmProtocol::GoogleGenerativeAi => ("contents", "/systemInstruction/parts/0/text"),
    }
}
fn remove_results(p: &LlmProtocol, m: &mut Value) -> bool {
    match p {
        LlmProtocol::OpenaiCompletions | LlmProtocol::Unknown(_) => m["role"] != "tool",
        LlmProtocol::OpenaiResponses => m["type"] != "function_call_output",
        LlmProtocol::AnthropicMessages | LlmProtocol::GoogleGenerativeAi => {
            let google = *p == LlmProtocol::GoogleGenerativeAi;
            if let Some(parts) = m[if google { "parts" } else { "content" }].as_array_mut() {
                parts.retain(|v| v["type"] != "tool_result" && v.get("functionResponse").is_none());
                return !parts.is_empty();
            }
            true
        }
    }
}
fn attribute(
    c: &RequestContext<'_>,
    window: u64,
    count: impl Fn(&Value) -> u64,
) -> ContextBreakdown {
    let total = count(c.request);
    let mut remaining = total;
    // A tokenizer can merge tokens at a section boundary. Assign that overlap to the
    // surviving prefix. Categories stay disjoint and sum to the full request count.
    let mut take = |body: &Value| {
        let next = count(body).min(remaining);
        let share = remaining - next;
        remaining = next;
        share
    };
    let (messages, system) = fields(c.protocol);
    let mut body = c.request.clone();
    if let Some(obj) = body.as_object_mut() {
        obj.remove("tools");
    }
    let tools_schema = take(&body);
    if let Some(arr) = body[messages].as_array_mut() {
        arr.retain_mut(|m| remove_results(c.protocol, m));
    }
    let tool_results = take(&body);
    if let Some(arr) = body[messages].as_array_mut() {
        arr.retain(|m| *c.protocol == LlmProtocol::OpenaiCompletions && m["role"] == "system");
    }
    let chat_history = take(&body);
    let parts = c.sections.parts();
    let mut sections = [0; 5];
    for i in (1..parts.len()).rev() {
        if !parts[i].is_empty()
            && let Some(slot) = body.pointer_mut(system)
        {
            *slot = Value::String(join(&parts[..i]));
            sections[i] = take(&body);
        }
    }
    ContextBreakdown {
        context_window: window,
        total_tokens: total,
        system_prompt: remaining,
        studio_guide: sections[1],
        studio_state: sections[2],
        tools_schema,
        skills_sop: sections[3],
        subagents: sections[4],
        chat_history,
        tool_results,
    }
}

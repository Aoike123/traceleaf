use crate::{
    CanonicalMessage, CanonicalTranscript, RuntimeError, RuntimeEvent, ScopedMcpGateConfig, error,
};
use os_governance::LeaseManager;
use os_studio_sdk::{StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult};
use serde_json::json;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
    time::Instant,
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

pub(crate) fn validate_arguments(
    def: &ToolDef,
    args: &serde_json::Value,
) -> Result<(), RuntimeError> {
    let args = args
        .as_object()
        .ok_or_else(|| error("expected tool arguments object"))?;
    let schema = &def.parameters_schema;
    for key in schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| k.as_str())
    {
        if !args.contains_key(key) {
            return Err(error(format!("missing tool argument {key}")));
        }
    }
    for (key, value) in args {
        let Some(rule) = schema["properties"].get(key) else {
            if schema["additionalProperties"] == false {
                return Err(error(format!("unknown tool argument {key}")));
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
            return Err(error(format!("invalid tool argument {key}")));
        }
    }
    Ok(())
}

pub struct LoopGuard {
    pub max_steps: usize,
    steps: usize,
    retries: u8,
    max_retries: u8,
}
impl LoopGuard {
    pub fn new(max_steps: usize, max_retries: u8) -> Self {
        Self {
            max_steps,
            steps: 0,
            retries: 0,
            max_retries,
        }
    }
    fn step(&mut self) -> Result<(), RuntimeError> {
        self.steps += 1;
        if self.steps > self.max_steps {
            Err(error("studio tool step limit reached"))
        } else {
            Ok(())
        }
    }
    fn verify(&mut self, issues: Vec<String>) -> Result<Option<String>, RuntimeError> {
        if self.steps > self.max_steps {
            return Err(error("studio tool step limit reached"));
        }
        if issues.is_empty() {
            return Ok(None);
        }
        let msg = format!(
            "Correct the following edit verification issues:\n{}",
            issues.join("\n")
        );
        if self.retries >= self.max_retries {
            return Err(error(msg));
        }
        self.retries += 1;
        Ok(Some(msg))
    }
}

pub(crate) struct WriteLeases {
    leases: Arc<dyn LeaseManager>,
    holder: String,
    studio: String,
    held: BTreeSet<String>,
    heartbeats: Vec<tokio::task::JoinHandle<()>>,
    pub(crate) lost_lease: CancellationToken,
}
impl WriteLeases {
    pub(crate) fn new(leases: Arc<dyn LeaseManager>, ctx: &StudioSessionCtx) -> Self {
        Self {
            leases,
            holder: ctx.thread_id.clone(),
            studio: ctx.studio_id.clone(),
            held: Default::default(),
            heartbeats: vec![],
            lost_lease: CancellationToken::new(),
        }
    }
    pub(crate) async fn acquire(&mut self, keys: Vec<String>) -> Result<(), RuntimeError> {
        if self.lost_lease.is_cancelled() {
            return Err(error("studio lease expired"));
        }
        let keys: BTreeSet<_> = keys.into_iter().collect();
        if keys.is_empty() {
            return Err(error("write tool supplied no resource lease keys"));
        }
        for key in keys {
            if self.held.contains(&key) {
                self.leases
                    .heartbeat(&key, &self.holder, 30_000)
                    .await
                    .map_err(error)?;
            } else {
                self.leases
                    .acquire(&key, &self.holder, &self.studio, 30_000)
                    .await
                    .map_err(error)?;
                self.held.insert(key.clone());
                let leases = self.leases.clone();
                let holder = self.holder.clone();
                let lost = self.lost_lease.clone();
                self.heartbeats.push(tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                        if leases.heartbeat(&key, &holder, 30_000).await.is_err() {
                            lost.cancel();
                            break;
                        }
                    }
                }));
            }
        }

        Ok(())
    }
    pub(crate) async fn release(&mut self) -> Result<(), RuntimeError> {
        for task in self.heartbeats.drain(..) {
            task.abort();
            let _ = task.await;
        }
        let mut failure = None;
        for key in std::mem::take(&mut self.held) {
            if let Err(e) = self.leases.release(&key, &self.holder).await {
                failure = Some(error(e));
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

/// The bootstrap credential can be exchanged once. HTTP requests subsequently
/// require the separately generated session ID and the original bearer.
pub struct ScopedMcpGate {
    token: Option<String>,
    authenticated: bool,
    pub(crate) ctx: StudioSessionCtx,
    studio: Arc<dyn StudioPlugin>,
    leases: WriteLeases,
    pub(crate) workspace: Option<crate::runtime::WorkspaceBinding>,
    allowlist: Option<HashSet<String>>,
    targets: BTreeSet<String>,
    side_effect_committed: bool,
    uncertain_write: bool,
    pub(crate) redactor: crate::redaction::Redactor,
    pending_text: Option<(usize, os_core::RedactionDfa)>,
    completed_calls: HashMap<String, (ToolCall, ToolResult)>,
    state_hash: Option<String>,
    guard: LoopGuard,
    events: broadcast::Sender<RuntimeEvent>,
    turn: String,
    pub(crate) transcript: CanonicalTranscript,
    request_calls: HashMap<String, String>,
    sealed: bool,
}
impl ScopedMcpGate {
    pub fn new(
        config: ScopedMcpGateConfig,
        ctx: StudioSessionCtx,
        studio: Arc<dyn StudioPlugin>,
        leases: Arc<dyn LeaseManager>,
        allowlist: Option<HashSet<String>>,
        events: broadcast::Sender<RuntimeEvent>,
        turn: String,
        max_steps: usize,
    ) -> Result<Self, RuntimeError> {
        if config.session_token.is_empty()
            || config.thread_id != ctx.thread_id
            || config.studio_id != ctx.studio_id
            || config.workspace_id != ctx.workspace_id
            || studio.manifest().id != ctx.studio_id
        {
            return Err(error("invalid MCP session scope"));
        }
        let mut redactor = crate::redaction::Redactor::default();
        redactor.add(&config.session_token);
        Ok(Self {
            side_effect_committed: false,
            redactor,
            pending_text: None,
            completed_calls: HashMap::new(),
            token: Some(config.session_token),
            authenticated: false,
            leases: WriteLeases::new(leases, &ctx),
            workspace: None,
            ctx,
            studio,
            allowlist,
            targets: BTreeSet::new(),
            uncertain_write: false,
            state_hash: None,
            guard: LoopGuard::new(max_steps, config.max_verify_steer_retries),
            events,
            turn,
            transcript: CanonicalTranscript::default(),
            request_calls: HashMap::new(),
            sealed: false,
        })
    }
    pub fn authenticate(&mut self, token: &str) -> Result<(), RuntimeError> {
        if self.token.as_deref() != Some(token) {
            return Err(error("invalid or consumed MCP token"));
        }
        self.token.take();
        self.authenticated = true;
        Ok(())
    }
    fn check(&self) -> Result<(), RuntimeError> {
        if self.authenticated {
            Ok(())
        } else {
            Err(error("MCP authentication required"))
        }
    }
    pub async fn list_tools(&self) -> Result<Vec<ToolDef>, RuntimeError> {
        self.check()?;
        let mut tools = self.studio.list_tools(&self.ctx).await.map_err(error)?;
        tools.retain(|t| {
            self.allowlist
                .as_ref()
                .is_none_or(|allowed| allowed.contains(&t.name))
        });
        Ok(tools)
    }
    pub fn has_writes(&self) -> bool {
        self.side_effect_committed
    }
    pub(crate) fn mcp_call_id(&mut self, request_id: &serde_json::Value) -> String {
        self.request_calls
            .entry(request_id.to_string())
            .or_insert_with(|| crate::id("tool"))
            .clone()
    }
    pub(crate) fn assistant_delta(&mut self, raw: &str) {
        if self.pending_text.is_none() {
            let index = self.transcript.messages.len();
            self.transcript.messages.push(CanonicalMessage::Assistant {
                text: String::new(),
                calls: vec![],
                native: None,
            });
            self.pending_text = Some((index, os_core::RedactionDfa::new(self.redactor.0.clone())));
        }
        let (index, dfa) = self.pending_text.as_mut().unwrap();
        if let CanonicalMessage::Assistant { text, .. } = &mut self.transcript.messages[*index] {
            text.push_str(&dfa.push_chunk(raw));
        }
    }
    fn finish_text(&mut self) {
        if let Some((index, mut dfa)) = self.pending_text.take()
            && let CanonicalMessage::Assistant { text, .. } = &mut self.transcript.messages[index]
        {
            text.push_str(&dfa.flush());
        }
    }
    pub(crate) fn user(&mut self, text: String) {
        self.finish_text();
        self.transcript.user(self.redactor.text(&text));
    }
    pub(crate) fn seal(&mut self) {
        self.sealed = true;
    }
    pub async fn release(&mut self) -> Result<(), RuntimeError> {
        self.sealed = true;
        self.finish_text();
        self.leases.release().await
    }
    pub async fn call_tool(&mut self, call: ToolCall) -> Result<ToolResult, RuntimeError> {
        if self.sealed || self.leases.lost_lease.is_cancelled() {
            return Err(error("studio session closed or lease lost"));
        }
        let def = self
            .list_tools()
            .await?
            .into_iter()
            .find(|d| d.name == call.name)
            .ok_or_else(|| error("tool outside session allowlist"))?;
        if let Some((previous, result)) = self.completed_calls.get(&call.call_id) {
            if previous.name != call.name || previous.arguments != call.arguments {
                return Err(error("tool call ID reused with different arguments"));
            }
            return Ok(result.clone());
        }
        validate_arguments(&def, &call.arguments)?;
        self.guard.step()?;
        if def.is_write {
            if let Some(binding) = &self.workspace {
                binding.bind(&mut self.ctx, &*self.studio).await?;
            }
            self.leases
                .acquire(self.studio.resolve_lease_keys(&call.name, &call.arguments))
                .await?;
        }
        self.finish_text();
        let safe_call = self.redactor.call(&call);
        let started = Instant::now();
        let _ = self.events.send(RuntimeEvent::ToolCallStarted {
            thread_id: self.ctx.thread_id.clone(),
            turn_id: self.turn.clone(),
            tool: safe_call.name.clone(),
            call_id: safe_call.call_id.clone(),
            args_preview: safe_call.arguments.to_string().chars().take(256).collect(),
        });
        // The plugin can touch disk on its first poll, even if its result is lost.
        self.side_effect_committed |= def.is_write;
        let result = self.studio.call_tool(&self.ctx, call.clone()).await;
        if def.is_write
            && let Some(binding) = &self.workspace
        {
            binding.tool_returned(&call).await;
        }
        let mut r = result.unwrap_or_else(|e| ToolResult {
            ok: false,
            content: vec![json!({"type":"text","text":e.to_string()})],
            wrote_targets: vec![],
        });
        self.side_effect_committed |= !r.wrote_targets.is_empty();
        self.uncertain_write |= def.is_write && !r.ok && r.wrote_targets.is_empty();
        self.targets.extend(r.wrote_targets.iter().cloned());
        r = self.redactor.result(r);
        let _ = self.events.send(RuntimeEvent::ToolCallFinished {
            thread_id: self.ctx.thread_id.clone(),
            turn_id: self.turn.clone(),
            tool: safe_call.name.clone(),
            call_id: safe_call.call_id.clone(),
            ok: r.ok,
            duration_ms: started.elapsed().as_millis() as u64,
            wrote_targets: r.wrote_targets.clone(),
        });
        let state = self.studio.render_context(&self.ctx).await;
        if let Ok(state) = &state {
            if self.state_hash.as_ref() != Some(&state.state_hash) {
                r.content.push(json!({"type":"text","text":format!("<studio_state_delta>{}</studio_state_delta>",self.redactor.text(&state.state))}));
                self.state_hash = Some(state.state_hash.clone());
            }
        }
        self.transcript.messages.push(CanonicalMessage::Assistant {
            text: String::new(),
            calls: vec![safe_call.clone()],
            native: None,
        });
        self.completed_calls
            .insert(call.call_id.clone(), (call, r.clone()));
        self.transcript.messages.push(CanonicalMessage::Tool {
            call: safe_call,
            result: r.clone(),
        });
        state
            .map(|_| r)
            .map_err(|e| error(self.redactor.text(&e.to_string())))
    }
    pub async fn verify_completed(&mut self) -> Result<Option<String>, RuntimeError> {
        if self.leases.lost_lease.is_cancelled() {
            return Err(error("studio lease expired"));
        }
        let targets = self.targets.iter().cloned().collect::<Vec<_>>();
        let issues = self
            .studio
            .verify_edits(&self.ctx, &targets)
            .await
            .unwrap_or_else(|e| vec![e.to_string()]);
        if self.uncertain_write {
            return Err(error("write tool failed with unknown side effects"));
        }
        self.guard
            .verify(issues.into_iter().map(|s| self.redactor.text(&s)).collect())
    }
}
impl Drop for WriteLeases {
    fn drop(&mut self) {
        for task in &self.heartbeats {
            task.abort();
        }
    }
}

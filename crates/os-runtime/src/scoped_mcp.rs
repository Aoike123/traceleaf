use crate::{
    CanonicalMessage, CanonicalTranscript, RuntimeError, RuntimeEvent, ScopedMcpGateConfig, error,
};
use futures_util::FutureExt;
use os_governance::LeaseManager;
use os_studio_sdk::{StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult};
use serde_json::json;
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

pub(crate) fn validate_arguments(
    def: &ToolDef,
    args: &serde_json::Value,
) -> Result<(), RuntimeError> {
    os_studio_sdk::validate_tool_arguments(def, args).map_err(error)
}

fn validate_tool_schemas(tools: &[ToolDef]) -> Result<(), RuntimeError> {
    for def in tools {
        os_studio_sdk::validate_tool_schema(&def.parameters_schema).map_err(error)?;
    }
    Ok(())
}

pub struct LoopGuard {
    max_steps: usize,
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
            held: BTreeSet::new(),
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
        while let Some(key) = self.held.last().cloned() {
            let res = self.leases.release(&key, &self.holder).await;
            // Pop only after awaiting release so mid-batch cancellation keeps remaining keys for `Drop`.
            self.held.remove(&key);
            if let Err(e) = res {
                failure = Some(error(e));
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

#[derive(Clone)]
pub(crate) struct WriteLeaseRetainer {
    inner: Arc<tokio::sync::Mutex<WriteLeases>>,
    session_alive: Arc<AtomicBool>,
}

impl WriteLeaseRetainer {
    pub(crate) async fn acquire(&self, keys: Vec<String>) -> Result<(), RuntimeError> {
        self.inner.lock().await.acquire(keys).await
    }

    pub(crate) async fn release_if_orphaned(&self) {
        if !self.session_alive.load(Ordering::Acquire) {
            let _ = self.inner.lock().await.release().await;
        }
    }
}

pub(crate) struct WriteLeaseSession {
    inner: Arc<tokio::sync::Mutex<WriteLeases>>,
    session_alive: Arc<AtomicBool>,
    pub(crate) lost_lease: CancellationToken,
}

impl WriteLeaseSession {
    pub(crate) fn new(leases: Arc<dyn LeaseManager>, ctx: &StudioSessionCtx) -> Self {
        let wl = WriteLeases::new(leases, ctx);
        let lost_lease = wl.lost_lease.clone();
        Self {
            inner: Arc::new(tokio::sync::Mutex::new(wl)),
            session_alive: Arc::new(AtomicBool::new(true)),
            lost_lease,
        }
    }

    pub(crate) fn retainer(&self) -> WriteLeaseRetainer {
        WriteLeaseRetainer {
            inner: self.inner.clone(),
            session_alive: self.session_alive.clone(),
        }
    }

    pub(crate) async fn acquire(&self, keys: Vec<String>) -> Result<(), RuntimeError> {
        self.inner.lock().await.acquire(keys).await
    }

    pub(crate) async fn release(&self) -> Result<(), RuntimeError> {
        self.inner.lock().await.release().await
    }
}

impl Drop for WriteLeaseSession {
    fn drop(&mut self) {
        self.session_alive.store(false, Ordering::Release);
    }
}

const MAX_REQUEST_CALL_ENTRIES: usize = 1024;
const MIN_COMPLETED_CALL_ENTRIES: usize = 256;

/// The bootstrap credential can be exchanged once. HTTP requests subsequently
/// require the separately generated session ID and the original bearer.
pub struct ScopedMcpGate {
    token: Option<String>,
    authenticated: bool,
    pub(crate) ctx: StudioSessionCtx,
    studio: Arc<dyn StudioPlugin>,
    leases: WriteLeaseSession,
    pub(crate) workspace: Option<crate::runtime::WorkspaceBinding>,
    allowlist: Option<HashSet<String>>,
    targets: BTreeSet<String>,
    side_effect_committed: bool,
    write_flag: Option<Arc<AtomicBool>>,
    uncertain_write: bool,
    pub(crate) redactor: crate::redaction::Redactor,
    pending_text: Option<(usize, os_core::RedactionDfa)>,
    completed_calls: HashMap<String, (ToolCall, ToolResult)>,
    completed_call_order: VecDeque<String>,
    state_hash: Option<String>,
    guard: LoopGuard,
    events: broadcast::Sender<RuntimeEvent>,
    turn: String,
    pub(crate) transcript: CanonicalTranscript,
    request_calls: HashMap<String, String>,
    request_call_order: VecDeque<String>,
    sealed: bool,
}
impl ScopedMcpGate {
    /// Creates a new turn-scoped MCP gate validated against the studio session context.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if the session token is empty or scope IDs do not match.
    #[expect(
        clippy::too_many_arguments,
        reason = "wires turn-scoped MCP gate dependencies"
    )]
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
            write_flag: None,
            redactor,
            pending_text: None,
            completed_calls: HashMap::new(),
            completed_call_order: VecDeque::new(),
            token: Some(config.session_token),
            authenticated: false,
            leases: WriteLeaseSession::new(leases, &ctx),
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
            request_call_order: VecDeque::new(),
            sealed: false,
        })
    }
    /// Exchanges the one-time bootstrap bearer token to authenticate the session.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if the token is missing, already consumed, or invalid.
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
    /// Lists studio tools visible under this session's role allowlist.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if the session is unauthenticated or studio tool listing fails.
    pub async fn list_tools(&self) -> Result<Vec<ToolDef>, RuntimeError> {
        self.check()?;
        let Some(allowed) = &self.allowlist else {
            return Ok(Vec::new());
        };
        let mut tools = self.studio.list_tools(&self.ctx).await.map_err(error)?;
        validate_tool_schemas(&tools)?;
        tools.retain(|t| allowed.contains(&t.name));
        Ok(tools)
    }
    #[must_use]
    pub fn has_writes(&self) -> bool {
        self.side_effect_committed
            || self
                .write_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
    }
    #[must_use]
    pub fn with_write_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        if self.side_effect_committed {
            flag.store(true, Ordering::Release);
        }
        self.write_flag = Some(flag);
        self
    }
    fn mark_write_committed(&mut self) {
        self.side_effect_committed = true;
        if let Some(flag) = &self.write_flag {
            flag.store(true, Ordering::Release);
        }
    }
    pub(crate) fn mcp_call_id(&mut self, request_id: &serde_json::Value) -> String {
        let key = request_id.to_string();
        if let Some(existing) = self.request_calls.get(&key) {
            return existing.clone();
        }
        if self.request_calls.len() >= MAX_REQUEST_CALL_ENTRIES
            && let Some(oldest) = self.request_call_order.pop_front()
        {
            self.request_calls.remove(&oldest);
        }
        let call_id = crate::id("tool");
        self.request_call_order.push_back(key.clone());
        self.request_calls.insert(key, call_id.clone());
        call_id
    }
    pub(crate) fn assistant_delta(&mut self, raw: &str) {
        let transcript = &mut self.transcript;
        let redactor = &self.redactor;
        let (index, dfa) = self.pending_text.get_or_insert_with(|| {
            let index = transcript.messages.len();
            transcript.messages.push(CanonicalMessage::Assistant {
                text: String::new(),
                calls: vec![],
                native: None,
            });
            (index, os_core::RedactionDfa::new(redactor.0.clone()))
        });
        if let Some(CanonicalMessage::Assistant { text, .. }) = transcript.messages.get_mut(*index)
        {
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
    pub(crate) fn user(&mut self, text: &str) {
        self.finish_text();
        self.transcript.user(self.redactor.text(text));
    }
    pub(crate) fn seal(&mut self) {
        self.sealed = true;
    }
    /// Seals the gate and releases all held studio resource leases.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if releasing any lease fails.
    pub async fn release(&mut self) -> Result<(), RuntimeError> {
        self.sealed = true;
        self.finish_text();
        self.leases.release().await
    }
    /// Executes a studio tool call within the authenticated session scope.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] on unauthenticated/disallowed tools, validation errors, or lease failure.
    pub async fn call_tool(&mut self, call: ToolCall) -> Result<ToolResult, RuntimeError> {
        self.call_tool_cancellable(call, &CancellationToken::new())
            .await
    }

    pub(crate) async fn call_tool_cancellable(
        &mut self,
        call: ToolCall,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, RuntimeError> {
        if self.sealed || self.leases.lost_lease.is_cancelled() {
            return Err(error("studio session closed or lease lost"));
        }
        let Some(allowed) = &self.allowlist else {
            return Err(error("tool outside session allowlist"));
        };
        if !allowed.contains(&call.name) {
            return Err(error("tool outside session allowlist"));
        }
        let def = crate::native_loop::interruptible(cancel, self.list_tools())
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
        if def.is_write && self.uncertain_write {
            return Err(error("write tools blocked after uncertain write failure"));
        }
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
        // Delegation spawns a durable child turn that must not be re-dispatched after failure.
        if def.is_write || matches!(call.name.as_str(), "os_delegate" | "os_delegate_start") {
            self.mark_write_committed();
        }
        let result = if def.is_write {
            let studio_task = self.studio.clone();
            let ctx_task = self.ctx.clone();
            let call_task = call.clone();
            let cancel_task = cancel.clone();
            let retainer = self.leases.retainer();
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                let res = std::panic::AssertUnwindSafe(crate::native_loop::call_tool_cancellable(
                    &*studio_task,
                    &ctx_task,
                    &call_task,
                    &cancel_task,
                ))
                .catch_unwind()
                .await;
                retainer.release_if_orphaned().await;
                let _ = done_tx.send(res);
            });
            match done_rx.await {
                Ok(Ok(res)) => res,
                Ok(Err(payload)) => Err(crate::runtime::format_panic_error(
                    "studio write tool panicked",
                    payload,
                )),
                Err(_) => Err(error("write tool task aborted")),
            }
        } else {
            crate::native_loop::call_tool_cancellable(&*self.studio, &self.ctx, &call, cancel).await
        };
        if let Some(binding) = &self.workspace
            && result.as_ref().is_ok_and(|r| r.workspace_released)
        {
            binding.tool_returned().await;
        }
        let mut r = result.unwrap_or_else(|e| ToolResult {
            ok: false,
            content: vec![json!({"type":"text","text":e.to_string()})],
            wrote_targets: vec![],
            workspace_released: false,
        });
        if !r.wrote_targets.is_empty() {
            self.mark_write_committed();
        }
        self.uncertain_write |= def.is_write && !r.ok && r.wrote_targets.is_empty();
        self.targets.extend(r.wrote_targets.iter().cloned());
        r = self.redactor.result(r);
        let _ = self.events.send(RuntimeEvent::ToolCallFinished {
            thread_id: self.ctx.thread_id.clone(),
            turn_id: self.turn.clone(),
            tool: safe_call.name.clone(),
            call_id: safe_call.call_id.clone(),
            ok: r.ok,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            wrote_targets: r.wrote_targets.clone(),
        });
        let state =
            crate::native_loop::interruptible(cancel, self.studio.render_context(&self.ctx)).await;
        if let Ok(state) = &state
            && self.state_hash.as_ref() != Some(&state.state_hash)
        {
            r.content.push(json!({"type":"text","text":format!("<studio_state_delta>{}</studio_state_delta>",self.redactor.text(&state.state))}));
            self.state_hash = Some(state.state_hash.clone());
        }
        self.transcript.messages.push(CanonicalMessage::Assistant {
            text: String::new(),
            calls: vec![safe_call.clone()],
            native: None,
        });
        let cap = self
            .guard
            .max_steps
            .saturating_mul(4)
            .max(MIN_COMPLETED_CALL_ENTRIES);
        if !self.completed_calls.contains_key(&call.call_id)
            && self.completed_calls.len() >= cap
            && let Some(oldest) = self.completed_call_order.pop_front()
        {
            self.completed_calls.remove(&oldest);
        }
        if !self.completed_calls.contains_key(&call.call_id) {
            self.completed_call_order.push_back(call.call_id.clone());
        }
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

    pub(crate) async fn list_tools_from_mutex(
        gate: &tokio::sync::Mutex<Self>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolDef>, RuntimeError> {
        let (studio, ctx, allowed) = {
            let g = gate.lock().await;
            g.check()?;
            let Some(allowed) = g.allowlist.clone() else {
                return Ok(Vec::new());
            };
            (g.studio.clone(), g.ctx.clone(), allowed)
        };
        let mut tools = crate::native_loop::interruptible(cancel, studio.list_tools(&ctx)).await?;
        validate_tool_schemas(&tools)?;
        tools.retain(|t| allowed.contains(&t.name));
        Ok(tools)
    }

    pub(crate) async fn call_tool_from_mutex(
        gate: &tokio::sync::Mutex<Self>,
        call: ToolCall,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, RuntimeError> {
        let (studio, ctx, allowed) = {
            let g = gate.lock().await;
            if g.sealed || g.leases.lost_lease.is_cancelled() {
                return Err(error("studio session closed or lease lost"));
            }
            let Some(allowed) = g.allowlist.clone() else {
                return Err(error("tool outside session allowlist"));
            };
            if !allowed.contains(&call.name) {
                return Err(error("tool outside session allowlist"));
            }
            if let Some((previous, result)) = g.completed_calls.get(&call.call_id) {
                if previous.name != call.name || previous.arguments != call.arguments {
                    return Err(error("tool call ID reused with different arguments"));
                }
                return Ok(result.clone());
            }
            (g.studio.clone(), g.ctx.clone(), allowed)
        };

        let tools = crate::native_loop::interruptible(cancel, studio.list_tools(&ctx)).await?;
        validate_tool_schemas(&tools)?;
        let def = tools
            .into_iter()
            .find(|d| d.name == call.name && allowed.contains(&d.name))
            .ok_or_else(|| error("tool outside session allowlist"))?;
        validate_arguments(&def, &call.arguments)?;

        let (mut ctx_for_bind, workspace, retainer) = {
            let mut g = gate.lock().await;
            if g.sealed || g.leases.lost_lease.is_cancelled() {
                return Err(error("studio session closed or lease lost"));
            }
            if let Some((previous, result)) = g.completed_calls.get(&call.call_id) {
                if previous.name != call.name || previous.arguments != call.arguments {
                    return Err(error("tool call ID reused with different arguments"));
                }
                return Ok(result.clone());
            }
            if def.is_write && g.uncertain_write {
                return Err(error("write tools blocked after uncertain write failure"));
            }
            g.guard.step()?;
            (g.ctx.clone(), g.workspace.clone(), g.leases.retainer())
        };

        if def.is_write {
            if let Some(binding) = &workspace {
                binding.bind(&mut ctx_for_bind, &*studio).await?;
            }
            retainer
                .acquire(studio.resolve_lease_keys(&call.name, &call.arguments))
                .await?;
        }

        let (safe_call, ctx_exec) = {
            let mut g = gate.lock().await;
            if g.sealed || g.leases.lost_lease.is_cancelled() {
                return Err(error("studio session closed or lease lost"));
            }
            if workspace.is_some() {
                g.ctx.root_path = ctx_for_bind.root_path.clone();
            }
            g.finish_text();
            let safe_call = g.redactor.call(&call);
            let _ = g.events.send(RuntimeEvent::ToolCallStarted {
                thread_id: g.ctx.thread_id.clone(),
                turn_id: g.turn.clone(),
                tool: safe_call.name.clone(),
                call_id: safe_call.call_id.clone(),
                args_preview: safe_call.arguments.to_string().chars().take(256).collect(),
            });
            // The plugin can touch disk on its first poll, even if its result is lost.
            // Delegation spawns a durable child turn that must not be re-dispatched after failure.
            if def.is_write || matches!(call.name.as_str(), "os_delegate" | "os_delegate_start") {
                g.mark_write_committed();
            }
            (safe_call, g.ctx.clone())
        };

        let started = Instant::now();
        let result = if def.is_write {
            let studio_task = studio.clone();
            let ctx_task = ctx_exec.clone();
            let call_task = call.clone();
            let cancel_task = cancel.clone();
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                let res = std::panic::AssertUnwindSafe(crate::native_loop::call_tool_cancellable(
                    &*studio_task,
                    &ctx_task,
                    &call_task,
                    &cancel_task,
                ))
                .catch_unwind()
                .await;
                retainer.release_if_orphaned().await;
                let _ = done_tx.send(res);
            });
            match done_rx.await {
                Ok(Ok(res)) => res,
                Ok(Err(payload)) => Err(crate::runtime::format_panic_error(
                    "studio write tool panicked",
                    payload,
                )),
                Err(_) => Err(error("write tool task aborted")),
            }
        } else {
            crate::native_loop::call_tool_cancellable(&*studio, &ctx_exec, &call, cancel).await
        };
        if let Some(binding) = &workspace
            && result.as_ref().is_ok_and(|r| r.workspace_released)
        {
            binding.tool_returned().await;
        }
        let state =
            crate::native_loop::interruptible(cancel, studio.render_context(&ctx_exec)).await;

        let mut g = gate.lock().await;
        let mut r = result.unwrap_or_else(|e| ToolResult {
            ok: false,
            content: vec![json!({"type":"text","text":e.to_string()})],
            wrote_targets: vec![],
            workspace_released: false,
        });
        if !r.wrote_targets.is_empty() {
            g.mark_write_committed();
        }
        g.uncertain_write |= def.is_write && !r.ok && r.wrote_targets.is_empty();
        g.targets.extend(r.wrote_targets.iter().cloned());
        r = g.redactor.result(r);
        let _ = g.events.send(RuntimeEvent::ToolCallFinished {
            thread_id: g.ctx.thread_id.clone(),
            turn_id: g.turn.clone(),
            tool: safe_call.name.clone(),
            call_id: safe_call.call_id.clone(),
            ok: r.ok,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            wrote_targets: r.wrote_targets.clone(),
        });
        if let Ok(state) = &state
            && g.state_hash.as_ref() != Some(&state.state_hash)
        {
            r.content.push(json!({"type":"text","text":format!("<studio_state_delta>{}</studio_state_delta>",g.redactor.text(&state.state))}));
            g.state_hash = Some(state.state_hash.clone());
        }
        g.transcript.messages.push(CanonicalMessage::Assistant {
            text: String::new(),
            calls: vec![safe_call.clone()],
            native: None,
        });
        let cap = g
            .guard
            .max_steps
            .saturating_mul(4)
            .max(MIN_COMPLETED_CALL_ENTRIES);
        if !g.completed_calls.contains_key(&call.call_id)
            && g.completed_calls.len() >= cap
            && let Some(oldest) = g.completed_call_order.pop_front()
        {
            g.completed_calls.remove(&oldest);
        }
        if !g.completed_calls.contains_key(&call.call_id) {
            g.completed_call_order.push_back(call.call_id.clone());
        }
        g.completed_calls
            .insert(call.call_id.clone(), (call, r.clone()));
        g.transcript.messages.push(CanonicalMessage::Tool {
            call: safe_call,
            result: r.clone(),
        });
        state
            .map(|_| r)
            .map_err(|e| error(g.redactor.text(&e.to_string())))
    }
    /// Runs `StudioPlugin::verify_edits` across written targets and returns a repair prompt if needed.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if a lease expired, a write had unknown side effects, or retry limit was reached.
    pub async fn verify_completed(&mut self) -> Result<Option<String>, RuntimeError> {
        if self.leases.lost_lease.is_cancelled() {
            return Err(error("studio lease expired"));
        }
        if self.uncertain_write {
            return Err(error("write tool failed with unknown side effects"));
        }
        let targets = self.targets.iter().cloned().collect::<Vec<_>>();
        let issues = self
            .studio
            .verify_edits(&self.ctx, &targets)
            .await
            .unwrap_or_else(|e| vec![e.to_string()]);
        self.guard
            .verify(issues.into_iter().map(|s| self.redactor.text(&s)).collect())
    }
}
impl Drop for WriteLeases {
    fn drop(&mut self) {
        for task in &self.heartbeats {
            task.abort();
        }
        let remaining = std::mem::take(&mut self.held);
        if !remaining.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let leases = self.leases.clone();
            let holder = self.holder.clone();
            handle.spawn(async move {
                for key in remaining {
                    let _ = leases.release(&key, &holder).await;
                }
            });
        }
    }
}

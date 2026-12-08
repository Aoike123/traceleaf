use crate::{
    CanonicalMessage, CanonicalTranscript, RuntimeError, RuntimeEvent, ScopedMcpGateConfig, error,
};
use futures_util::FutureExt;
use os_governance::LeaseManager;
use os_studio_sdk::{
    CompiledToolSchema, StudioError, StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use tokio::sync::{Notify, broadcast, watch};
use tokio_util::sync::CancellationToken;

pub(crate) fn compile_tool_schema(def: &ToolDef) -> Result<CompiledToolSchema, RuntimeError> {
    def.compile_schema().map_err(map_schema_error)
}

pub(crate) fn validate_compiled_arguments(
    schema: &CompiledToolSchema,
    args: &Value,
) -> Result<(), RuntimeError> {
    schema.validate_arguments(args).map_err(map_schema_error)
}

fn map_schema_error(err: StudioError) -> RuntimeError {
    match err {
        StudioError::Validation(msg) => RuntimeError::InvalidArgument(msg),
        other => RuntimeError::Studio(other),
    }
}

pub(crate) fn validate_and_compile_tool_schemas(
    tools: &[ToolDef],
) -> Result<HashMap<String, CompiledToolSchema>, RuntimeError> {
    let mut compiled = HashMap::with_capacity(tools.len());
    for def in tools {
        compiled.insert(def.name.clone(), compile_tool_schema(def)?);
    }
    Ok(compiled)
}

fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        Value::Object(map) => {
            let sorted: BTreeMap<&str, Value> = map
                .iter()
                .map(|(k, v)| (k.as_str(), canonicalize_json(v)))
                .collect();
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k.to_owned(), v);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn call_param_digest(name: &str, args: &Value) -> String {
    let canonical = canonicalize_json(args);
    format!("{name}:{canonical}")
}

pub(crate) fn combined_writer_cancel(
    cancel: &CancellationToken,
    lost_lease: &CancellationToken,
) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let writer_cancel = cancel.child_token();
    let watched = writer_cancel.clone();
    let lost = lost_lease.clone();
    let bridge = tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = watched.cancelled() => {}
            _ = lost.cancelled() => {
                watched.cancel();
            }
        }
    });
    (writer_cancel, bridge)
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

struct BatchAcquireGuard {
    leases: Arc<dyn LeaseManager>,
    holder: String,
    acquired: Vec<String>,
}

impl BatchAcquireGuard {
    fn disarm(mut self) -> Vec<String> {
        std::mem::take(&mut self.acquired)
    }

    async fn rollback_async(mut self) {
        let keys = std::mem::take(&mut self.acquired);
        for key in keys.into_iter().rev() {
            let _ = self.leases.release(&key, &self.holder).await;
        }
    }
}

impl Drop for BatchAcquireGuard {
    fn drop(&mut self) {
        let keys = std::mem::take(&mut self.acquired);
        if !keys.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let leases = self.leases.clone();
            let holder = self.holder.clone();
            handle.spawn(async move {
                for key in keys.into_iter().rev() {
                    let _ = leases.release(&key, &holder).await;
                }
            });
        }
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
            return Err(RuntimeError::Conflict("studio lease expired".into()));
        }
        let keys: BTreeSet<_> = keys.into_iter().collect();
        if keys.is_empty() {
            return Err(RuntimeError::InvalidArgument(
                "write tool supplied no resource lease keys".into(),
            ));
        }

        let mut already_held = Vec::new();
        let mut to_acquire = Vec::new();
        for key in keys {
            if self.held.contains(&key) {
                already_held.push(key);
            } else {
                to_acquire.push(key);
            }
        }

        for key in already_held {
            if let Err(err) = self.leases.heartbeat(&key, &self.holder, 30_000).await {
                self.lost_lease.cancel();
                return Err(RuntimeError::from(err));
            }
        }

        let mut guard = BatchAcquireGuard {
            leases: self.leases.clone(),
            holder: self.holder.clone(),
            acquired: Vec::with_capacity(to_acquire.len()),
        };
        for key in to_acquire {
            match self
                .leases
                .acquire(&key, &self.holder, &self.studio, 30_000)
                .await
            {
                Ok(_) => guard.acquired.push(key),
                Err(err) => {
                    guard.rollback_async().await;
                    return Err(RuntimeError::from(err));
                }
            }
        }

        let committed = guard.disarm();
        for key in committed {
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
                failure = Some(RuntimeError::from(e));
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

#[derive(Clone)]
struct InFlightCall {
    param_digest: String,
    tx: watch::Sender<Option<Result<ToolResult, String>>>,
}

struct InFlightCleanupGuard {
    gate_key: (String, String),
    tx: Option<watch::Sender<Option<Result<ToolResult, String>>>>,
    gate_in_flight: Arc<std::sync::Mutex<HashMap<(String, String), InFlightCall>>>,
}

impl InFlightCleanupGuard {
    fn publish(mut self, outcome: Result<ToolResult, String>) {
        if let Ok(mut map) = self.gate_in_flight.lock() {
            map.remove(&self.gate_key);
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(outcome));
        }
    }
}

impl Drop for InFlightCleanupGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            if let Ok(mut map) = self.gate_in_flight.lock() {
                map.remove(&self.gate_key);
            }
            let _ = tx.send(Some(Err("in-flight MCP tool call aborted".into())));
        }
    }
}

struct ActiveWriteResourcesGuard {
    keys: Vec<String>,
    notify: Arc<Notify>,
    active: Arc<std::sync::Mutex<HashMap<String, Arc<Notify>>>>,
}

impl ActiveWriteResourcesGuard {
    fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.keys.is_empty() {
            return;
        }
        if let Ok(mut map) = self.active.lock() {
            for key in self.keys.drain(..) {
                if map
                    .get(&key)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &self.notify))
                {
                    map.remove(&key);
                }
            }
        } else {
            self.keys.clear();
        }
        self.notify.notify_waiters();
    }
}

impl Drop for ActiveWriteResourcesGuard {
    fn drop(&mut self) {
        self.release_inner();
    }
}

/// The bootstrap credential can be exchanged once. HTTP requests subsequently
/// require the separately generated session ID and the original bearer.
pub struct ScopedMcpGate {
    session_scope_id: String,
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
    completed_calls: HashMap<String, (String, ToolResult)>,
    completed_call_order: VecDeque<String>,
    in_flight_calls: Arc<std::sync::Mutex<HashMap<(String, String), InFlightCall>>>,
    active_write_resources: Arc<std::sync::Mutex<HashMap<String, Arc<Notify>>>>,
    state_hash: Option<String>,
    guard: LoopGuard,
    events: broadcast::Sender<RuntimeEvent>,
    turn: String,
    pub(crate) transcript: CanonicalTranscript,
    request_calls: HashMap<String, String>,
    request_call_order: VecDeque<String>,
    sealed: bool,
    verify_generation: u64,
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
            session_scope_id: config.session_token.clone(),
            side_effect_committed: false,
            write_flag: None,
            redactor,
            pending_text: None,
            completed_calls: HashMap::new(),
            completed_call_order: VecDeque::new(),
            in_flight_calls: Arc::new(std::sync::Mutex::new(HashMap::new())),
            active_write_resources: Arc::new(std::sync::Mutex::new(HashMap::new())),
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
            verify_generation: 0,
        })
    }
    /// Exchanges the one-time bootstrap bearer token to authenticate the session.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if the token is missing, already consumed, or invalid.
    pub fn authenticate(&mut self, token: &str) -> Result<(), RuntimeError> {
        if self.token.as_deref() != Some(token) {
            return Err(RuntimeError::Unauthorized(
                "invalid or consumed MCP token".into(),
            ));
        }
        self.token.take();
        self.authenticated = true;
        Ok(())
    }
    fn check(&self) -> Result<(), RuntimeError> {
        if self.authenticated {
            Ok(())
        } else {
            Err(RuntimeError::Unauthorized(
                "MCP authentication required".into(),
            ))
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
        let mut tools = self
            .studio
            .list_tools(&self.ctx)
            .await
            .map_err(RuntimeError::from)?;
        let _ = validate_and_compile_tool_schemas(&tools)?;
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
        self.verify_generation = self.verify_generation.wrapping_add(1);
        if let Some(flag) = &self.write_flag {
            flag.store(true, Ordering::Release);
        }
    }
    pub(crate) fn mcp_call_id(&mut self, request_id: &Value) -> String {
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
        self.verify_generation = self.verify_generation.wrapping_add(1);
        self.transcript.user(self.redactor.text(text));
    }
    pub(crate) fn seal(&mut self) {
        self.sealed = true;
        self.verify_generation = self.verify_generation.wrapping_add(1);
    }
    #[must_use]
    pub(crate) fn is_sealed(&self) -> bool {
        self.sealed
    }
    #[must_use]
    pub(crate) fn is_lease_lost(&self) -> bool {
        self.leases.lost_lease.is_cancelled()
    }
    /// Seals the gate and releases all held studio resource leases.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if releasing any lease fails.
    pub async fn release(&mut self) -> Result<(), RuntimeError> {
        self.seal();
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
            return Err(RuntimeError::Conflict(
                "studio session closed or lease lost".into(),
            ));
        }
        let Some(allowed) = &self.allowlist else {
            return Err(RuntimeError::Unauthorized(
                "tool outside session allowlist".into(),
            ));
        };
        if !allowed.contains(&call.name) {
            return Err(RuntimeError::Unauthorized(
                "tool outside session allowlist".into(),
            ));
        }
        let tools = crate::native_loop::interruptible(cancel, self.list_tools()).await?;
        let compiled_schemas = validate_and_compile_tool_schemas(&tools)?;
        let def = tools
            .into_iter()
            .find(|d| d.name == call.name)
            .ok_or_else(|| RuntimeError::Unauthorized("tool outside session allowlist".into()))?;
        let digest = call_param_digest(&call.name, &call.arguments);
        if let Some((prev_digest, result)) = self.completed_calls.get(&call.call_id) {
            if prev_digest != &digest {
                return Err(RuntimeError::InvalidArgument(
                    "tool call ID reused with different arguments".into(),
                ));
            }
            return Ok(result.clone());
        }
        let compiled = compiled_schemas
            .get(&def.name)
            .ok_or_else(|| error("compiled schema missing for tool"))?;
        validate_compiled_arguments(compiled, &call.arguments)?;
        if def.is_write && self.uncertain_write {
            return Err(RuntimeError::Conflict(
                "write tools blocked after uncertain write failure".into(),
            ));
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
        self.verify_generation = self.verify_generation.wrapping_add(1);
        let safe_call = self.redactor.call(&call);
        let started = Instant::now();
        let _ = self.events.send(RuntimeEvent::ToolCallStarted {
            thread_id: self.ctx.thread_id.clone(),
            turn_id: self.turn.clone(),
            tool: safe_call.name.clone(),
            call_id: safe_call.call_id.clone(),
            args_preview: safe_call.arguments.to_string().chars().take(256).collect(),
        });
        if def.is_write || matches!(call.name.as_str(), "os_delegate" | "os_delegate_start") {
            self.mark_write_committed();
        }
        let (writer_cancel, lost_bridge) = combined_writer_cancel(cancel, &self.leases.lost_lease);
        let result = if def.is_write {
            let studio_task = self.studio.clone();
            let ctx_task = self.ctx.clone();
            let call_task = call.clone();
            let cancel_task = writer_cancel.clone();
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
            crate::native_loop::call_tool_cancellable(
                &*self.studio,
                &self.ctx,
                &call,
                &writer_cancel,
            )
            .await
        };
        lost_bridge.abort();
        if let Some(binding) = &self.workspace
            && result.as_ref().is_ok_and(|r| r.workspace_released)
        {
            binding.tool_returned().await;
        }
        if def.is_write && self.leases.lost_lease.is_cancelled() {
            return Err(RuntimeError::Conflict(
                "studio lease lost during write execution".into(),
            ));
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
        self.record_completed_call(call.call_id, digest, r.clone());
        self.verify_generation = self.verify_generation.wrapping_add(1);
        self.transcript.messages.push(CanonicalMessage::Tool {
            call: safe_call,
            result: r.clone(),
        });
        state
            .map(|_| r)
            .map_err(|e| error(self.redactor.text(&e.to_string())))
    }

    fn record_completed_call(&mut self, call_id: String, digest: String, result: ToolResult) {
        let cap = self
            .guard
            .max_steps
            .saturating_mul(4)
            .max(MIN_COMPLETED_CALL_ENTRIES);
        if !self.completed_calls.contains_key(&call_id)
            && self.completed_calls.len() >= cap
            && let Some(oldest) = self.completed_call_order.pop_front()
        {
            self.completed_calls.remove(&oldest);
        }
        if !self.completed_calls.contains_key(&call_id) {
            self.completed_call_order.push_back(call_id.clone());
        }
        self.completed_calls.insert(call_id, (digest, result));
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
        let _ = validate_and_compile_tool_schemas(&tools)?;
        tools.retain(|t| allowed.contains(&t.name));
        Ok(tools)
    }

    pub(crate) async fn call_tool_from_mutex(
        gate: &tokio::sync::Mutex<Self>,
        call: ToolCall,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, RuntimeError> {
        let digest = call_param_digest(&call.name, &call.arguments);

        struct PrimaryAdmission {
            studio: Arc<dyn StudioPlugin>,
            ctx: StudioSessionCtx,
            allowed: HashSet<String>,
            lost_lease: CancellationToken,
            guard: InFlightCleanupGuard,
        }

        enum Admission {
            Completed(ToolResult),
            Coalesce(
                watch::Receiver<Option<Result<ToolResult, String>>>,
                CancellationToken,
            ),
            Primary(Box<PrimaryAdmission>),
        }

        let admission = {
            let g = gate.lock().await;
            g.check()?;
            if g.sealed || g.leases.lost_lease.is_cancelled() {
                return Err(RuntimeError::Conflict(
                    "studio session closed or lease lost".into(),
                ));
            }
            let Some(allowed) = g.allowlist.clone() else {
                return Err(RuntimeError::Unauthorized(
                    "tool outside session allowlist".into(),
                ));
            };
            if !allowed.contains(&call.name) {
                return Err(RuntimeError::Unauthorized(
                    "tool outside session allowlist".into(),
                ));
            }
            if let Some((prev_digest, result)) = g.completed_calls.get(&call.call_id) {
                if prev_digest != &digest {
                    return Err(RuntimeError::InvalidArgument(
                        "tool call ID reused with different arguments".into(),
                    ));
                }
                Admission::Completed(result.clone())
            } else {
                let key = (g.session_scope_id.clone(), call.call_id.clone());
                let mut in_flight = g.in_flight_calls.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(existing) = in_flight.get(&key) {
                    if existing.param_digest != digest {
                        return Err(RuntimeError::InvalidArgument(
                            "tool call ID reused with different arguments".into(),
                        ));
                    }
                    Admission::Coalesce(existing.tx.subscribe(), g.leases.lost_lease.clone())
                } else {
                    let (tx, _rx) = watch::channel(None);
                    in_flight.insert(
                        key.clone(),
                        InFlightCall {
                            param_digest: digest.clone(),
                            tx: tx.clone(),
                        },
                    );
                    Admission::Primary(Box::new(PrimaryAdmission {
                        studio: g.studio.clone(),
                        ctx: g.ctx.clone(),
                        allowed,
                        lost_lease: g.leases.lost_lease.clone(),
                        guard: InFlightCleanupGuard {
                            gate_key: key,
                            tx: Some(tx),
                            gate_in_flight: g.in_flight_calls.clone(),
                        },
                    }))
                }
            }
        };

        let (studio, ctx, allowed, lost_lease, in_flight_guard) = match admission {
            Admission::Completed(res) => return Ok(res),
            Admission::Coalesce(mut rx, lost_lease) => {
                let waited = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(error("turn cancelled")),
                    _ = lost_lease.cancelled() => {
                        return Err(RuntimeError::Conflict("studio lease expired".into()));
                    }
                    res = rx.wait_for(|opt| opt.is_some()) => res,
                };
                return match waited {
                    Ok(guard) => match guard.as_ref().expect("wait_for ensured Some") {
                        Ok(res) => Ok(res.clone()),
                        Err(msg) => Err(error(msg.clone())),
                    },
                    Err(_) => Err(error("in-flight MCP tool call channel closed")),
                };
            }
            Admission::Primary(primary) => (
                primary.studio,
                primary.ctx,
                primary.allowed,
                primary.lost_lease,
                primary.guard,
            ),
        };

        let outcome = Self::execute_primary_from_mutex(
            gate, studio, ctx, allowed, lost_lease, call, digest, cancel,
        )
        .await;

        let broadcast_payload = match &outcome {
            Ok(res) => Ok(res.clone()),
            Err(err) => Err(err.to_string()),
        };
        in_flight_guard.publish(broadcast_payload);
        outcome
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "runs primary admitted MCP tool call outside gate lock"
    )]
    async fn execute_primary_from_mutex(
        gate: &tokio::sync::Mutex<Self>,
        studio: Arc<dyn StudioPlugin>,
        ctx: StudioSessionCtx,
        allowed: HashSet<String>,
        lost_lease: CancellationToken,
        call: ToolCall,
        digest: String,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, RuntimeError> {
        let tools = crate::native_loop::interruptible(cancel, studio.list_tools(&ctx)).await?;
        let compiled_schemas = validate_and_compile_tool_schemas(&tools)?;
        let def = tools
            .into_iter()
            .find(|d| d.name == call.name && allowed.contains(&d.name))
            .ok_or_else(|| RuntimeError::Unauthorized("tool outside session allowlist".into()))?;
        let compiled = compiled_schemas
            .get(&def.name)
            .ok_or_else(|| error("compiled schema missing for tool"))?;
        validate_compiled_arguments(compiled, &call.arguments)?;

        let (mut ctx_for_bind, workspace, retainer, active_write_resources) = {
            let mut g = gate.lock().await;
            if g.sealed || g.leases.lost_lease.is_cancelled() {
                return Err(RuntimeError::Conflict(
                    "studio session closed or lease lost".into(),
                ));
            }
            if def.is_write && g.uncertain_write {
                return Err(RuntimeError::Conflict(
                    "write tools blocked after uncertain write failure".into(),
                ));
            }
            g.guard.step()?;
            (
                g.ctx.clone(),
                g.workspace.clone(),
                g.leases.retainer(),
                g.active_write_resources.clone(),
            )
        };

        let mut _write_resource_guard: Option<ActiveWriteResourcesGuard> = None;
        if def.is_write {
            if let Some(binding) = &workspace {
                binding.bind(&mut ctx_for_bind, &*studio).await?;
            }
            let raw_keys = studio.resolve_lease_keys(&call.name, &call.arguments);
            let mut normalized_keys = BTreeSet::new();
            for raw in &raw_keys {
                let norm = studio
                    .normalize_lease_key(&ctx_for_bind.root_path, raw)
                    .map_err(map_schema_error)?;
                normalized_keys.insert(norm);
            }
            let normalized_vec: Vec<String> = normalized_keys.into_iter().collect();

            // Serialize overlapping normalized write targets within the same session.
            if !normalized_vec.is_empty() {
                loop {
                    let wait_notify = {
                        let mut map = active_write_resources
                            .lock()
                            .unwrap_or_else(|p| p.into_inner());
                        if let Some(busy) = normalized_vec.iter().find_map(|k| map.get(k).cloned())
                        {
                            Some(busy)
                        } else {
                            let notify = Arc::new(Notify::new());
                            for k in &normalized_vec {
                                map.insert(k.clone(), Arc::clone(&notify));
                            }
                            _write_resource_guard = Some(ActiveWriteResourcesGuard {
                                keys: normalized_vec.clone(),
                                notify,
                                active: active_write_resources.clone(),
                            });
                            None
                        }
                    };
                    match wait_notify {
                        Some(busy) => {
                            let notified = busy.notified();
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => return Err(error("turn cancelled")),
                                _ = lost_lease.cancelled() => {
                                    return Err(RuntimeError::Conflict("studio lease expired".into()));
                                }
                                () = notified => {}
                            }
                        }
                        None => break,
                    }
                }
            }

            retainer.acquire(raw_keys).await?;
        }

        let (safe_call, ctx_exec) = {
            let mut g = gate.lock().await;
            if g.sealed || g.leases.lost_lease.is_cancelled() {
                return Err(RuntimeError::Conflict(
                    "studio session closed or lease lost".into(),
                ));
            }
            if workspace.is_some() {
                g.ctx.root_path = ctx_for_bind.root_path.clone();
            }
            g.finish_text();
            g.verify_generation = g.verify_generation.wrapping_add(1);
            let safe_call = g.redactor.call(&call);
            let _ = g.events.send(RuntimeEvent::ToolCallStarted {
                thread_id: g.ctx.thread_id.clone(),
                turn_id: g.turn.clone(),
                tool: safe_call.name.clone(),
                call_id: safe_call.call_id.clone(),
                args_preview: safe_call.arguments.to_string().chars().take(256).collect(),
            });
            if def.is_write || matches!(call.name.as_str(), "os_delegate" | "os_delegate_start") {
                g.mark_write_committed();
            }
            (safe_call, g.ctx.clone())
        };

        let started = Instant::now();
        let (writer_cancel, lost_bridge) = combined_writer_cancel(cancel, &lost_lease);
        let result = if def.is_write {
            let studio_task = studio.clone();
            let ctx_task = ctx_exec.clone();
            let call_task = call.clone();
            let cancel_task = writer_cancel.clone();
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
            crate::native_loop::call_tool_cancellable(&*studio, &ctx_exec, &call, &writer_cancel)
                .await
        };
        lost_bridge.abort();
        if let Some(guard) = _write_resource_guard.take() {
            guard.release();
        }
        if let Some(binding) = &workspace
            && result.as_ref().is_ok_and(|r| r.workspace_released)
        {
            binding.tool_returned().await;
        }
        if def.is_write && lost_lease.is_cancelled() {
            return Err(RuntimeError::Conflict(
                "studio lease lost during write execution".into(),
            ));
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
        g.record_completed_call(call.call_id, digest, r.clone());
        g.verify_generation = g.verify_generation.wrapping_add(1);
        g.transcript.messages.push(CanonicalMessage::Tool {
            call: safe_call,
            result: r.clone(),
        });
        state
            .map(|_| r)
            .map_err(|e| error(g.redactor.text(&e.to_string())))
    }

    pub(crate) fn begin_verify(&self) -> Result<VerifySnapshot, RuntimeError> {
        if self.leases.lost_lease.is_cancelled() {
            return Err(RuntimeError::Conflict("studio lease expired".into()));
        }
        if self.uncertain_write {
            return Err(RuntimeError::Conflict(
                "write tool failed with unknown side effects".into(),
            ));
        }
        Ok(VerifySnapshot {
            studio: self.studio.clone(),
            ctx: self.ctx.clone(),
            targets: self.targets.iter().cloned().collect(),
            generation: self.verify_generation,
        })
    }

    pub(crate) fn commit_verify(
        &mut self,
        expected_generation: u64,
        issues: Vec<String>,
    ) -> Result<Option<String>, RuntimeError> {
        if self.leases.lost_lease.is_cancelled() {
            return Err(RuntimeError::Conflict("studio lease expired".into()));
        }
        if self.uncertain_write {
            return Err(RuntimeError::Conflict(
                "write tool failed with unknown side effects".into(),
            ));
        }
        if self.verify_generation != expected_generation {
            return Err(RuntimeError::Conflict(format!(
                "verify_edits generation mismatch (expected {expected_generation}, actual {})",
                self.verify_generation
            )));
        }
        self.guard
            .verify(issues.into_iter().map(|s| self.redactor.text(&s)).collect())
    }

    /// Runs `StudioPlugin::verify_edits` across written targets and returns a repair prompt if needed.
    ///
    /// # Errors
    /// Returns [`RuntimeError`] if a lease expired, a write had unknown side effects, or retry limit was reached.
    pub async fn verify_completed(&mut self) -> Result<Option<String>, RuntimeError> {
        let snap = self.begin_verify()?;
        let issues = snap
            .studio
            .verify_edits(&snap.ctx, &snap.targets)
            .await
            .unwrap_or_else(|e| vec![e.to_string()]);
        self.commit_verify(snap.generation, issues)
    }
}

pub(crate) struct VerifySnapshot {
    pub(crate) studio: Arc<dyn StudioPlugin>,
    pub(crate) ctx: StudioSessionCtx,
    pub(crate) targets: Vec<String>,
    pub(crate) generation: u64,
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

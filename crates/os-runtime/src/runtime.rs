//! Serialize turns per thread and keep the selected conversation branch in OsDb.

mod attachments;
mod persistence;
use attachments::user_message;

use crate::redaction::Redactor;
use crate::{cli_orchestrator::CliOrchestrator, native_loop::NativeLoopDriver, *};
use futures_util::FutureExt;
use os_core::path_guard::{is_within, resolve_real_root};
use os_db::{
    OsDb,
    rusqlite::{Connection, OptionalExtension},
};
use os_studio_sdk::{PrepareWorkspaceReq, StudioPlugin, StudioSessionCtx, ToolCall, ToolResult};
use os_telemetry::{CallPurpose, CostSource, TelemetryStore};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedMutexGuard, broadcast, mpsc, oneshot},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct RuntimeConfig {
    /// Host-controlled data directory used for default isolated CLI homes.
    pub data_dir: Option<PathBuf>,
    /// Fallback roots for workspaces not yet registered in OsDb.
    pub workspaces: HashMap<String, PathBuf>,
    pub studios: HashMap<String, Arc<dyn StudioPlugin>>,
    /// Frame drivers for external CLI sessions, initially the four built-in protocols.
    pub cli_drivers: cli_orchestrator::CliDriverRegistry,
    /// Optional narrowing of the plugin's role-aware list_tools result.
    pub role_tools: HashMap<(String, String), HashSet<String>>,
    pub delegation_resolver: Option<Arc<dyn DelegationResolver>>,
    pub delegation_policy: DelegationPolicy,
    pub system_prompt: String,
    pub skills_sop: String,
    pub subagents: String,
    pub redaction_secrets: Vec<zeroize::Zeroizing<String>>,
}
#[derive(Clone)]
pub(crate) struct WorkspaceBinding {
    project: PathBuf,
    handle: Arc<tokio::sync::Mutex<Option<os_studio_sdk::WorkspaceHandle>>>,
}
impl WorkspaceBinding {
    pub(crate) async fn bind(
        &self,
        ctx: &mut StudioSessionCtx,
        studio: &dyn StudioPlugin,
    ) -> Result<(), RuntimeError> {
        let mut slot = self.handle.lock().await;
        if slot.is_none() {
            let handle = studio
                .prepare_workspace(PrepareWorkspaceReq {
                    root_path: self.project.clone(),
                    thread_id: ctx.thread_id.clone(),
                    workspace_id: ctx.workspace_id.clone(),
                    role_id: ctx.role_id.clone(),
                })
                .await
                .map_err(error)?;
            let project = resolve_real_root(&self.project).map_err(error)?;
            let cwd = resolve_real_root(&handle.effective_cwd).map_err(error)?;
            if is_within(&project, &cwd) || is_within(&cwd, &project) {
                return Err(error("prepared worktree overlaps the project"));
            }
            *slot = Some(handle);
        }
        ctx.root_path = resolve_real_root(&slot.as_ref().unwrap().effective_cwd).map_err(error)?;
        Ok(())
    }
    pub(crate) async fn tool_returned(&self) {
        self.handle.lock().await.take();
    }
}

pub(crate) struct Turn {
    pub workspace: Option<WorkspaceBinding>,
    pub ctx: StudioSessionCtx,
    pub redactor: Redactor,
    pub id: String,
    pub parent: Option<String>,
    pub events: broadcast::Sender<RuntimeEvent>,
    pub cancel: CancellationToken,
    // A user cancellation can drain an already dispatched write up to the turn deadline.
    pub deadline_expired: CancellationToken,
    pub steers: mpsc::Receiver<SteerMessage>,
    pub allowlist: Option<HashSet<String>>,
    pub system_prompt: String,
    pub skills_sop: String,
    pub subagents: String,
}
impl Turn {
    pub fn sections<'a>(
        &'a self,
        guide: &'a str,
        state: &'a str,
    ) -> crate::context::ContextSections<'a> {
        crate::context::ContextSections {
            system_prompt: &self.system_prompt,
            studio_guide: guide,
            studio_state: state,
            skills_sop: &self.skills_sop,
            subagents: &self.subagents,
        }
    }
    pub fn emit(&self, event: RuntimeEvent) {
        let _ = self.events.send(event);
    }
    pub fn usage_call(
        &self,
        key: String,
        track: &str,
        pool: &str,
        endpoint: &str,
        model: &str,
        u: &wire::Usage,
    ) -> LlmCallTelemetry {
        LlmCallTelemetry {
            id: key.clone(),
            dedupe_key: key,
            workspace_id: self.ctx.workspace_id.clone(),
            studio_id: self.ctx.studio_id.clone(),
            thread_id: self.ctx.thread_id.clone(),
            parent_thread_id: self.parent.clone(),
            deliverable_id: None,
            workflow_phase: None,
            purpose: CallPurpose::Main,
            track_kind: track.into(),
            pool_id: pool.into(),
            endpoint_id: endpoint.into(),
            model: model.into(),
            input_tokens: u.input,
            cache_read_tokens: u.cache_read,
            cache_write_tokens: u.cache_write,
            output_tokens: u.output,
            reasoning_tokens: u.reasoning,
            ttft_ms: None,
            stream_duration_ms: None,
            stream_tok_per_sec: None,
            context: None,
            cost_usd: None,
            cost_source: CostSource::Unknown,
            created_at_ms: now_ms(),
        }
    }
    pub async fn record_usage(
        &self,
        store: &dyn TelemetryStore,
        call: LlmCallTelemetry,
    ) -> Result<(), RuntimeError> {
        store.record_llm_call(call.clone()).await.map_err(error)?;
        self.emit(RuntimeEvent::UsageRecorded {
            call: Box::new(call),
        });
        Ok(())
    }
    pub fn failover(&self, from_endpoint: String, to_endpoint: String, reason: String) {
        self.emit(RuntimeEvent::PoolFailover {
            thread_id: self.ctx.thread_id.clone(),
            from_endpoint,
            to_endpoint,
            reason: self.redactor.text(&reason),
        });
    }
    pub fn allowed(&self, name: &str) -> bool {
        self.allowlist.as_ref().is_none_or(|a| a.contains(name))
    }
    pub fn drain_steers(&mut self, history: &mut CanonicalTranscript) -> bool {
        let mut any = false;
        while let Ok(m) = self.steers.try_recv() {
            history.user(self.redactor.text(&m.text));
            any = true;
        }
        any
    }
    pub fn tool_started(&self, c: &ToolCall) {
        let c = self.redactor.call(c);
        self.emit(RuntimeEvent::ToolCallStarted {
            thread_id: self.ctx.thread_id.clone(),
            turn_id: self.id.clone(),
            call_id: c.call_id.clone(),
            tool: c.name.clone(),
            args_preview: c.arguments.to_string().chars().take(256).collect(),
        });
    }
    pub fn tool_finished(&self, c: &ToolCall, r: &ToolResult, start: Instant) {
        let c = self.redactor.call(c);
        self.emit(RuntimeEvent::ToolCallFinished {
            thread_id: self.ctx.thread_id.clone(),
            turn_id: self.id.clone(),
            call_id: c.call_id.clone(),
            tool: c.name.clone(),
            wrote_targets: r
                .wrote_targets
                .iter()
                .map(|s| self.redactor.text(s))
                .collect(),
            duration_ms: start.elapsed().as_millis() as u64,
            ok: r.ok,
        });
    }
}
const MAX_QUEUED_TURNS: usize = 64;
const MAX_CACHED_THREADS: usize = 512;
/// Bounded cleanup window after turn deadline cancellation for drivers and tools to unwind.
const POST_TIMEOUT_CLEANUP_GRACE: Duration = Duration::from_secs(10);
struct Job {
    id: String,
    user_node_id: String,
    input: TurnInput,
}
impl Job {
    fn new(input: TurnInput) -> Self {
        Self {
            id: id("turn"),
            user_node_id: id("node"),
            input,
        }
    }
    fn user_node(&self) -> Node {
        Node {
            id: self.user_node_id.clone(),
            messages: vec![CanonicalMessage::User {
                text: self.input.text.clone(),
                images: vec![],
            }],
        }
    }
}
struct Active {
    turn_id: String,
    cancel: CancellationToken,
    steer: mpsc::Sender<SteerMessage>,
}
struct Node {
    id: String,
    messages: Vec<CanonicalMessage>,
}
struct Work {
    turn: Turn,
    input: TurnInput,
    track: ExecutionTrack,
    history: CanonicalTranscript,
    parent_node_id: Option<String>,
    user_node_index: usize,
    user_node_id: String,
    depth: u8,
}
struct Thread {
    workspace: Option<WorkspaceBinding>,
    spec: CreateThreadSpec,
    depth: u8,
    nodes: Vec<Node>,
    queue: VecDeque<Job>,
    active: Option<Active>,
    failures: HashMap<String, String>,
    last_turn: Option<(String, TurnFinishStatus)>,
    turn_statuses: HashMap<String, TurnFinishStatus>,
    turn_order: VecDeque<String>,
}
impl Thread {
    fn leaf(&self) -> Option<&str> {
        self.nodes.last().map(|n| n.id.as_str())
    }
    fn history(&self, nodes: usize) -> CanonicalTranscript {
        CanonicalTranscript {
            messages: self.nodes[..nodes]
                .iter()
                .flat_map(|node| node.messages.iter().cloned())
                .collect(),
        }
    }
    fn record_outcome(
        &mut self,
        turn_id: String,
        status: TurnFinishStatus,
        failure: Option<String>,
    ) {
        self.last_turn = Some((turn_id.clone(), status.clone()));
        if !self.turn_statuses.contains_key(&turn_id) {
            self.turn_order.push_back(turn_id.clone());
        }
        self.turn_statuses.insert(turn_id.clone(), status);
        if let Some(reason) = failure {
            self.failures.insert(turn_id, reason);
        } else {
            self.failures.remove(&turn_id);
        }
        while self.turn_order.len() > persistence::MAX_CACHED_TURN_OUTCOMES
            && let Some(oldest) = self.turn_order.pop_front()
        {
            self.turn_statuses.remove(&oldest);
            self.failures.remove(&oldest);
        }
    }
}
struct Inner {
    db: OsDb,
    config: RuntimeConfig,
    native: NativeLoopDriver,
    cli: CliOrchestrator,
    threads: Mutex<HashMap<String, Arc<AsyncMutex<Thread>>>>,
    shutdown: CancellationToken,
    workers: AsyncMutex<Vec<JoinHandle<()>>>,
    events: broadcast::Sender<RuntimeEvent>,
}
#[derive(Clone, Debug)]
pub(crate) struct ThreadSnapshot {
    pub parent_thread_id: Option<String>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub depth: u8,
    pub active_turn_id: Option<String>,
    pub queued_turn_ids: Vec<String>,
    pub last_turn: Option<(String, TurnFinishStatus)>,
    pub turn_statuses: HashMap<String, TurnFinishStatus>,
}

#[derive(Clone)]
pub(crate) struct WeakRuntimeHandle(std::sync::Weak<Inner>);
impl WeakRuntimeHandle {
    pub(crate) fn upgrade(&self) -> Result<AgentRuntimeImpl, RuntimeError> {
        self.0
            .upgrade()
            .map(|inner| AgentRuntimeImpl { inner })
            .ok_or_else(|| error("agent runtime has been dropped"))
    }
}

#[derive(Clone)]
pub struct AgentRuntimeImpl {
    inner: Arc<Inner>,
}
impl AgentRuntimeImpl {
    /// Use the same database as the SQLite lease manager and telemetry store.
    pub fn new(
        config: RuntimeConfig,
        native: NativeLoopDriver,
        cli: CliOrchestrator,
        db: OsDb,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                db,
                config,
                native,
                cli,
                threads: Default::default(),
                shutdown: CancellationToken::new(),
                workers: Default::default(),
                events: broadcast::channel(1024).0,
            }),
        }
    }
    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.inner.events.subscribe()
    }
    pub fn transcript(&self, id: &str) -> Result<CanonicalTranscript, RuntimeError> {
        self.inspect_thread(id, |t| t.history(t.nodes.len()))
    }
    pub fn turn_error(&self, id: &str, turn: &str) -> Result<Option<String>, RuntimeError> {
        self.inspect_thread(id, |t| t.failures.get(turn).cloned())
    }
    pub(crate) async fn turn_outcome(
        &self,
        id: &str,
        turn_id: Option<&str>,
    ) -> Result<(CanonicalTranscript, Option<String>), RuntimeError> {
        let t = self.thread(id).await?;
        Ok((
            t.history(t.nodes.len()),
            turn_id.and_then(|id| t.failures.get(id).cloned()),
        ))
    }
    pub(crate) fn weak(&self) -> WeakRuntimeHandle {
        WeakRuntimeHandle(Arc::downgrade(&self.inner))
    }
    pub(crate) async fn thread_snapshot(&self, id: &str) -> Result<ThreadSnapshot, RuntimeError> {
        let t = self.thread(id).await?;
        Ok(ThreadSnapshot {
            parent_thread_id: t.spec.parent_thread_id.clone(),
            depth: t.depth,
            active_turn_id: t.active.as_ref().map(|a| a.turn_id.clone()),
            queued_turn_ids: t.queue.iter().map(|job| job.id.clone()).collect(),
            last_turn: t.last_turn.clone(),
            turn_statuses: t.turn_statuses.clone(),
        })
    }
    fn cached_thread(&self, id: &str) -> Option<Arc<AsyncMutex<Thread>>> {
        self.inner
            .threads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }

    /// Returns whether `id` is currently held in the in-memory thread cache.
    pub fn is_thread_cached(&self, id: &str) -> bool {
        self.inner
            .threads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(id)
    }

    /// Evicts `id` from the in-memory thread cache if it has no active or queued turns.
    pub async fn evict_thread(&self, id: &str) -> bool {
        let Some(thread) = self.cached_thread(id) else {
            return false;
        };
        let guard = thread.lock().await;
        if guard.active.is_some() || !guard.queue.is_empty() {
            return false;
        }
        let mut threads = self.inner.threads.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(current) = threads.get(id)
            && Arc::ptr_eq(current, &thread)
        {
            threads.remove(id);
            return true;
        }
        false
    }

    // The shared SQLite connection serializes first loads, including synchronous readers.
    // Check the cache again under the connection lock before performing cold recovery.
    fn load_thread(
        &self,
        conn: &Connection,
        id: &str,
    ) -> Result<Arc<AsyncMutex<Thread>>, RuntimeError> {
        if let Some(thread) = self.cached_thread(id) {
            return Ok(thread);
        }
        let thread = Arc::new(AsyncMutex::new(persistence::hydrate(conn, id)?));
        let mut threads = self.inner.threads.lock().unwrap_or_else(|p| p.into_inner());
        if threads.len() >= MAX_CACHED_THREADS {
            threads.retain(|_, cached| {
                Arc::strong_count(cached) > 1
                    || cached
                        .try_lock()
                        .map_or(true, |t| t.active.is_some() || !t.queue.is_empty())
            });
        }
        threads.insert(id.to_owned(), thread.clone());
        Ok(thread)
    }

    async fn thread(&self, id: &str) -> Result<OwnedMutexGuard<Thread>, RuntimeError> {
        let thread = match self.cached_thread(id) {
            Some(thread) => thread,
            None => {
                let rt = self.clone();
                let id = id.to_owned();
                self.inner
                    .db
                    .run(move |conn| Ok(rt.load_thread(conn, &id)))
                    .await
                    .map_err(error)??
            }
        };
        Ok(thread.lock_owned().await)
    }

    // These public synchronous readers may be called on a single-thread Tokio runtime.
    // If a mutation is awaiting SQLite, read the last committed snapshot directly.
    fn inspect_thread<R>(
        &self,
        id: &str,
        read: impl FnOnce(&Thread) -> R,
    ) -> Result<R, RuntimeError> {
        let thread = match self.cached_thread(id) {
            Some(thread) => thread,
            None => self
                .inner
                .db
                .with_conn(|conn| Ok(self.load_thread(conn, id)))
                .map_err(error)??,
        };
        if let Ok(guard) = thread.try_lock() {
            return Ok(read(&guard));
        }
        self.inner
            .db
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let snapshot = persistence::read_thread(&tx, id).map(|t| read(&t));
                tx.commit()?;
                Ok(snapshot)
            })
            .map_err(error)?
    }
    async fn workspace_root(&self, workspace_id: &str) -> Result<PathBuf, RuntimeError> {
        let id = workspace_id.to_owned();
        self.inner
            .db
            .run(move |conn| {
                Ok(conn
                    .query_row("SELECT root_path FROM workspaces WHERE id=?1", [id], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()?)
            })
            .await
            .map_err(error)?
            .map(PathBuf::from)
            .or_else(|| self.inner.config.workspaces.get(workspace_id).cloned())
            .ok_or_else(|| error(format!("unknown workspace {workspace_id}")))
    }
    async fn add(&self, spec: CreateThreadSpec) -> Result<ThreadHandle, RuntimeError> {
        let root = self.workspace_root(&spec.workspace_id).await?;
        if !self
            .inner
            .config
            .studios
            .get(&spec.studio_id)
            .is_some_and(|s| s.manifest().id == spec.studio_id)
        {
            return Err(error("unknown studio"));
        }
        let tid = id("thread");
        let handle = ThreadHandle {
            thread_id: tid.clone(),
            active_leaf_id: None,
            track: spec.track.clone(),
        };
        let track_json = serde_json::to_string(&spec.track).map_err(error)?;
        let at = now_ms();
        self.inner.db.write_async(move |tx| {
            tx.execute("INSERT INTO workspaces(id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
                 VALUES (?1,?2,?3,?1,?4,?4) ON CONFLICT(id) DO NOTHING",
                (&spec.workspace_id, &spec.studio_id, root.to_string_lossy().as_ref(), at))?;
            tx.execute("INSERT INTO threads(id,workspace_id,studio_id,parent_thread_id,role_id,title,track_json,status,created_at_ms,updated_at_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,'idle',?8,?8)",
                (&tid,&spec.workspace_id,&spec.studio_id,&spec.parent_thread_id,&spec.role_id,&spec.title,&track_json,at))?;
            Ok(())
        }).await.map_err(error)?;
        Ok(handle)
    }
    fn start_job(&self, tid: &str, t: &mut Thread, job: Job) -> Work {
        // The outstanding user nodes form the tail of the active ancestry, in queue order.
        let user_node_index = t.nodes.len() - t.queue.len() - 1;
        debug_assert_eq!(t.nodes[user_node_index].id, job.user_node_id);
        let Job {
            id,
            input,
            user_node_id,
        } = job;
        let (tx, rx) = mpsc::channel(64);
        let deadline_expired = self.inner.shutdown.child_token();
        let cancel = deadline_expired.child_token();
        t.active = Some(Active {
            turn_id: id.clone(),
            cancel: cancel.clone(),
            steer: tx,
        });
        let spec = &t.spec;
        let cfg = &self.inner.config;
        let ctx = StudioSessionCtx {
            studio_id: spec.studio_id.clone(),
            workspace_id: spec.workspace_id.clone(),
            root_path: PathBuf::new(), // Resolved from the workspace catalog at execution time.
            thread_id: tid.into(),
            role_id: spec.role_id.clone(),
            focus_json: input.focus_json.clone(),
        };
        let allowlist = cfg
            .role_tools
            .get(&(spec.studio_id.clone(), spec.role_id.clone()))
            .cloned()
            .map(|mut set| {
                if set.contains("os_delegate") {
                    for name in crate::delegation::DELEGATION_TOOL_NAMES {
                        set.insert((*name).to_owned());
                    }
                }
                set
            });
        let turn = Turn {
            workspace: None,
            redactor: Redactor(cfg.redaction_secrets.clone()),
            ctx,
            id,
            parent: spec.parent_thread_id.clone(),
            events: self.inner.events.clone(),
            cancel,
            deadline_expired,
            steers: rx,
            allowlist,
            system_prompt: cfg.system_prompt.clone(),
            skills_sop: cfg.skills_sop.clone(),
            subagents: cfg.subagents.clone(),
        };
        Work {
            turn,
            input,
            track: spec.track.clone(),
            history: t.history(user_node_index + 1),
            parent_node_id: user_node_index
                .checked_sub(1)
                .map(|i| t.nodes[i].id.clone()),
            user_node_index,
            user_node_id,
            depth: t.depth,
        }
    }
    async fn admit(
        &self,
        tid: &str,
        mut input: TurnInput,
    ) -> Result<(String, Option<Work>), RuntimeError> {
        let mut t = self.thread(tid).await?;
        if t.queue.len() >= MAX_QUEUED_TURNS {
            return Err(error("thread turn queue is full"));
        }
        let redactor = Redactor(self.inner.config.redaction_secrets.clone());
        input.text = redactor.text(&input.text);
        let job = Job::new(input);
        let turn_id = job.id.clone();
        persistence::admit(&self.inner.db, tid, t.leaf(), &job, &redactor).await?;
        t.nodes.push(job.user_node());
        let work = if t.active.is_none() {
            Some(self.start_job(tid, &mut t, job))
        } else {
            t.queue.push_back(job);
            None
        };
        Ok((turn_id, work))
    }

    async fn enqueue(&self, tid: &str, input: TurnInput) -> Result<String, RuntimeError> {
        let conflict = || RuntimeError::Conflict("runtime is shutting down".into());
        let (send, admitted) = oneshot::channel();
        {
            let mut workers = tokio::select! {
                biased;
                _ = self.inner.shutdown.cancelled() => return Err(conflict()),
                workers = self.inner.workers.lock() => workers,
            };
            if self.inner.shutdown.is_cancelled() {
                return Err(conflict());
            }
            workers.retain(|worker| !worker.is_finished());
            let rt = self.clone();
            let tid = tid.to_owned();
            // Once registered, admission and its worker survive loss of the requesting future.
            workers.push(tokio::spawn(async move {
                match rt.admit(&tid, input).await {
                    Ok((id, work)) => {
                        let _ = send.send(Ok(id));
                        if let Some(work) = work {
                            rt.worker(work).await;
                        }
                    }
                    Err(e) => {
                        let _ = send.send(Err(e));
                    }
                }
            }));
        }
        admitted.await.map_err(error)?
    }

    /// Close admission, interrupt outstanding work, and wait for its durable outcomes.
    pub async fn shutdown(&self) {
        self.inner.shutdown.cancel();
        let mut workers = self.inner.workers.lock().await;
        // Keep each handle in the registry until joined, even if this waiter is cancelled.
        while let Some(worker) = workers.last_mut() {
            let _ = worker.await;
            workers.pop();
        }
    }
    async fn execute(
        &self,
        turn: &mut Turn,
        input: TurnInput,
        track: &ExecutionTrack,
        history: &mut CanonicalTranscript,
        depth: u8,
    ) -> Result<(), RuntimeError> {
        // Queued turns, late steers and delegated turns each read the settings when they start.
        let guardrails = TurnGuardrails::load(&self.inner.db).await.map_err(error)?;
        let timeout = Duration::from_secs(guardrails.timeout_seconds.into());
        let deadline_expired = turn.deadline_expired.clone();
        let execution = self.run_turn(turn, input, track, history, depth, guardrails);
        tokio::pin!(execution);
        match tokio::time::timeout(timeout, &mut execution).await {
            Ok(result) => result,
            Err(_) => {
                deadline_expired.cancel();
                // Allow drivers a finite grace window to interrupt child processes and release leases.
                let _ = tokio::time::timeout(POST_TIMEOUT_CLEANUP_GRACE, &mut execution).await;
                Err(error(format!(
                    "turn timed out after {} seconds",
                    guardrails.timeout_seconds
                )))
            }
        }
    }

    async fn run_turn(
        &self,
        turn: &mut Turn,
        input: TurnInput,
        track: &ExecutionTrack,
        history: &mut CanonicalTranscript,
        depth: u8,
        guardrails: TurnGuardrails,
    ) -> Result<(), RuntimeError> {
        let cfg = &self.inner.config;
        let baseline = crate::guardrails::load_execution_baseline(&self.inner.db)
            .await
            .map_err(error)?;
        if !baseline.trim().is_empty() {
            if !turn.system_prompt.is_empty() {
                turn.system_prompt.push('\n');
            }
            turn.system_prompt.push_str(&baseline);
        }
        let base = cfg
            .studios
            .get(&turn.ctx.studio_id)
            .ok_or_else(|| error(format!("unknown studio {}", turn.ctx.studio_id)))?;
        let project = self.workspace_root(&turn.ctx.workspace_id).await?;
        turn.ctx.root_path = project.clone();
        if base.manifest().concurrency_mode == os_studio_sdk::ConcurrencyMode::GitWorktree {
            let mut t = self.thread(&turn.ctx.thread_id).await?;
            if t.workspace.as_ref().is_none_or(|b| b.project != project) {
                t.workspace = Some(WorkspaceBinding {
                    project: project.clone(),
                    handle: Default::default(),
                });
            }
            turn.workspace = t.workspace.clone();
        }
        let studio: Arc<dyn StudioPlugin> = match &cfg.delegation_resolver {
            Some(resolver)
                if guardrails.subagent_policy != SubagentPolicy::Off
                    && depth < cfg.delegation_policy.max_depth
                    && cfg.delegation_policy.role_allowed(&turn.ctx.role_id) =>
            {
                if guardrails.subagent_policy == SubagentPolicy::Always {
                    turn.subagents
                        .push_str("\nUse the available delegation tools for this turn.");
                }
                Arc::new(crate::delegation::OrchestratedStudioPlugin::new(
                    base.clone(),
                    self.weak(),
                    resolver.clone(),
                    cfg.delegation_policy.clone(),
                    depth,
                    turn.cancel.clone(),
                ))
            }
            _ => {
                if guardrails.subagent_policy == SubagentPolicy::Off {
                    turn.subagents.clear();
                }
                base.clone()
            }
        };
        if let Some(binding) = &turn.workspace {
            let defs =
                native_loop::interruptible(&turn.cancel, studio.list_tools(&turn.ctx)).await?;
            if defs.iter().any(|t| t.is_write && turn.allowed(&t.name)) {
                native_loop::interruptible(&turn.cancel, binding.bind(&mut turn.ctx, &*studio))
                    .await?;
            }
        }
        let mut msg = native_loop::interruptible(
            &turn.cancel,
            user_message(&project, &turn.ctx.root_path, input),
        )
        .await?;
        turn.redactor.message(&mut msg);
        *history.messages.last_mut().expect("admitted user message") = msg;
        match track {
            ExecutionTrack::Native {
                pool_id,
                model,
                reasoning_effort,
            } => {
                self.inner
                    .native
                    .run(crate::native_loop::NativeRunRequest {
                        turn,
                        studio: &*studio,
                        lease_manager: &self.inner.cli.leases,
                        history,
                        pool_id,
                        model,
                        effort: reasoning_effort.as_deref(),
                        auto_substitute: guardrails.auto_substitute,
                    })
                    .await
            }
            ExecutionTrack::ExternalCli {
                backend,
                pool_id,
                model,
                reasoning_effort,
            } => {
                self.inner
                    .cli
                    .run(crate::cli_orchestrator::CliRunRequest {
                        turn,
                        studio,
                        drivers: &cfg.cli_drivers,
                        history,
                        telemetry: &*self.inner.native.telemetry,
                        backend,
                        pool: pool_id,
                        model: model.as_deref(),
                        effort: reasoning_effort.as_deref(),
                        guardrails,
                        data_dir: cfg.data_dir.as_deref(),
                    })
                    .await
            }
        }
    }

    async fn worker(self, mut work: Work) {
        loop {
            let Work {
                mut turn,
                input,
                track,
                mut history,
                parent_node_id,
                user_node_index,
                user_node_id,
                depth,
            } = work;
            let tid = turn.ctx.thread_id.clone();
            let inherited = history.messages.len();
            let result = std::panic::AssertUnwindSafe(async {
                if self.inner.shutdown.is_cancelled() {
                    return Err(error("runtime is shutting down"));
                }
                persistence::mark_running(&self.inner.db, user_node_id.clone()).await?;
                turn.emit(RuntimeEvent::TurnStarted {
                    thread_id: tid.clone(),
                    turn_id: turn.id.clone(),
                    parent_node_id,
                    track: track.clone(),
                });
                self.execute(&mut turn, input, &track, &mut history, depth)
                    .await
            })
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err(error("turn execution panicked")));
            for msg in &mut history.messages[inherited - 1..] {
                turn.redactor.message(msg);
            }
            let assistant = Node {
                id: id("node"),
                messages: history.messages.split_off(inherited),
            };
            let user = history.messages.pop().expect("admitted user message");
            let next = {
                let mut t = self
                    .thread(&tid)
                    .await
                    .expect("thread exists for lifetime of worker");
                t.active = None;
                let shutting_down = self.inner.shutdown.is_cancelled();
                let status = if shutting_down {
                    TurnFinishStatus::Interrupted
                } else if turn.cancel.is_cancelled() && !turn.deadline_expired.is_cancelled() {
                    TurnFinishStatus::Cancelled
                } else if result.is_err() {
                    TurnFinishStatus::Failed
                } else {
                    TurnFinishStatus::Completed
                };
                let mut finished = persistence::FinishedTurn {
                    user_node_index,
                    user,
                    assistant,
                    status,
                    failure: if shutting_down {
                        Some("turn interrupted by runtime shutdown".into())
                    } else {
                        result.err().map(|e| turn.redactor.text(&e.to_string()))
                    },
                };
                // No steer can race this final drain while the thread lock is held.
                let steers: Vec<_> = std::iter::from_fn(|| turn.steers.try_recv().ok())
                    .map(|s| s.text)
                    .collect();
                let late = (!steers.is_empty() && !turn.cancel.is_cancelled()).then(|| {
                    Job::new(TurnInput {
                        text: turn.redactor.text(&steers.join("\n")),
                        image_paths: vec![],
                        focus_json: turn.ctx.focus_json.clone(),
                    })
                });
                let mut saved = finished
                    .persist(&self.inner.db, &t, &turn, late.as_ref())
                    .await;
                if let Err(e) = saved {
                    // Report a durable failure if SQLite rejected the full result. Never
                    // publish a completion pointing at a node that did not commit.
                    finished.status = TurnFinishStatus::Failed;
                    finished.failure = Some(turn.redactor.text(&format!("saving turn: {e}")));
                    finished.assistant.messages.clear();
                    finished.user = t.nodes[user_node_index].messages[0].clone();
                    saved = finished
                        .persist(&self.inner.db, &t, &turn, late.as_ref())
                        .await;
                }
                if saved.is_ok() {
                    t.record_outcome(turn.id.clone(), finished.status.clone(), finished.failure);
                    let node_id = finished.assistant.id.clone();
                    t.nodes[user_node_index].messages = vec![finished.user];
                    t.nodes.insert(user_node_index + 1, finished.assistant);
                    if let Some(job) = &late {
                        t.nodes.insert(user_node_index + 2, job.user_node());
                    }
                    turn.emit(RuntimeEvent::TurnCompleted {
                        thread_id: tid.clone(),
                        turn_id: turn.id.clone(),
                        node_id,
                        status: finished.status,
                    });
                    // A late steer runs immediately, even when all 64 queue slots are occupied.
                    late.or_else(|| t.queue.pop_front())
                        .map(|job| self.start_job(&tid, &mut t, job))
                } else {
                    // Both primary and fallback persistence failed: halt queue advancement and
                    // reconcile SQLite active/queued user nodes so turn 2 never runs on stale state.
                    let failure_reason = finished
                        .failure
                        .unwrap_or_else(|| "persisting turn result failed".into());
                    t.record_outcome(
                        turn.id.clone(),
                        TurnFinishStatus::Failed,
                        Some(failure_reason.clone()),
                    );
                    let halted_jobs: Vec<Job> = t.queue.drain(..).collect();
                    let halted_node_ids: Vec<String> = halted_jobs
                        .iter()
                        .map(|job| job.user_node_id.clone())
                        .collect();
                    for job in halted_jobs {
                        t.record_outcome(
                            job.id,
                            TurnFinishStatus::Failed,
                            Some("halted after previous turn persistence failure".into()),
                        );
                    }
                    let reconciled = persistence::reconcile_persist_failure(
                        &self.inner.db,
                        &tid,
                        &user_node_id,
                        &halted_node_ids,
                        &failure_reason,
                    )
                    .await;
                    if reconciled.is_ok() {
                        turn.emit(RuntimeEvent::TurnCompleted {
                            thread_id: tid.clone(),
                            turn_id: turn.id.clone(),
                            node_id: user_node_id,
                            status: TurnFinishStatus::Failed,
                        });
                    }
                    None
                }
            };
            match next {
                Some(job) => work = job,
                None => break,
            }
        }
    }
}
#[async_trait]
impl AgentRuntime for AgentRuntimeImpl {
    async fn create_thread(&self, spec: CreateThreadSpec) -> Result<ThreadHandle, RuntimeError> {
        self.add(spec).await
    }
    async fn fork_thread(
        &self,
        tid: &str,
        from: &str,
        title: Option<String>,
    ) -> Result<ThreadHandle, RuntimeError> {
        let t = self.thread(tid).await?;
        if !t.nodes.iter().any(|n| n.id == from) {
            return Err(error("node outside thread history"));
        }
        let db = self.inner.db.clone();
        let tid = tid.to_owned();
        let from = from.to_owned();
        // This OsDb method owns its transaction and connection lock.
        let child = tokio::task::spawn_blocking(move || {
            db.fork_thread(&tid, &from, &id("thread"), title.as_deref(), now_ms())
        })
        .await
        .map_err(error)?
        .map_err(error)?;
        Ok(ThreadHandle {
            thread_id: child.id,
            active_leaf_id: child.active_leaf_id,
            track: t.spec.track.clone(),
        })
    }
    async fn switch_branch(
        &self,
        tid: &str,
        leaf_node_id: &str,
    ) -> Result<ThreadHandle, RuntimeError> {
        let mut t = self.thread(tid).await?;
        if t.active.is_some() || !t.queue.is_empty() {
            return Err(error("cannot switch branch while turn is active or queued"));
        }
        let tid = tid.to_owned();
        let leaf = leaf_node_id.to_owned();
        self.inner
            .db
            .run(move |conn| {
                Ok(
                    persistence::switch_branch(conn, &tid, &leaf).map(|mut refreshed| {
                        refreshed.workspace = t.workspace.take();
                        *t = refreshed;
                        ThreadHandle {
                            thread_id: tid,
                            active_leaf_id: Some(leaf),
                            track: t.spec.track.clone(),
                        }
                    }),
                )
            })
            .await
            .map_err(error)?
    }
    async fn send_turn(&self, tid: &str, input: TurnInput) -> Result<String, RuntimeError> {
        self.enqueue(tid, input).await
    }
    async fn enqueue_followup(&self, tid: &str, input: TurnInput) -> Result<String, RuntimeError> {
        self.enqueue(tid, input).await
    }
    async fn steer(&self, tid: &str, message: SteerMessage) -> Result<(), RuntimeError> {
        let t = self.thread(tid).await?;
        t.active
            .as_ref()
            .filter(|a| !a.cancel.is_cancelled())
            .ok_or_else(|| error("thread has no running turn"))?
            .steer
            .try_send(message)
            .map_err(error)
    }
    async fn cancel(&self, tid: &str) -> Result<(), RuntimeError> {
        if let Some(a) = &self.thread(tid).await?.active {
            a.cancel.cancel();
        }
        Ok(())
    }
    async fn switch_track(&self, tid: &str, next: ExecutionTrack) -> Result<(), RuntimeError> {
        // Active work owns its track. The next queued turn takes the new track.
        let mut t = self.thread(tid).await?;
        let encoded = serde_json::to_string(&next).map_err(error)?;
        let tid = tid.to_owned();
        self.inner
            .db
            .run(move |conn| {
                conn.query_row(
                    "UPDATE threads SET track_json=?1, updated_at_ms=max(updated_at_ms,?2)
                 WHERE id=?3 RETURNING id",
                    (&encoded, now_ms(), tid),
                    |_| Ok(()),
                )?;
                t.spec.track = next;
                Ok(())
            })
            .await
            .map_err(error)
    }
}

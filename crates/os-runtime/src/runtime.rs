//! Serialize turns per thread and retain shared history nodes across forks.

mod attachments;
use attachments::user_message;

use crate::redaction::Redactor;
use crate::{cli_orchestrator::CliOrchestrator, native_loop::NativeLoopDriver, *};
use os_db::OsDb;
use os_studio_sdk::{PrepareWorkspaceReq, StudioPlugin, StudioSessionCtx, ToolCall, ToolResult};
use os_telemetry::{CallPurpose, CostSource, TelemetryStore};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct RuntimeConfig {
    /// Workspace IDs resolve to host-selected studio working directories.
    pub workspaces: HashMap<String, PathBuf>,
    pub studios: HashMap<String, Arc<dyn StudioPlugin>>,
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
            let project =
                studio_code::path_guard::resolve_real_root(&self.project).map_err(error)?;
            let cwd =
                studio_code::path_guard::resolve_real_root(&handle.effective_cwd).map_err(error)?;
            if cwd.starts_with(&project) || project.starts_with(&cwd) {
                return Err(error("prepared worktree overlaps the project"));
            }
            *slot = Some(handle);
        }
        ctx.root_path =
            studio_code::path_guard::resolve_real_root(&slot.as_ref().unwrap().effective_cwd)
                .map_err(error)?;
        Ok(())
    }
    pub(crate) async fn tool_returned(&self, call: &ToolCall) {
        if call.name == "code_worktree" && call.arguments["action"] == "release" {
            self.handle.lock().await.take();
        }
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
    pub steers: mpsc::UnboundedReceiver<SteerMessage>,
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
        self.emit(RuntimeEvent::UsageRecorded { call });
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
type Job = (String, TurnInput);
struct Active {
    turn_id: String,
    cancel: CancellationToken,
    steer: mpsc::UnboundedSender<SteerMessage>,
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
    depth: u8,
}
struct Thread {
    workspace: Option<WorkspaceBinding>,
    spec: CreateThreadSpec,
    depth: u8,
    nodes: Vec<Arc<Node>>,
    queue: VecDeque<Job>,
    active: Option<Active>,
    failures: HashMap<String, String>,
    last_turn: Option<(String, TurnFinishStatus)>,
    turn_statuses: HashMap<String, TurnFinishStatus>,
}
impl Thread {
    fn leaf(&self) -> Option<String> {
        self.nodes.last().map(|n| n.id.clone())
    }
    fn history(&self) -> CanonicalTranscript {
        CanonicalTranscript {
            messages: self
                .nodes
                .iter()
                .flat_map(|node| node.messages.iter().cloned())
                .collect(),
        }
    }
}
struct Inner {
    db: OsDb,
    config: RuntimeConfig,
    native: NativeLoopDriver,
    cli: CliOrchestrator,
    threads: Mutex<HashMap<String, Thread>>,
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
                events: broadcast::channel(1024).0,
            }),
        }
    }
    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.inner.events.subscribe()
    }
    pub fn transcript(&self, id: &str) -> Result<CanonicalTranscript, RuntimeError> {
        self.with_thread(id, |t| Ok(t.history()))
    }
    pub fn turn_error(&self, id: &str, turn: &str) -> Result<Option<String>, RuntimeError> {
        self.with_thread(id, |t| Ok(t.failures.get(turn).cloned()))
    }
    pub(crate) fn weak(&self) -> WeakRuntimeHandle {
        WeakRuntimeHandle(Arc::downgrade(&self.inner))
    }
    pub(crate) fn thread_snapshot(&self, id: &str) -> Result<ThreadSnapshot, RuntimeError> {
        let threads = self.inner.threads.lock().unwrap();
        let t = threads
            .get(id)
            .ok_or_else(|| RuntimeError::ThreadNotFound(id.into()))?;
        Ok(ThreadSnapshot {
            parent_thread_id: t.spec.parent_thread_id.clone(),
            depth: t.depth,
            active_turn_id: t.active.as_ref().map(|a| a.turn_id.clone()),
            queued_turn_ids: t.queue.iter().map(|(tid, _)| tid.clone()).collect(),
            last_turn: t.last_turn.clone(),
            turn_statuses: t.turn_statuses.clone(),
        })
    }
    fn with_thread<R>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Thread) -> Result<R, RuntimeError>,
    ) -> Result<R, RuntimeError> {
        let mut threads = self.inner.threads.lock().unwrap();
        f(threads
            .get_mut(id)
            .ok_or_else(|| RuntimeError::ThreadNotFound(id.into()))?)
    }
    fn add(
        &self,
        spec: CreateThreadSpec,
        nodes: Vec<Arc<Node>>,
    ) -> Result<ThreadHandle, RuntimeError> {
        if !self
            .inner
            .config
            .workspaces
            .contains_key(&spec.workspace_id)
        {
            return Err(error("unknown workspace"));
        }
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
            active_leaf_id: nodes.last().map(|n| n.id.clone()),
            track: spec.track.clone(),
        };
        let root = &self.inner.config.workspaces[&spec.workspace_id];
        let track_json = serde_json::to_string(&spec.track).map_err(error)?;
        let at = now_ms();
        self.inner.db.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute("INSERT INTO workspaces(id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
                 VALUES (?1,?2,?3,?1,?4,?4) ON CONFLICT(id) DO NOTHING",
                (&spec.workspace_id, &spec.studio_id, root.to_string_lossy().as_ref(), at))?;
            tx.execute("INSERT INTO threads(id,workspace_id,studio_id,parent_thread_id,role_id,title,track_json,status,created_at_ms,updated_at_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,'active',?8,?8)",
                (&tid,&spec.workspace_id,&spec.studio_id,&spec.parent_thread_id,&spec.role_id,&spec.title,&track_json,at))?;
            tx.commit()?;
            Ok(())
        }).map_err(error)?;
        let mut threads = self.inner.threads.lock().unwrap();
        let depth = spec
            .parent_thread_id
            .as_deref()
            .and_then(|pid| threads.get(pid).map(|p| p.depth.saturating_add(1)))
            .unwrap_or(0);
        threads.insert(
            tid,
            Thread {
                workspace: (spec.studio_id == "code").then(|| WorkspaceBinding {
                    project: root.clone(),
                    handle: Default::default(),
                }),
                spec,
                depth,
                nodes,
                queue: Default::default(),
                active: None,
                failures: Default::default(),
                last_turn: None,
                turn_statuses: Default::default(),
            },
        );
        Ok(handle)
    }
    fn take_job(&self, tid: &str, t: &mut Thread) -> Option<Work> {
        let (id, input) = t.queue.pop_front()?;
        let (tx, rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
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
            root_path: cfg.workspaces[&spec.workspace_id].clone(),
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
            workspace: t.workspace.clone(),
            redactor: Redactor(cfg.redaction_secrets.clone()),
            ctx,
            id,
            parent: spec.parent_thread_id.clone(),
            events: self.inner.events.clone(),
            cancel,
            steers: rx,
            allowlist,
            system_prompt: cfg.system_prompt.clone(),
            skills_sop: cfg.skills_sop.clone(),
            subagents: cfg.subagents.clone(),
        };
        Some(Work {
            turn,
            input,
            track: spec.track.clone(),
            history: t.history(),
            parent_node_id: t.leaf(),
            depth: t.depth,
        })
    }
    fn enqueue(&self, tid: &str, input: TurnInput) -> Result<String, RuntimeError> {
        self.with_thread(tid, |t| {
            let job = id("turn");
            t.queue.push_back((job.clone(), input));
            if t.active.is_none() {
                let work = self.take_job(tid, t).unwrap();
                let rt = self.clone();
                tokio::spawn(async move {
                    rt.worker(work).await;
                });
            }
            Ok(job)
        })
    }
    async fn worker(self, mut work: Work) {
        loop {
            let Work {
                mut turn,
                input,
                track,
                mut history,
                parent_node_id,
                depth,
            } = work;
            let inherited = history.messages.len();
            turn.emit(RuntimeEvent::TurnStarted {
                thread_id: turn.ctx.thread_id.clone(),
                turn_id: turn.id.clone(),
                parent_node_id,
                track: track.clone(),
            });
            let base_studio = self.inner.config.studios[&turn.ctx.studio_id].clone();
            let studio: Arc<dyn StudioPlugin> = match &self.inner.config.delegation_resolver {
                Some(resolver)
                    if depth < self.inner.config.delegation_policy.max_depth
                        && self
                            .inner
                            .config
                            .delegation_policy
                            .role_allowed(&turn.ctx.role_id) =>
                {
                    Arc::new(crate::delegation::OrchestratedStudioPlugin::new(
                        base_studio,
                        self.weak(),
                        resolver.clone(),
                        self.inner.config.delegation_policy.clone(),
                        depth,
                    ))
                }
                _ => base_studio,
            };
            let result = async {
                let project = turn.ctx.root_path.clone();
                if let Some(binding) = &turn.workspace {
                    let defs =
                        native_loop::interruptible(&turn.cancel, studio.list_tools(&turn.ctx))
                            .await?;
                    if defs.iter().any(|t| t.is_write && turn.allowed(&t.name)) {
                        native_loop::interruptible(
                            &turn.cancel,
                            binding.bind(&mut turn.ctx, &*studio),
                        )
                        .await?;
                    }
                }
                let mut msg = native_loop::interruptible(
                    &turn.cancel,
                    user_message(&project, &turn.ctx.root_path, input),
                )
                .await?;
                turn.redactor.message(&mut msg);
                history.messages.push(msg);
                match &track {
                    ExecutionTrack::Native {
                        pool_id,
                        model,
                        reasoning_effort,
                    } => {
                        self.inner
                            .native
                            .run(
                                &mut turn,
                                &*studio,
                                &self.inner.cli.leases,
                                &mut history,
                                pool_id,
                                model,
                                reasoning_effort.as_deref(),
                            )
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
                            .run(
                                &mut turn,
                                studio.clone(),
                                &mut history,
                                &*self.inner.native.telemetry,
                                backend,
                                pool_id,
                                model.as_deref(),
                                reasoning_effort.as_deref(),
                            )
                            .await
                    }
                }
            }
            .await;
            let tid = turn.ctx.thread_id.clone();
            let next = self
                .with_thread(&tid, |t| {
                    let status = if turn.cancel.is_cancelled() {
                        TurnFinishStatus::Cancelled
                    } else if result.is_err() {
                        TurnFinishStatus::Failed
                    } else {
                        TurnFinishStatus::Completed
                    };
                    if let Err(e) = result {
                        t.failures
                            .insert(turn.id.clone(), turn.redactor.text(&e.to_string()));
                    }
                    for message in &mut history.messages[inherited..] {
                        turn.redactor.message(message);
                    }
                    let node_id = id("node");
                    t.nodes.push(Arc::new(Node {
                        id: node_id.clone(),
                        messages: history.messages.split_off(inherited),
                    }));
                    // A steer accepted after the last boundary is first in the followup queue.
                    let late: Vec<_> = std::iter::from_fn(|| turn.steers.try_recv().ok())
                        .map(|s| s.text)
                        .collect();
                    if !late.is_empty() && !turn.cancel.is_cancelled() {
                        t.queue.push_front((
                            id("turn"),
                            TurnInput {
                                text: late.join("\n"),
                                image_paths: vec![],
                                focus_json: turn.ctx.focus_json.clone(),
                            },
                        ));
                    }
                    t.last_turn = Some((turn.id.clone(), status.clone()));
                    t.turn_statuses.insert(turn.id.clone(), status.clone());
                    t.active = None;
                    turn.emit(RuntimeEvent::TurnCompleted {
                        thread_id: tid.clone(),
                        turn_id: turn.id.clone(),
                        node_id,
                        status,
                    });
                    Ok(self.take_job(&tid, t))
                })
                .expect("thread exists for lifetime of worker");
            if let Some(job) = next {
                work = job;
            } else {
                break;
            }
        }
    }
}
#[async_trait]
impl AgentRuntime for AgentRuntimeImpl {
    async fn create_thread(&self, spec: CreateThreadSpec) -> Result<ThreadHandle, RuntimeError> {
        self.add(spec, vec![])
    }
    async fn fork_thread(
        &self,
        tid: &str,
        from: &str,
        title: Option<String>,
    ) -> Result<ThreadHandle, RuntimeError> {
        let (mut spec, nodes) = self.with_thread(tid, |t| {
            let n = t
                .nodes
                .iter()
                .position(|n| n.id == from)
                .ok_or_else(|| error("node outside thread history"))?;
            Ok((t.spec.clone(), t.nodes[..=n].to_vec()))
        })?;
        spec.parent_thread_id = Some(tid.into());
        if let Some(title) = title {
            spec.title = title;
        }
        self.add(spec, nodes)
    }
    async fn send_turn(&self, tid: &str, input: TurnInput) -> Result<String, RuntimeError> {
        self.enqueue(tid, input)
    }
    async fn enqueue_followup(&self, tid: &str, input: TurnInput) -> Result<String, RuntimeError> {
        self.enqueue(tid, input)
    }
    async fn steer(&self, tid: &str, message: SteerMessage) -> Result<(), RuntimeError> {
        self.with_thread(tid, |t| {
            t.active
                .as_ref()
                .filter(|a| !a.cancel.is_cancelled())
                .ok_or_else(|| error("thread has no running turn"))?
                .steer
                .send(message)
                .map_err(error)
        })
    }
    async fn cancel(&self, tid: &str) -> Result<(), RuntimeError> {
        self.with_thread(tid, |t| {
            if let Some(a) = &t.active {
                a.cancel.cancel();
            }
            Ok(())
        })
    }
    async fn switch_track(&self, tid: &str, next: ExecutionTrack) -> Result<(), RuntimeError> {
        // Active work owns its track and pool lease. The next queued turn takes the new track.
        self.with_thread(tid, |t| {
            let encoded = serde_json::to_string(&next).map_err(error)?;
            self.inner
                .db
                .with_conn(|conn| {
                    conn.execute(
                        "UPDATE threads SET track_json=?1, updated_at_ms=?2 WHERE id=?3",
                        (&encoded, now_ms(), tid),
                    )?;
                    Ok(())
                })
                .map_err(error)?;
            t.spec.track = next;
            Ok(())
        })
    }
}

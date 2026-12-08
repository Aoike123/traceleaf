//! Serialize turns per thread and keep the selected conversation branch in `OsDb`.

mod attachments;
mod config;
mod persistence;
mod thread_cache;
mod turn;
mod worker;
mod workspace;

pub use config::RuntimeConfig;
pub(crate) use thread_cache::ThreadSnapshot;
pub(crate) use turn::Turn;
pub(crate) use worker::format_panic_error;
pub(crate) use workspace::WorkspaceBinding;

use crate::{
    AgentRuntime, CanonicalTranscript, CreateThreadSpec, ExecutionTrack, RuntimeError,
    RuntimeEvent, SteerMessage, ThreadHandle, TurnInput, cli_orchestrator::CliOrchestrator, error,
    id, native_loop::NativeLoopDriver, now_ms, wire::WireProtocolRegistry,
};
use async_trait::async_trait;
use os_db::OsDb;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};
use thread_cache::Thread;
use tokio::{
    sync::{Mutex as AsyncMutex, broadcast},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

struct Inner {
    db: OsDb,
    config: RuntimeConfig,
    native: NativeLoopDriver,
    cli: CliOrchestrator,
    wire_protocols: WireProtocolRegistry,
    threads: Mutex<HashMap<String, Arc<AsyncMutex<Thread>>>>,
    shutdown: CancellationToken,
    workers: AsyncMutex<Vec<JoinHandle<()>>>,
    shutdown_complete: std::sync::OnceLock<CancellationToken>,
    events: broadcast::Sender<RuntimeEvent>,
}

#[derive(Clone)]
pub(crate) struct WeakRuntimeHandle(Weak<Inner>);

impl WeakRuntimeHandle {
    pub(crate) fn upgrade(&self) -> Result<AgentRuntimeImpl, RuntimeError> {
        self.0
            .upgrade()
            .map(|inner| AgentRuntimeImpl { inner })
            .ok_or_else(|| error("agent runtime has been dropped"))
    }
}

/// Thread-serialized execution runtime implementing [`AgentRuntime`].
#[derive(Clone)]
pub struct AgentRuntimeImpl {
    inner: Arc<Inner>,
}

impl AgentRuntimeImpl {
    /// Construct a runtime sharing `db` with the SQLite lease manager and telemetry store.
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
                wire_protocols: WireProtocolRegistry::new(),
                threads: Mutex::default(),
                shutdown: CancellationToken::new(),
                workers: AsyncMutex::default(),
                shutdown_complete: Default::default(),
                events: broadcast::channel(1024).0,
            }),
        }
    }

    /// Configures custom LLM wire-protocol family mappings for this runtime instance.
    #[must_use]
    pub fn with_wire_protocols(self, wire_protocols: WireProtocolRegistry) -> Self {
        let mut inner = Arc::try_unwrap(self.inner).unwrap_or_else(|arc| {
            // Only expected during builder construction before cloning handles.
            panic!(
                "with_wire_protocols requires unique ownership (strong_count={})",
                Arc::strong_count(&arc)
            );
        });
        inner.wire_protocols = wire_protocols;
        Self {
            inner: Arc::new(inner),
        }
    }

    /// Subscribe to runtime events emitted across all threads.
    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.inner.events.subscribe()
    }

    /// Read the active branch transcript for `id`.
    pub fn transcript(&self, id: &str) -> Result<CanonicalTranscript, RuntimeError> {
        self.inspect_thread(id, |t| t.history(t.nodes.len()))
    }

    /// Return the recorded error message for `turn` on thread `id`, if any.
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
            #[cfg(test)]
            depth: t.depth,
            active_turn_id: t.active.as_ref().map(|a| a.turn_id.clone()),
            queued_turn_ids: t.queue.iter().map(|job| job.id.clone()).collect(),
            last_turn: t.last_turn.clone(),
            turn_statuses: t.turn_statuses.clone(),
        })
    }

    /// Return whether `id` is currently held in the in-memory thread cache.
    pub fn is_thread_cached(&self, id: &str) -> bool {
        self.is_cached(id)
    }

    /// Evict `id` from the in-memory thread cache if it has no active or queued turns.
    pub async fn evict_thread(&self, id: &str) -> bool {
        self.evict_if_idle(id).await
    }

    /// Evict all idle cached threads from the in-memory cache.
    pub async fn evict_all_idle_threads(&self) -> usize {
        let ids: Vec<String> = self
            .inner
            .threads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keys()
            .cloned()
            .collect();
        let mut evicted = 0usize;
        for id in ids {
            if self.evict_if_idle(&id).await {
                evicted += 1;
            }
        }
        evicted
    }

    /// Close admission, interrupt outstanding work, and wait up to `timeout` for workers.
    pub async fn shutdown_with_timeout(&self, timeout: std::time::Duration) {
        self.inner.shutdown.cancel();
        let deadline = tokio::time::Instant::now() + timeout;
        let done = self.inner.shutdown_complete.get_or_init(|| {
            let done = CancellationToken::new();
            let finished = done.clone();
            let inner = self.inner.clone();
            tokio::spawn(async move {
                let workers = std::mem::take(&mut *inner.workers.lock().await);
                for worker in workers {
                    let _ = worker.await;
                }
                finished.cancel();
            });
            done
        });
        let _ = tokio::time::timeout_at(deadline, done.cancelled()).await;
    }

    /// Close admission, interrupt outstanding work, and wait within a bounded deadline.
    pub async fn shutdown(&self) {
        const DEFAULT_RUNTIME_SHUTDOWN_TIMEOUT: std::time::Duration =
            std::time::Duration::from_secs(5);
        self.shutdown_with_timeout(DEFAULT_RUNTIME_SHUTDOWN_TIMEOUT)
            .await;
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
        let track = {
            let t = self.thread(tid).await?;
            if !t.nodes.iter().any(|n| n.id == from) {
                return Err(error("node outside thread history"));
            }
            t.spec.track.clone()
        };
        let db = self.inner.db.clone();
        let tid = tid.to_owned();
        let from = from.to_owned();
        // This OsDb method owns its transaction and connection lock.
        let child = tokio::task::spawn_blocking(move || {
            db.fork_thread(&tid, &from, &id("thread"), title.as_deref(), now_ms())
        })
        .await
        .map_err(error)?
        .map_err(RuntimeError::from)?;
        Ok(ThreadHandle {
            thread_id: child.id,
            active_leaf_id: child.active_leaf_id,
            track,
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
            .map_err(RuntimeError::from)?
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
        let rt = self.clone();
        let tid = tid.to_owned();
        tokio::spawn(async move {
            let mut t = rt.thread(&tid).await?;
            let encoded = serde_json::to_string(&next).map_err(error)?;
            rt.inner
                .db
                .write_async(move |tx| {
                    tx.query_row(
                        "UPDATE threads SET track_json=?1, updated_at_ms=max(updated_at_ms,?2)
                    WHERE id=?3 RETURNING id",
                        (&encoded, now_ms(), tid),
                        |_| Ok(()),
                    )?;
                    OsDb::bump_config_version_conn(tx)
                })
                .await?;
            t.spec.track = next;
            Ok(())
        })
        .await
        .map_err(error)?
    }

    async fn sync_cached_track(&self, tid: &str, next: ExecutionTrack) -> Result<(), RuntimeError> {
        if let Some(cached) = self.cached_thread(tid) {
            let mut t = cached.lock().await;
            t.spec.track = next;
        }
        Ok(())
    }
}

impl AgentRuntimeImpl {
    /// Atomically updates the cached runtime `role_id` and `ExecutionTrack` for an already-cached
    /// thread (no-op if not cached, since the next cold load reads persisted state from SQLite).
    pub async fn sync_cached_role_and_track(
        &self,
        tid: &str,
        role_id: String,
        next: ExecutionTrack,
    ) -> Result<(), RuntimeError> {
        if let Some(cached) = self.cached_thread(tid) {
            let mut t = cached.lock().await;
            t.spec.role_id = role_id;
            t.spec.track = next;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn cached_spec(&self, tid: &str) -> Result<CreateThreadSpec, RuntimeError> {
        self.inspect_thread(tid, |t| t.spec.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        TurnFinishStatus, cli_orchestrator::CliOrchestrator, native_loop::NativeLoopDriver,
    };
    use os_core::OsError;
    use os_db::OsDb;
    use os_governance::{LeaseManager, ResourceLease};
    use os_pool::{
        CodexAccountRegistry, EndpointOutcome, PoolAcquireRequest, PoolError, PoolLease, PoolRouter,
    };
    use os_studio_sdk::{
        PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest, StudioPlugin,
        StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
    };
    use os_telemetry::{MediaJobTelemetry, QuotaWindow, TelemetryStore};
    use std::path::PathBuf;
    use tokio_util::sync::CancellationToken;

    struct DummyRouter;
    #[async_trait]
    impl PoolRouter for DummyRouter {
        async fn acquire(
            &self,
            req: PoolAcquireRequest,
            _: CancellationToken,
        ) -> Result<PoolLease, PoolError> {
            Err(PoolError::NoHealthyEndpoint(req.pool_id))
        }
        fn report(&self, _: &str, _: EndpointOutcome) {}
    }

    struct DummyTransport;
    #[async_trait]
    impl crate::wire::WireTransport for DummyTransport {
        async fn send(
            &self,
            _: crate::wire::WireRequest,
        ) -> Result<Box<dyn crate::wire::WireBody>, crate::wire::WireError> {
            Err(crate::wire::WireError::Protocol("unused".into()))
        }
    }

    struct DummyTelemetry;
    #[async_trait]
    impl TelemetryStore for DummyTelemetry {
        async fn record_llm_call(&self, _: os_telemetry::LlmCallTelemetry) -> Result<(), OsError> {
            Ok(())
        }
        async fn record_media_job(&self, _: MediaJobTelemetry) -> Result<(), OsError> {
            Ok(())
        }
        async fn record_quota_observation(&self, _: QuotaWindow, _: i64) -> Result<(), OsError> {
            Ok(())
        }
    }

    struct DummyLeases;
    #[async_trait]
    impl LeaseManager for DummyLeases {
        async fn acquire(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: i64,
        ) -> Result<ResourceLease, OsError> {
            unreachable!()
        }
        async fn renew(&self, _: &ResourceLease, _: i64) -> Result<(), OsError> {
            Ok(())
        }
        async fn release_handle(&self, _: &ResourceLease) -> Result<(), OsError> {
            Ok(())
        }
        async fn release_all_for_thread(&self, _: &str) -> Result<usize, OsError> {
            Ok(0)
        }
    }

    struct DummyLauncher;
    #[async_trait]
    impl crate::cli_orchestrator::CliLauncher for DummyLauncher {
        async fn launch(
            &self,
            _: &crate::cli_orchestrator::CliLaunch,
        ) -> Result<Box<dyn crate::cli_orchestrator::CliIo>, RuntimeError> {
            Err(error("unused"))
        }
    }

    struct OverlapStudio(PathBuf);
    #[async_trait]
    impl StudioPlugin for OverlapStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "Studio".into(),
                icon: String::new(),
                concurrency_mode: os_studio_sdk::ConcurrencyMode::GitWorktree,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![])
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            unreachable!()
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            unreachable!()
        }
        fn resolve_lease_keys(&self, _: &str, _: &serde_json::Value) -> Vec<String> {
            vec![]
        }
        async fn verify_edits(
            &self,
            _: &StudioSessionCtx,
            _: &[String],
        ) -> Result<Vec<String>, StudioError> {
            Ok(vec![])
        }
        async fn prepare_workspace(
            &self,
            _: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            Ok(WorkspaceHandle {
                effective_cwd: self.0.clone(),
                handle_id: "h1".into(),
                isolation_ref: "main".into(),
            })
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    #[test]
    fn format_panic_error_handles_str_string_and_opaque_payloads() {
        let s: Box<dyn std::any::Any + Send> = Box::new("boom");
        assert_eq!(
            format_panic_error("turn panicked", s).to_string(),
            "runtime error: turn panicked: boom"
        );
        let owned: Box<dyn std::any::Any + Send> = Box::new(String::from("owned boom"));
        assert_eq!(
            format_panic_error("turn panicked", owned).to_string(),
            "runtime error: turn panicked: owned boom"
        );
        let opaque: Box<dyn std::any::Any + Send> = Box::new(42usize);
        assert_eq!(
            format_panic_error("turn panicked", opaque).to_string(),
            "runtime error: turn panicked"
        );
    }

    #[tokio::test]
    async fn workspace_binding_rejects_overlapping_prepared_cwd() {
        let dir = std::env::temp_dir().join(id("meridian-ws-overlap"));
        let nested = dir.join("nested");
        std::fs::create_dir_all(&nested).unwrap();

        let binding = WorkspaceBinding::new(dir.clone());
        let studio = OverlapStudio(nested);
        let mut ctx = StudioSessionCtx {
            studio_id: "studio".into(),
            workspace_id: "ws".into(),
            role_id: "coder".into(),
            thread_id: "t1".into(),
            root_path: dir.clone(),
            focus_json: None,
        };
        let err = binding
            .bind(&mut ctx, &studio)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("overlaps"), "unexpected error: {err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn thread_cache_eviction_and_snapshot_boundaries() {
        let db = OsDb::open_in_memory().unwrap();
        let dir = std::env::temp_dir().join(id("meridian-rt-cache"));
        std::fs::create_dir_all(&dir).unwrap();

        let mut config = RuntimeConfig::default();
        config
            .studios
            .insert("studio".into(), Arc::new(OverlapStudio(dir.clone())));
        config.workspaces.insert("ws".into(), dir.clone());
        let router = Arc::new(DummyRouter);
        let rt = AgentRuntimeImpl::new(
            config,
            NativeLoopDriver {
                pool: router.clone(),
                transport: Arc::new(DummyTransport),
                telemetry: Arc::new(DummyTelemetry),
                estimator: Arc::new(crate::context::ByteEstimator {
                    context_window: 8192,
                }),
                max_steps: 4,
            },
            CliOrchestrator {
                pool: router,
                launcher: Arc::new(DummyLauncher),
                leases: Arc::new(DummyLeases),
                accounts: Arc::new(CodexAccountRegistry::new()),
                max_steps: 4,
                max_verify_steer_retries: 1,
            },
            db,
        );

        let handle = rt
            .create_thread(CreateThreadSpec {
                workspace_id: "ws".into(),
                studio_id: "studio".into(),
                role_id: "coder".into(),
                title: "cache test".into(),
                track: ExecutionTrack::Native {
                    pool_id: "api".into(),
                    model: "m".into(),
                    reasoning_effort: None,
                },
                parent_thread_id: None,
                employee_id: None,
                combo_hub_id: None,
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
            .unwrap();

        assert!(!rt.is_thread_cached(&handle.thread_id));
        let snap = rt.thread_snapshot(&handle.thread_id).await.unwrap();
        assert_eq!(snap.depth, 0);
        assert!(snap.active_turn_id.is_none());
        assert!(snap.queued_turn_ids.is_empty());
        assert!(rt.is_thread_cached(&handle.thread_id));

        assert!(rt.evict_thread(&handle.thread_id).await);
        assert!(!rt.is_thread_cached(&handle.thread_id));
        assert!(!rt.evict_thread(&handle.thread_id).await);
        assert_ne!(TurnFinishStatus::Completed, TurnFinishStatus::Failed);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

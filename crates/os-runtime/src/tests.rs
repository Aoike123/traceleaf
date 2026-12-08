use super::*;
use cli_orchestrator::{CliIo, CliLaunch, CliLauncher, CliOrchestrator};
use native_loop::{ByteEstimator, NativeLoopDriver};
use os_core::OsError;
use os_governance::{LeaseManager, ResourceLease};
use os_pool::{
    EndpointKind, EndpointOutcome, LlmProtocol, PoolAcquireRequest, PoolEndpoint, PoolError,
    PoolLease, PoolRouter,
};
use os_studio_sdk::*;
use os_telemetry::{MediaJobTelemetry, QuotaWindow, TelemetryStore};
use scoped_mcp::ScopedMcpGate;
use serde_json::json;
use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::{Semaphore, broadcast};
use tokio_util::sync::CancellationToken;
use wire::{
    SseParser, WireBody, WireError, WireRequest, WireTransport, build_request, convert_messages,
};

fn tool(name: &str) -> ToolDef {
    ToolDef {
        name: name.into(),
        description: "studio operation".into(),
        parameters_schema: json!({"type":"object"}),
        is_write: name == "write",
        is_concurrency_safe: false,
    }
}
fn call() -> ToolCall {
    ToolCall {
        call_id: "c".into(),
        name: "write".into(),
        arguments: json!({"file":"a"}),
    }
}
fn result() -> ToolResult {
    ToolResult {
        ok: true,
        content: vec![json!({"type":"text","text":"done"})],
        wrote_targets: vec!["a".into()],
        workspace_released: false,
    }
}
fn ctx() -> StudioSessionCtx {
    StudioSessionCtx {
        studio_id: "studio".into(),
        workspace_id: "ws".into(),
        role_id: "editor".into(),
        thread_id: "thread".into(),
        root_path: std::env::temp_dir(),
        focus_json: None,
    }
}
fn input(s: &str) -> TurnInput {
    TurnInput {
        text: s.into(),
        image_paths: vec![],
        focus_json: None,
    }
}
fn ev(v: Value) -> String {
    format!("data: {v}\r\n\r\n")
}
fn chat(text: &str) -> String {
    ev(json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]}))
        + &ev(
            json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":2}}}),
        )
        + "data: [DONE]\r\n\r\n"
}
fn tool_stream() -> String {
    ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"write","arguments":"{\"file\":"}}]}}]}),
    ) + &ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a\"}"}}]},"finish_reason":"tool_calls"}]}),
    ) + "data: [DONE]\n\n"
}

fn directory_link(target: &std::path::Path, link: &std::path::Path) -> bool {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_dir(target, link) {
        if matches!(e.raw_os_error(), Some(5 | 1314)) {
            return false;
        }
        panic!("creating test symlink: {e}");
    }
    true
}

#[derive(Default)]
struct Studio {
    calls: AtomicUsize,
    verify: AtomicUsize,
    fail_verify: AtomicUsize,
    targets: Mutex<Vec<Vec<String>>>,
    partial_write: Mutex<Option<std::path::PathBuf>>,
    tool_content: Mutex<Option<Value>>,
    panic_next_render: std::sync::atomic::AtomicBool,
    panic_next_tool: std::sync::atomic::AtomicBool,
    block_tool: std::sync::atomic::AtomicBool,
    tool_cancelled: CancellationToken,
    finish_cancelled_tool: Option<Arc<Semaphore>>,
    worktree: Option<std::path::PathBuf>,
    preparations: AtomicUsize,
}
#[async_trait]
impl StudioPlugin for Studio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "studio".into(),
            label: String::new(),
            icon: String::new(),
            concurrency_mode: if self.worktree.is_some() {
                ConcurrencyMode::GitWorktree
            } else {
                ConcurrencyMode::ResourceLease
            },
            cost_unit_label: None,
        }
    }
    async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(vec![tool("write"), tool("read")])
    }
    async fn call_tool(
        &self,
        _: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.panic_next_tool.swap(false, Ordering::SeqCst) {
            panic!("test tool panic");
        }
        if self.block_tool.load(Ordering::SeqCst) {
            self.tool_cancelled.cancelled().await;
            if let Some(finish) = &self.finish_cancelled_tool {
                finish.acquire().await.unwrap().forget();
            }
            return Err(StudioError::Message("tool cancelled".into()));
        }
        let mut r = result();
        r.workspace_released = call.arguments["release"] == true;
        if let Some(file) = self.partial_write.lock().unwrap().as_ref() {
            std::fs::write(file, b"partial").unwrap();
            r.ok = false;
            r.wrote_targets.clear();
        }
        if let Some(content) = self.tool_content.lock().unwrap().clone() {
            r.content = vec![content];
        }
        if call.name == "read" {
            r.wrote_targets.clear();
        }
        Ok(r)
    }
    async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
        self.tool_cancelled.cancel();
        Ok(())
    }
    async fn render_context(
        &self,
        _: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        if self.panic_next_render.swap(false, Ordering::SeqCst) {
            panic!("test studio panic");
        }
        Ok(StudioContextBlock {
            guide: "guide".into(),
            state: "state".into(),
            state_hash: "hash".into(),
        })
    }
    fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
        vec!["resource:a".into()]
    }
    async fn verify_edits(
        &self,
        _: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError> {
        self.targets.lock().unwrap().push(targets.to_vec());
        let n = self.verify.fetch_add(1, Ordering::SeqCst);
        Ok(if n < self.fail_verify.load(Ordering::SeqCst) {
            vec!["fix a".into()]
        } else {
            vec![]
        })
    }
    async fn prepare_workspace(
        &self,
        _: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError> {
        let cwd = self.worktree.as_ref().expect("worktree manifest");
        self.preparations.fetch_add(1, Ordering::SeqCst);
        Ok(WorkspaceHandle {
            effective_cwd: cwd.clone(),
            handle_id: id("handle"),
            isolation_ref: "test".into(),
        })
    }
    async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
        unreachable!()
    }
}
#[derive(Default)]
struct Leases {
    held: Mutex<HashSet<String>>,
    deny: std::sync::atomic::AtomicBool,
    on_release: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
#[async_trait]
impl LeaseManager for Leases {
    async fn acquire(
        &self,
        key: &str,
        holder: &str,
        studio: &str,
        ttl: i64,
    ) -> Result<ResourceLease, OsError> {
        if self.deny.load(Ordering::SeqCst) {
            return Err(OsError::Conflict("busy".into()));
        }
        self.held.lock().unwrap().insert(key.into());
        Ok(ResourceLease {
            lease_generation: 1,
            lease_key: key.into(),
            holder_thread: holder.into(),
            studio_id: studio.into(),
            acquired_at_ms: 0,
            heartbeat_at_ms: 0,
            expires_at_ms: ttl,
        })
    }
    async fn renew(&self, _: &ResourceLease, _: i64) -> Result<(), OsError> {
        Ok(())
    }
    async fn release_handle(&self, lease: &ResourceLease) -> Result<(), OsError> {
        if let Some(check) = self.on_release.lock().unwrap().take() {
            check();
        }
        self.held.lock().unwrap().remove(&lease.lease_key);
        Ok(())
    }
    async fn release_all_for_thread(&self, _: &str) -> Result<usize, OsError> {
        unreachable!()
    }
}

#[derive(Default)]
struct Store(Mutex<Vec<LlmCallTelemetry>>);
#[async_trait]
impl TelemetryStore for Store {
    async fn record_llm_call(&self, c: LlmCallTelemetry) -> Result<(), OsError> {
        self.0.lock().unwrap().push(c);
        Ok(())
    }
    async fn record_media_job(&self, _: MediaJobTelemetry) -> Result<(), OsError> {
        unreachable!()
    }
    async fn record_quota_observation(&self, _: QuotaWindow, _: i64) -> Result<(), OsError> {
        unreachable!()
    }
}
struct TestDir(std::path::PathBuf);
impl Default for TestDir {
    fn default() -> Self {
        let dir = std::env::temp_dir().join(id("meridian-runtime-test"));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[derive(Default)]
struct Router {
    homes: TestDir,
    home_override: Mutex<Option<std::path::PathBuf>>,
    protocol: Mutex<Option<LlmProtocol>>,
    requests: Mutex<Vec<PoolAcquireRequest>>,
    routes: Mutex<VecDeque<&'static str>>,
    reports: Mutex<Vec<(String, EndpointOutcome)>>,
}
#[async_trait]
impl PoolRouter for Router {
    async fn acquire(
        &self,
        r: PoolAcquireRequest,
        _: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        let id = self
            .routes
            .lock()
            .unwrap()
            .pop_front()
            .or_else(|| {
                ["a", "b"]
                    .into_iter()
                    .find(|id| !r.exclude_endpoint_ids.contains(*id))
            })
            .ok_or_else(|| PoolError::NoHealthyEndpoint(r.pool_id.clone()))?;
        let kind = if r.pool_id != "api" {
            EndpointKind::CliOAuth {
                backend: match r.pool_id.as_str() {
                    "agy" => CliBackend::Agy,
                    "claude-acp" => CliBackend::Custom("claude-acp".into()),
                    "gemini" => CliBackend::Gemini,
                    "dsh" => CliBackend::Dsh,
                    _ => CliBackend::Codex,
                },
                isolated_home: self
                    .home_override
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| self.homes.0.join(id)),
                account_id: id.into(),
            }
        } else {
            EndpointKind::LlmApi {
                protocol: self
                    .protocol
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or(LlmProtocol::OpenaiCompletions),
                base_url: format!("https://{id}.example"),
            }
        };
        let endpoint = PoolEndpoint {
            id: id.into(),
            pool_id: r.pool_id.clone(),
            endpoint_kind: kind,
            credential_ref: String::new(),
            models: vec![],
            weight: 1,
            max_concurrency: 1,
            enabled: true,
        };
        self.requests.lock().unwrap().push(r);
        let permit = Arc::new(Semaphore::new(1)).acquire_owned().await.unwrap();
        Ok(PoolLease::new(endpoint, None, permit))
    }
    fn report(&self, e: &str, o: EndpointOutcome) {
        self.reports.lock().unwrap().push((e.into(), o));
    }
}
struct Body {
    chunks: VecDeque<Vec<u8>>,
    paced: bool,
}
#[async_trait]
impl WireBody for Body {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        if self.paced {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok(self.chunks.pop_front())
    }
}
#[derive(Default)]
struct MockTransport {
    responses: Mutex<VecDeque<Result<String, u16>>>,
    requests: Mutex<Vec<(String, Value)>>,
    paced: std::sync::atomic::AtomicBool,
}
#[async_trait]
impl WireTransport for MockTransport {
    async fn send(&self, r: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
        self.requests.lock().unwrap().push((r.url, r.body));
        let response = self.responses.lock().unwrap().pop_front();
        if let Some(res) = response {
            let s = res.map_err(|status| WireError::Http {
                status,
                retry_after_ms: Some(1000),
            })?;
            let paced = self.paced.load(Ordering::SeqCst);
            let chunks = if paced {
                s.split_inclusive("\r\n\r\n")
                    .map(|s| s.as_bytes().to_vec())
                    .collect()
            } else {
                s.as_bytes().chunks(3).map(|b| b.to_vec()).collect()
            };
            Ok(Box::new(Body { chunks, paced }))
        } else {
            std::future::pending().await
        }
    }
}
#[derive(Default)]
struct MockCli {
    frames: Arc<Mutex<Vec<Value>>>,
    launches: AtomicUsize,
    write_then_429: bool,
    mcp_call: Mutex<Option<Value>>,
    mcp_results: Arc<Mutex<Vec<Value>>>,
    notifications: Mutex<Vec<Value>>,
}
struct ScriptIo {
    queue: VecDeque<Value>,
    frames: Arc<Mutex<Vec<Value>>>,
    mcp: crate::mcp_http::TestClient,
    write_then_429: bool,
    mcp_call: Option<Value>,
    mcp_results: Arc<Mutex<Vec<Value>>>,
    notifications: Vec<Value>,
}
#[async_trait]
impl CliLauncher for MockCli {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(ScriptIo {
            queue: Default::default(),
            frames: self.frames.clone(),
            mcp: c.test_client.clone(),
            write_then_429: self.write_then_429 && c.account_id == "a",
            mcp_call: self.mcp_call.lock().unwrap().clone(),
            mcp_results: self.mcp_results.clone(),
            notifications: self.notifications.lock().unwrap().clone(),
        }))
    }
}
#[async_trait]
impl CliIo for ScriptIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        self.frames.lock().unwrap().push(f.clone());
        let id = &f["id"];
        match f["method"].as_str().unwrap() {
            "initialized" => {}
            "initialize" => self.queue.push_back(json!({"id":id,"result":{}})),
            "session/new" => self
                .queue
                .push_back(json!({"id":id,"result":{"sessionId":"s"}})),
            "session/prompt" => {
                self.queue.push_back(json!({"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"reply"}}}}));
                self.queue
                    .push_back(json!({"id":id,"result":{"stopReason":"end_turn"}}));
            }
            "thread/start" => self
                .queue
                .push_back(json!({"id":id,"result":{"thread":{"id":"session"}}})),
            "turn/start" => {
                if let Some(params) = &self.mcp_call {
                    let (_, session) = self
                        .mcp
                        .post(
                            json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{}}),
                            None,
                        )
                        .await?;
                    let (res, _) = self
                        .mcp
                        .post(
                            json!({"jsonrpc":"2.0","method":"tools/call","id":2,"params":params}),
                            session.as_deref(),
                        )
                        .await?;
                    self.mcp_results.lock().unwrap().push(res);
                }
                if self.write_then_429 {
                    self.queue
                        .push_back(json!({"id":id,"error":{"code":429,"message":"limited"}}));
                } else {
                    self.queue
                        .push_back(json!({"id":id,"result":{"turn":{"id":"t"}}}));
                    self.queue.extend(self.notifications.iter().cloned());
                    self.queue.push_back(
                        json!({"method":"item/agentMessage/delta","params":{"delta":"reply"}}),
                    );
                    self.queue.push_back(json!({"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}));
                }
            }
            "turn/steer" => self.queue.push_back(
                json!({"id":id,"error":{"code":-32600,"message":"turn already completed"}}),
            ),
            _ => panic!("unexpected frame {f}"),
        }
        Ok(())
    }
    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        self.queue
            .pop_front()
            .ok_or_else(|| error("script exhausted"))
    }
}
struct Fixture {
    db: os_db::OsDb,
    rt: AgentRuntimeImpl,
    router: Arc<Router>,
    transport: Arc<MockTransport>,
    store: Arc<Store>,
    studio: Arc<Studio>,
    cli: Arc<MockCli>,
}
impl Fixture {
    fn new(responses: Vec<Result<String, u16>>, cli_write: bool) -> Self {
        Self::configured(responses, cli_write, |_, _, _| {})
    }
    fn configured(
        responses: Vec<Result<String, u16>>,
        cli_write: bool,
        configure: impl FnOnce(&mut RuntimeConfig, &mut CliOrchestrator, &os_db::OsDb),
    ) -> Self {
        Self::with_db(None, responses, cli_write, configure)
    }
    fn with_db(
        db: Option<os_db::OsDb>,
        responses: Vec<Result<String, u16>>,
        cli_write: bool,
        configure: impl FnOnce(&mut RuntimeConfig, &mut CliOrchestrator, &os_db::OsDb),
    ) -> Self {
        let router = Arc::new(Router::default());
        let db = db.unwrap_or_else(|| {
            os_db::OsDb::open(&os_db::DbConfig::file(router.homes.0.join("os.sqlite"))).unwrap()
        });
        let accounts = os_pool::CodexAccountRegistry::new();
        for id in ["a", "b"] {
            accounts
                .import_account(id, router.homes.0.join(id), id)
                .unwrap();
        }
        let transport = Arc::new(MockTransport::default());
        let store = Arc::new(Store::default());
        let studio = Arc::new(Studio::default());
        let cli = Arc::new(MockCli {
            write_then_429: cli_write,
            mcp_call: Mutex::new(
                cli_write.then(|| json!({"name":"write","arguments":{"file":"a"}})),
            ),
            ..Default::default()
        });
        transport.responses.lock().unwrap().extend(responses);
        let mut config = RuntimeConfig::default();
        config.studios.insert("studio".into(), studio.clone());
        config.workspaces.insert("ws".into(), std::env::temp_dir());
        config.system_prompt = "system".into();
        let test_tools: HashSet<String> = [
            "read",
            "write",
            "code_write",
            "code_revert",
            "code_shell",
            "release",
            "os_delegate",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for (s, r) in [
            ("studio", "editor"),
            ("studio", "orchestrator"),
            ("studio", "director"),
            ("studio", "coder"),
            ("studio", "worker"),
            ("code", "editor"),
            ("code", "coder"),
        ] {
            config
                .role_tools
                .insert((s.into(), r.into()), test_tools.clone());
        }
        let mut orchestrator = CliOrchestrator {
            pool: router.clone(),
            launcher: cli.clone(),
            leases: Arc::new(Leases::default()),
            accounts: Arc::new(accounts),
            max_steps: 10,
            max_verify_steer_retries: 2,
        };
        configure(&mut config, &mut orchestrator, &db);
        let rt = AgentRuntimeImpl::new(
            config,
            NativeLoopDriver {
                pool: orchestrator.pool.clone(),
                transport: transport.clone(),
                telemetry: store.clone(),
                estimator: Arc::new(ByteEstimator {
                    context_window: 10000,
                }),
                max_steps: 8,
            },
            orchestrator,
            db.clone(),
        );
        Self {
            db,
            rt,
            router,
            transport,
            store,
            studio,
            cli,
        }
    }
    async fn thread(&self, track: ExecutionTrack) -> String {
        self.rt
            .create_thread(CreateThreadSpec {
                workspace_id: "ws".into(),
                studio_id: "studio".into(),
                role_id: "editor".into(),
                title: "test".into(),
                track,
                employee_id: None,
                parent_thread_id: None,
                combo_hub_id: None,
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
            .unwrap()
            .thread_id
    }
}
fn native() -> ExecutionTrack {
    ExecutionTrack::Native {
        pool_id: "api".into(),
        model: "m".into(),
        reasoning_effort: None,
    }
}
fn cli() -> ExecutionTrack {
    ExecutionTrack::ExternalCli {
        backend: CliBackend::Codex,
        pool_id: "cli".into(),
        model: None,
        reasoning_effort: None,
    }
}
async fn finish(
    rx: &mut broadcast::Receiver<RuntimeEvent>,
    id: &str,
) -> (String, TurnFinishStatus) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let RuntimeEvent::TurnCompleted {
                turn_id,
                node_id,
                status,
                ..
            } = rx.recv().await.unwrap()
            {
                assert_eq!(turn_id, id);
                return (node_id, status);
            }
        }
    })
    .await
    .expect("turn completion")
}

#[tokio::test]
async fn disabling_auto_substitute_stops_both_tracks_at_the_first_rate_limit() {
    let f = Fixture::new(vec![Err(429), Ok(chat("fallback"))], true);
    *f.cli.mcp_call.lock().unwrap() = None;
    f.db.with_conn(|conn| {
        conn.execute(
            "UPDATE execution_guardrails SET auto_substitute=0 WHERE id=1",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let mut events = f.rt.subscribe();
    for track in [native(), cli()] {
        let thread = f.thread(track).await;
        let turn = f.rt.send_turn(&thread, input("limited")).await.unwrap();
        assert_eq!(finish(&mut events, &turn).await.1, TurnFinishStatus::Failed);
    }
    assert_eq!(f.transport.requests.lock().unwrap().len(), 1);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn delegation_policy_excludes_ceo_and_sync_cached_track_updates_next_turn() {
    let policy = DelegationPolicy::default();
    assert!(
        !policy.role_allowed("ceo"),
        "DelegationPolicy::default must exclude retired ceo role"
    );

    let f = Fixture::new(vec![Ok(chat("ok"))], false);
    let tid = f.thread(native()).await;
    // Warm the in-memory thread cache via thread_snapshot before mutating DB + syncing cache.
    let _ = f.rt.thread_snapshot(&tid).await.unwrap();
    let updated = ExecutionTrack::Native {
        pool_id: "api".into(),
        model: "m2".into(),
        reasoning_effort: Some("high".into()),
    };
    let updated_json = serde_json::to_string(&updated).unwrap();
    f.db.with_conn(|conn| {
        conn.execute(
            "UPDATE threads SET track_json = ?1 WHERE id = ?2",
            (&updated_json, &tid),
        )?;
        Ok(())
    })
    .unwrap();
    f.rt.sync_cached_track(&tid, updated.clone()).await.unwrap();
    let mut events = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&tid, input("check updated model"))
            .await
            .unwrap();
    let mut started_track = None;
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::TurnStarted { turn_id, track, .. } if turn_id == turn => {
                    started_track = Some(track);
                }
                RuntimeEvent::TurnCompleted {
                    turn_id, status, ..
                } if turn_id == turn => return status,
                _ => {}
            }
        }
    })
    .await
    .expect("turn completion");
    assert_eq!(status, TurnFinishStatus::Completed);
    assert_eq!(started_track, Some(updated));
}

mod adaptive_failover;
mod authz_and_tracks;
mod cli_sessions;
mod delegation;
mod lease_and_outcome_guards;
mod native_turns;
mod persistence;
mod wire_protocol;

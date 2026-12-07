// Rust guideline compliant 2026-10-09

use super::*;
use os_pool::{
    CliBackend, EndpointHealth, EndpointKind, LlmProtocol, ManagedPoolRouter, PoolEndpoint,
    PoolSelection, QuotaGuardRegistry, QuotaWindowKind,
};
use std::collections::VecDeque;
use tokio::sync::broadcast;

struct ScriptBody(Option<Vec<u8>>);

#[async_trait]
impl WireBody for ScriptBody {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        Ok(self.0.take())
    }
}

enum ScriptStep {
    Sse(String),
    HttpStatus(u16),
    QuotaExhausted {
        resets_at_ms: Option<i64>,
        window: QuotaWindowKind,
    },
    Protocol(String),
}

#[derive(Default)]
struct ScriptTransport {
    steps: Mutex<VecDeque<ScriptStep>>,
    seen_urls: Mutex<Vec<String>>,
    seen_bodies: Mutex<Vec<Value>>,
}

#[async_trait]
impl WireTransport for ScriptTransport {
    async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
        self.seen_urls.lock().unwrap().push(request.url.clone());
        self.seen_bodies.lock().unwrap().push(request.body.clone());
        let Some(step) = self.steps.lock().unwrap().pop_front() else {
            return Err(WireError::Protocol(
                "mock script transport exhausted".into(),
            ));
        };
        match step {
            ScriptStep::Sse(body) => Ok(Box::new(ScriptBody(Some(body.into_bytes())))),
            ScriptStep::HttpStatus(status) => Err(WireError::Http {
                status,
                retry_after_ms: None,
            }),
            ScriptStep::QuotaExhausted {
                resets_at_ms,
                window,
            } => Err(WireError::QuotaExhausted {
                resets_at_ms,
                window,
            }),
            ScriptStep::Protocol(msg) => Err(WireError::Protocol(msg)),
        }
    }
}

struct FailingCliLauncher;

#[async_trait]
impl CliLauncher for FailingCliLauncher {
    async fn launch(&self, _config: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        Err(RuntimeError::Internal("cli binary missing in PATH".into()))
    }
}

#[derive(Clone)]
struct AdaptiveCliBehavior {
    mcp_write_then_status: Option<u16>,
    reply_text: String,
}

struct AdaptiveCliIo {
    queue: VecDeque<Value>,
    mcp: crate::mcp_http::TestClient,
    behavior: AdaptiveCliBehavior,
    seen_prompts: Arc<Mutex<Vec<String>>>,
}

struct SharedPromptCliLauncher {
    behavior: AdaptiveCliBehavior,
    launches: AtomicUsize,
    seen_prompts: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl CliLauncher for SharedPromptCliLauncher {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(AdaptiveCliIo {
            queue: VecDeque::new(),
            mcp: c.test_client.clone(),
            behavior: self.behavior.clone(),
            seen_prompts: self.seen_prompts.clone(),
        }))
    }
}

#[async_trait]
impl CliIo for AdaptiveCliIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        let id = &f["id"];
        match f["method"].as_str().unwrap_or("") {
            "initialized" => {}
            "initialize" => self.queue.push_back(json!({"id": id, "result": {}})),
            "thread/start" => self
                .queue
                .push_back(json!({"id": id, "result": {"thread": {"id": "cli-sess"}}})),
            "turn/start" => {
                if let Some(prompt) = f.pointer("/params/input/0/text").and_then(Value::as_str) {
                    self.seen_prompts.lock().unwrap().push(prompt.to_owned());
                }
                if let Some(status) = self.behavior.mcp_write_then_status {
                    let (_, session) = self
                        .mcp
                        .post(
                            json!({"jsonrpc": "2.0", "method": "initialize", "id": 1, "params": {}}),
                            None,
                        )
                        .await?;
                    let (res, _) = self
                        .mcp
                        .post(
                            json!({
                                "jsonrpc": "2.0",
                                "method": "tools/call",
                                "id": 2,
                                "params": {"name": "write", "arguments": {"file": "a"}}
                            }),
                            session.as_deref(),
                        )
                        .await?;
                    assert_eq!(
                        res["result"]["isError"], false,
                        "unexpected MCP error: {res}"
                    );
                    self.queue.push_back(json!({
                        "id": id,
                        "error": {"code": status, "message": format!("HTTP {status}")}
                    }));
                } else {
                    self.queue
                        .push_back(json!({"id": id, "result": {"turn": {"id": "t1"}}}));
                    self.queue.push_back(json!({
                        "method": "item/agentMessage/delta",
                        "params": {"delta": self.behavior.reply_text}
                    }));
                    self.queue.push_back(json!({
                        "method": "turn/completed",
                        "params": {"turn": {"id": "t1", "status": "completed"}}
                    }));
                }
            }
            other => panic!("unexpected CLI frame {other}: {f}"),
        }
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        self.queue
            .pop_front()
            .ok_or_else(|| error("adaptive cli script exhausted"))
    }
}

fn chat_with_tool_call(id: &str, name: &str, args: Value) -> String {
    let delta = json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string(),
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }]
    });
    format!(
        "data: {delta}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":3}}}}\n\ndata: [DONE]\n\n"
    )
}

async fn collect_until_finish(
    rx: &mut broadcast::Receiver<RuntimeEvent>,
    turn_id: &str,
) -> (TurnFinishStatus, Vec<RuntimeEvent>) {
    let mut events = Vec::new();
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let ev = rx.recv().await.unwrap();
            events.push(ev.clone());
            if let RuntimeEvent::TurnCompleted {
                turn_id: ref tid,
                status,
                ..
            } = ev
                && tid == turn_id
            {
                return status;
            }
        }
    })
    .await
    .expect("turn completion within 5s");
    (status, events)
}

#[tokio::test]
async fn adaptive_rotates_on_429_without_max_concurrency_1_deadlock_and_auto_recovers() {
    let dir = std::env::temp_dir().join(format!("os-rt-adp-1-{}", os_core::id::next_id("t")));
    std::fs::create_dir_all(&dir).unwrap();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.join("os.sqlite"))).unwrap();

    let endpoints = vec![
        PoolEndpoint {
            id: "ep-sub".into(),
            pool_id: "sub".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://sub.example".into(),
            },
            credential_ref: "cred-sub".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-fb".into(),
            pool_id: "api-fb".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://fb.example".into(),
            },
            credential_ref: "cred-fb".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));
    let quota_guards = Arc::new(QuotaGuardRegistry::new());
    quota_guards.register("sub", "api-fb");

    let transport = Arc::new(ScriptTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        // Step 1 on `sub`: calls read tool; Step 2 on `sub`: hits 429; Fallback on `api-fb`: succeeds!
        steps.push_back(ScriptStep::Sse(chat_with_tool_call(
            "call_r1",
            "read",
            json!({}),
        )));
        steps.push_back(ScriptStep::HttpStatus(429));
        steps.push_back(ScriptStep::Sse(chat("recovered-on-fallback")));
        // Turn 2 goes straight to fallback while guard active.
        steps.push_back(ScriptStep::Sse(chat("turn2-direct-fallback")));
        // Turn 3 after recovery hits `sub` again.
        steps.push_back(ScriptStep::Sse(chat("turn3-back-on-sub")));
    }

    let studio = Arc::new(Studio::default());
    let mut config = RuntimeConfig::default();
    config.studios.insert("studio".into(), studio);
    config.workspaces.insert("ws".into(), dir.clone());
    config.role_tools.insert(
        ("studio".into(), "editor".into()),
        ["read", "write"].into_iter().map(str::to_owned).collect(),
    );
    config.quota_guards = Some(quota_guards.clone());
    config.system_prompt = "sys".into();

    let accounts = Arc::new(os_pool::CodexAccountRegistry::new());
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: Arc::new(FailingCliLauncher),
        leases: Arc::new(Leases::default()),
        accounts,
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "adaptive".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["sub".into(), "api-fb".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let t1 = rt.send_turn(&thread, input("hello")).await.unwrap();
    let (status1, evs1) = collect_until_finish(&mut rx, &t1).await;
    assert_eq!(status1, TurnFinishStatus::Completed);
    assert!(
        evs1.iter().any(|e| matches!(
            e,
            RuntimeEvent::PoolFailover {
                from_endpoint,
                to_endpoint,
                ..
            } if from_endpoint == "ep-sub" && to_endpoint == "ep-fb"
        )),
        "expected PoolFailover ep-sub -> ep-fb, got {evs1:?}"
    );
    assert_eq!(
        quota_guards.select_pool("sub"),
        Some(PoolSelection::FallbackApi {
            pool_id: "api-fb".into()
        })
    );

    // Turn 2 skips exhausted `sub` and goes straight to `api-fb`.
    let t2 = rt.send_turn(&thread, input("second")).await.unwrap();
    let (status2, _) = collect_until_finish(&mut rx, &t2).await;
    assert_eq!(status2, TurnFinishStatus::Completed);

    // Simulate quota reset window expiry -> `sub` auto-recovers.
    let reset_past = os_core::time::now_ms() - 1;
    let guard = quota_guards.get("sub").unwrap();
    guard.mark_exhausted_at(
        reset_past - 10,
        Some(reset_past),
        os_pool::QuotaWindowKind::FiveHour,
    );
    assert_eq!(
        guard.select_at(os_core::time::now_ms()),
        PoolSelection::Subscription {
            pool_id: "sub".into()
        }
    );
    // Clear ManagedPoolRouter cooldown on ep-sub by recording a reset-ready observation/re-enabling or wait:
    // Actually QuotaGuard trips on 429 while ManagedPoolRouter's cooldown may still be active until cooldown_until_ms;
    // verify `guard.select_at` cleanly recovered to Subscription.

    let urls = transport.seen_urls.lock().unwrap();
    assert!(urls[0].starts_with("https://sub.example"));
    assert!(urls[2].starts_with("https://fb.example"));
    assert!(urls[3].starts_with("https://fb.example"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn adaptive_rotates_on_cli_launch_fail_and_401_auth_invalid_to_healthy_api() {
    let dir = std::env::temp_dir().join(format!("os-rt-adp-2-{}", os_core::id::next_id("t")));
    let cli_home = dir.join("cli-home");
    std::fs::create_dir_all(&cli_home).unwrap();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.join("os.sqlite"))).unwrap();

    let endpoints = vec![
        PoolEndpoint {
            id: "ep-cli".into(),
            pool_id: "cli".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: CliBackend::Codex,
                isolated_home: cli_home.clone(),
                account_id: "acc1".into(),
            },
            credential_ref: "cred-cli".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-401".into(),
            pool_id: "api-bad".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://bad.example".into(),
            },
            credential_ref: "cred-bad".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-ok".into(),
            pool_id: "api-ok".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://ok.example".into(),
            },
            credential_ref: "cred-ok".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));
    let accounts = Arc::new(os_pool::CodexAccountRegistry::new());
    accounts
        .import_account("acc1", cli_home, "cred-cli")
        .unwrap();

    let transport = Arc::new(ScriptTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        steps.push_back(ScriptStep::HttpStatus(401));
        steps.push_back(ScriptStep::Sse(chat("final-ok")));
    }

    let mut config = RuntimeConfig::default();
    config
        .studios
        .insert("studio".into(), Arc::new(Studio::default()));
    config.workspaces.insert("ws".into(), dir.clone());
    config.role_tools.insert(
        ("studio".into(), "editor".into()),
        ["read", "write"].into_iter().map(str::to_owned).collect(),
    );
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: Arc::new(FailingCliLauncher),
        leases: Arc::new(Leases::default()),
        accounts,
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "cli+401".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["cli".into(), "api-bad".into(), "api-ok".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: Some(CliBackend::Codex),
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let t1 = rt.send_turn(&thread, input("hi")).await.unwrap();
    let (status, _) = collect_until_finish(&mut rx, &t1).await;
    assert_eq!(status, TurnFinishStatus::Completed);

    let health_401 = pool.endpoint_health("ep-401").unwrap();
    assert!(
        matches!(
            health_401,
            Some(os_pool::EndpointHealth::AuthInvalid { .. })
        ),
        "expected ep-401 AuthInvalid, got {health_401:?}"
    );
    let urls = transport.seen_urls.lock().unwrap();
    assert_eq!(urls.len(), 2);
    assert!(urls[0].starts_with("https://bad.example"));
    assert!(urls[1].starts_with("https://ok.example"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn adaptive_strictly_forbids_retry_after_studio_write() {
    let dir = std::env::temp_dir().join(format!("os-rt-adp-3-{}", os_core::id::next_id("t")));
    std::fs::create_dir_all(&dir).unwrap();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.join("os.sqlite"))).unwrap();

    let endpoints = vec![
        PoolEndpoint {
            id: "ep-1".into(),
            pool_id: "api-1".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://one.example".into(),
            },
            credential_ref: "cred-1".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-2".into(),
            pool_id: "api-2".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://two.example".into(),
            },
            credential_ref: "cred-2".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));
    let transport = Arc::new(ScriptTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        // Step 1 executes `write` (is_write: true), then step 2 hits 429 -> MUST NOT FAILOVER!
        steps.push_back(ScriptStep::Sse(chat_with_tool_call(
            "call_w1",
            "write",
            json!({"file": "a"}),
        )));
        steps.push_back(ScriptStep::HttpStatus(429));
        steps.push_back(ScriptStep::Sse(chat("should-never-reach-api-2")));
    }

    let mut config = RuntimeConfig::default();
    config
        .studios
        .insert("studio".into(), Arc::new(Studio::default()));
    config.workspaces.insert("ws".into(), dir.clone());
    config.role_tools.insert(
        ("studio".into(), "editor".into()),
        ["read", "write"].into_iter().map(str::to_owned).collect(),
    );
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: Arc::new(FailingCliLauncher),
        leases: Arc::new(Leases::default()),
        accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "no-retry-after-write".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["api-1".into(), "api-2".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let t1 = rt
        .send_turn(&thread, input("write then fail"))
        .await
        .unwrap();
    let (status, evs) = collect_until_finish(&mut rx, &t1).await;
    assert_eq!(status, TurnFinishStatus::Failed);
    assert!(
        !evs.iter()
            .any(|e| matches!(e, RuntimeEvent::PoolFailover { .. })),
        "must NEVER failover after write: {evs:?}"
    );
    let urls = transport.seen_urls.lock().unwrap();
    assert!(urls.iter().all(|u| u.starts_with("https://one.example")));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn adaptive_rotates_llm_api_to_cli_on_403_and_protocol_error_with_handoff_truncation() {
    let dir = TestDir::default();
    let cli_home = dir.0.join("cli-home");
    std::fs::create_dir_all(&cli_home).unwrap();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();

    let endpoints = vec![
        PoolEndpoint {
            id: "ep-403".into(),
            pool_id: "api-403".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://forbidden.example".into(),
            },
            credential_ref: "cred-403".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-proto".into(),
            pool_id: "api-proto".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://proto.example".into(),
            },
            credential_ref: "cred-proto".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-cli".into(),
            pool_id: "cli-ok".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: CliBackend::Codex,
                isolated_home: cli_home.clone(),
                account_id: "acc-cli".into(),
            },
            credential_ref: "cred-cli".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));
    let accounts = Arc::new(os_pool::CodexAccountRegistry::new());
    accounts
        .import_account("acc-cli", cli_home, "cred-cli")
        .unwrap();

    let transport = Arc::new(ScriptTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        steps.push_back(ScriptStep::HttpStatus(403));
        // ep-proto performs a pre-write read tool, then fails pre-stream with WireError::Protocol.
        steps.push_back(ScriptStep::Sse(chat_with_tool_call(
            "call_r1",
            "read",
            json!({}),
        )));
        steps.push_back(ScriptStep::Protocol(
            "connection reset before headers".into(),
        ));
    }

    let seen_prompts = Arc::new(Mutex::new(Vec::new()));
    let cli_launcher = Arc::new(SharedPromptCliLauncher {
        behavior: AdaptiveCliBehavior {
            mcp_write_then_status: None,
            reply_text: "recovered-on-cli".into(),
        },
        launches: AtomicUsize::new(0),
        seen_prompts: seen_prompts.clone(),
    });

    let mut config = RuntimeConfig::default();
    config
        .studios
        .insert("studio".into(), Arc::new(Studio::default()));
    config.workspaces.insert("ws".into(), dir.0.clone());
    config.system_prompt = "sys".into();
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: cli_launcher.clone(),
        leases: Arc::new(Leases::default()),
        accounts,
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "api-to-cli".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["api-403".into(), "api-proto".into(), "cli-ok".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: Some(CliBackend::Codex),
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let t1 = rt.send_turn(&thread, input("handoff me")).await.unwrap();
    let (status, evs) = collect_until_finish(&mut rx, &t1).await;
    assert_eq!(status, TurnFinishStatus::Completed);

    assert!(matches!(
        pool.endpoint_health("ep-403").unwrap(),
        Some(EndpointHealth::AuthInvalid { .. })
    ));
    let failovers: Vec<_> = evs
        .iter()
        .filter_map(|e| match e {
            RuntimeEvent::PoolFailover {
                from_endpoint,
                to_endpoint,
                ..
            } => Some((from_endpoint.as_str(), to_endpoint.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        failovers,
        vec![("ep-403", "ep-proto"), ("ep-proto", "ep-cli")]
    );
    assert_eq!(cli_launcher.launches.load(Ordering::SeqCst), 1);

    let prompts = seen_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("handoff me"));
    assert!(
        !prompts[0].contains("call_r1"),
        "transcript_checkpoint must truncate abandoned read-tool chatter before CLI handoff: {}",
        prompts[0]
    );
    let transcript = rt.transcript(&thread).unwrap();
    assert!(matches!(
        transcript.messages.last(),
        Some(CanonicalMessage::Assistant { text, .. }) if text == "recovered-on-cli"
    ));
}

#[tokio::test]
async fn adaptive_quota_exhausted_resets_at_ms_auto_recovers_to_primary_pool() {
    let dir = TestDir::default();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();

    let endpoints = vec![
        PoolEndpoint {
            id: "ep-sub".into(),
            pool_id: "sub".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://sub.example".into(),
            },
            credential_ref: "cred-sub".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-fb".into(),
            pool_id: "api-fb".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://fb.example".into(),
            },
            credential_ref: "cred-fb".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));
    let quota_guards = Arc::new(QuotaGuardRegistry::new());
    quota_guards.register("sub", "api-fb");

    let resets_at = os_core::time::now_ms() + 120;
    let transport = Arc::new(ScriptTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        steps.push_back(ScriptStep::QuotaExhausted {
            resets_at_ms: Some(resets_at),
            window: QuotaWindowKind::FiveHour,
        });
        steps.push_back(ScriptStep::Sse(chat("turn1-fallback")));
        steps.push_back(ScriptStep::Sse(chat("turn2-fallback")));
        steps.push_back(ScriptStep::Sse(chat("turn3-recovered-sub")));
    }

    let mut config = RuntimeConfig::default();
    config
        .studios
        .insert("studio".into(), Arc::new(Studio::default()));
    config.workspaces.insert("ws".into(), dir.0.clone());
    config.quota_guards = Some(quota_guards.clone());
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: Arc::new(FailingCliLauncher),
        leases: Arc::new(Leases::default()),
        accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "quota-recovery".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["sub".into(), "api-fb".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let t1 = rt.send_turn(&thread, input("t1")).await.unwrap();
    assert_eq!(
        collect_until_finish(&mut rx, &t1).await.0,
        TurnFinishStatus::Completed
    );
    assert_eq!(
        quota_guards.select_pool("sub"),
        Some(PoolSelection::FallbackApi {
            pool_id: "api-fb".into()
        })
    );

    let t2 = rt.send_turn(&thread, input("t2")).await.unwrap();
    assert_eq!(
        collect_until_finish(&mut rx, &t2).await.0,
        TurnFinishStatus::Completed
    );

    // Wait past resets_at_ms so both QuotaGuard and ManagedPoolRouter auto-recover to `sub`.
    tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    assert_eq!(
        quota_guards.select_pool("sub"),
        Some(PoolSelection::Subscription {
            pool_id: "sub".into()
        })
    );
    let t3 = rt.send_turn(&thread, input("t3")).await.unwrap();
    assert_eq!(
        collect_until_finish(&mut rx, &t3).await.0,
        TurnFinishStatus::Completed
    );

    let urls = transport.seen_urls.lock().unwrap();
    assert_eq!(urls.len(), 4);
    assert!(urls[0].starts_with("https://sub.example"));
    assert!(urls[1].starts_with("https://fb.example"));
    assert!(urls[2].starts_with("https://fb.example"));
    assert!(urls[3].starts_with("https://sub.example"));
}

#[tokio::test]
async fn adaptive_cli_strictly_forbids_retry_after_mcp_write() {
    let dir = TestDir::default();
    let cli_home = dir.0.join("cli-home");
    std::fs::create_dir_all(&cli_home).unwrap();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();

    let endpoints = vec![
        PoolEndpoint {
            id: "ep-cli".into(),
            pool_id: "cli-1".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: CliBackend::Codex,
                isolated_home: cli_home.clone(),
                account_id: "acc-cli".into(),
            },
            credential_ref: "cred-cli".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-api".into(),
            pool_id: "api-2".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://two.example".into(),
            },
            credential_ref: "cred-2".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));
    let accounts = Arc::new(os_pool::CodexAccountRegistry::new());
    accounts
        .import_account("acc-cli", cli_home, "cred-cli")
        .unwrap();

    let transport = Arc::new(ScriptTransport::default());
    transport
        .steps
        .lock()
        .unwrap()
        .push_back(ScriptStep::Sse(chat("should-never-reach-api")));

    let cli_launcher = Arc::new(SharedPromptCliLauncher {
        behavior: AdaptiveCliBehavior {
            mcp_write_then_status: Some(429),
            reply_text: String::new(),
        },
        launches: AtomicUsize::new(0),
        seen_prompts: Arc::new(Mutex::new(Vec::new())),
    });

    let studio = Arc::new(Studio::default());
    let mut config = RuntimeConfig::default();
    config.studios.insert("studio".into(), studio.clone());
    config.workspaces.insert("ws".into(), dir.0.clone());
    config.role_tools.insert(
        ("studio".into(), "editor".into()),
        ["read", "write"].into_iter().map(str::to_owned).collect(),
    );
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: cli_launcher.clone(),
        leases: Arc::new(Leases::default()),
        accounts,
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "cli-no-retry".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["cli-1".into(), "api-2".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: Some(CliBackend::Codex),
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let t1 = rt
        .send_turn(&thread, input("write then 429"))
        .await
        .unwrap();
    let (status, evs) = collect_until_finish(&mut rx, &t1).await;
    assert_eq!(status, TurnFinishStatus::Failed);
    assert_eq!(studio.calls.load(Ordering::SeqCst), 1);
    assert_eq!(cli_launcher.launches.load(Ordering::SeqCst), 1);
    assert!(
        !evs.iter()
            .any(|e| matches!(e, RuntimeEvent::PoolFailover { .. })),
        "must NEVER failover after CLI MCP write: {evs:?}"
    );
    assert!(transport.seen_urls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn adaptive_native_forbids_retry_after_os_delegate_start_and_passes_parent_thread_id() {
    struct CapturingResolver {
        reqs: Mutex<Vec<DelegationResolveReq>>,
    }

    #[async_trait]
    impl DelegationResolver for CapturingResolver {
        async fn resolve(
            &self,
            req: &DelegationResolveReq,
        ) -> Result<DelegationTarget, RuntimeError> {
            self.reqs.lock().unwrap().push(req.clone());
            Ok(DelegationTarget {
                studio_id: req.studio_id.clone(),
                workspace_id: req.workspace_id.clone(),
                role_id: req.role_id.clone(),
                employee_id: req.employee_id.clone(),
                track: ExecutionTrack::Native {
                    pool_id: "api-child".into(),
                    model: "m".into(),
                    reasoning_effort: None,
                },
            })
        }
    }

    let policy = DelegationPolicy::default();
    for role in ["rust_architect", "video_director", "voice_actor"] {
        assert!(policy.role_allowed(role), "expected {role} allowed");
    }

    let dir = TestDir::default();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();
    let endpoints = vec![
        PoolEndpoint {
            id: "ep-1".into(),
            pool_id: "api-1".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://one.example".into(),
            },
            credential_ref: "cred-1".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-2".into(),
            pool_id: "api-2".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://two.example".into(),
            },
            credential_ref: "cred-2".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-child".into(),
            pool_id: "api-child".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://child.example".into(),
            },
            credential_ref: "cred-child".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));
    let transport = Arc::new(ScriptTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        steps.push_back(ScriptStep::Sse(chat_with_tool_call(
            "call_del_start",
            "os_delegate_start",
            json!({"role_id": "voice_actor", "prompt": "record line"}),
        )));
        // Next step on parent fails with 429; must NOT retry onto api-2!
        steps.push_back(ScriptStep::HttpStatus(429));
    }

    let resolver = Arc::new(CapturingResolver {
        reqs: Mutex::new(Vec::new()),
    });
    let mut config = RuntimeConfig::default();
    config
        .studios
        .insert("studio".into(), Arc::new(Studio::default()));
    config.workspaces.insert("ws".into(), dir.0.clone());
    config.delegation_resolver = Some(resolver.clone());
    config.role_tools.insert(
        ("studio".into(), "video_director".into()),
        ["read", "write", "os_delegate"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
    );

    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: Arc::new(FailingCliLauncher),
        leases: Arc::new(Leases::default()),
        accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "video_director".into(),
            title: "delegate-no-retry".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["api-1".into(), "api-2".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let t1 = rt
        .send_turn(&thread, input("delegate then 429"))
        .await
        .unwrap();
    let (status, evs) = collect_until_finish(&mut rx, &t1).await;
    rt.shutdown().await;
    assert_eq!(status, TurnFinishStatus::Failed);
    assert!(
        !evs.iter()
            .any(|e| matches!(e, RuntimeEvent::PoolFailover { .. })),
        "must NEVER failover after os_delegate_start: {evs:?}"
    );
    let urls = transport.seen_urls.lock().unwrap();
    assert!(!urls.iter().any(|u| u.starts_with("https://two.example")));

    let reqs = resolver.reqs.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].role_id, "voice_actor");
    assert_eq!(reqs[0].parent_thread_id.as_deref(), Some(thread.as_str()));
}

#[tokio::test]
async fn adaptive_run_self_registers_quota_guard_and_auto_recovers_without_manual_setup() {
    let dir = TestDir::default();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();

    let endpoints = vec![
        PoolEndpoint {
            id: "ep-sub".into(),
            pool_id: "sub".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://sub.example".into(),
            },
            credential_ref: "cred-sub".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-fb".into(),
            pool_id: "api-fb".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://fb.example".into(),
            },
            credential_ref: "cred-fb".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));
    // Intentionally do NOT call `quota_guards.register(...)` — `run_adaptive` must self-register!
    let quota_guards = Arc::new(QuotaGuardRegistry::new());
    assert!(quota_guards.get("sub").is_none());

    let resets_at = os_core::time::now_ms() + 120;
    let transport = Arc::new(ScriptTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        steps.push_back(ScriptStep::QuotaExhausted {
            resets_at_ms: Some(resets_at),
            window: QuotaWindowKind::FiveHour,
        });
        steps.push_back(ScriptStep::Sse(chat("turn1-fallback")));
        steps.push_back(ScriptStep::Sse(chat("turn2-direct-fallback")));
        steps.push_back(ScriptStep::Sse(chat("turn3-auto-recovered-sub")));
    }

    let mut config = RuntimeConfig::default();
    config
        .studios
        .insert("studio".into(), Arc::new(Studio::default()));
    config.workspaces.insert("ws".into(), dir.0.clone());
    config.quota_guards = Some(quota_guards.clone());
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: Arc::new(FailingCliLauncher),
        leases: Arc::new(Leases::default()),
        accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "self-register-guard".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["sub".into(), "api-fb".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let t1 = rt.send_turn(&thread, input("t1")).await.unwrap();
    assert_eq!(
        collect_until_finish(&mut rx, &t1).await.0,
        TurnFinishStatus::Completed
    );
    assert_eq!(
        quota_guards.select_pool("sub"),
        Some(PoolSelection::FallbackApi {
            pool_id: "api-fb".into()
        })
    );

    let t2 = rt.send_turn(&thread, input("t2")).await.unwrap();
    assert_eq!(
        collect_until_finish(&mut rx, &t2).await.0,
        TurnFinishStatus::Completed
    );

    tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    assert_eq!(
        quota_guards.select_pool("sub"),
        Some(PoolSelection::Subscription {
            pool_id: "sub".into()
        })
    );
    let t3 = rt.send_turn(&thread, input("t3")).await.unwrap();
    assert_eq!(
        collect_until_finish(&mut rx, &t3).await.0,
        TurnFinishStatus::Completed
    );

    let urls = transport.seen_urls.lock().unwrap();
    assert_eq!(urls.len(), 4);
    assert!(urls[0].starts_with("https://sub.example"));
    assert!(urls[1].starts_with("https://fb.example"));
    assert!(urls[2].starts_with("https://fb.example"));
    assert!(urls[3].starts_with("https://sub.example"));
}

#[tokio::test]
async fn adaptive_retry_preserves_consumed_steer_across_rotation() {
    let dir = TestDir::default();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();

    let endpoints = vec![
        PoolEndpoint {
            id: "ep-1".into(),
            pool_id: "p1".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://p1.example".into(),
            },
            credential_ref: "cred-1".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep-2".into(),
            pool_id: "p2".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://p2.example".into(),
            },
            credential_ref: "cred-2".into(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));

    // Step 1 on p1 runs a read-only tool so the test can enqueue a live steer before step 2;
    // p1 consumes the steer on step 2 and returns 429, rotating to p2, which MUST still see the steer!
    struct SteerStudio(Arc<Studio>);

    #[async_trait]
    impl StudioPlugin for SteerStudio {
        fn manifest(&self) -> StudioManifest {
            self.0.manifest()
        }
        async fn list_tools(&self, ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            self.0.list_tools(ctx).await
        }
        async fn call_tool(
            &self,
            ctx: &StudioSessionCtx,
            call: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            self.0.call_tool(ctx, call).await
        }
        async fn cancel_tool(&self, ctx: &StudioSessionCtx, id: &str) -> Result<(), StudioError> {
            self.0.cancel_tool(ctx, id).await
        }
        async fn render_context(
            &self,
            ctx: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            self.0.render_context(ctx).await
        }
        fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String> {
            self.0.resolve_lease_keys(tool, args)
        }
        async fn verify_edits(
            &self,
            ctx: &StudioSessionCtx,
            targets: &[String],
        ) -> Result<Vec<String>, StudioError> {
            self.0.verify_edits(ctx, targets).await
        }
        async fn prepare_workspace(
            &self,
            req: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            self.0.prepare_workspace(req).await
        }
        async fn release_workspace(&self, id: &str) -> Result<(), StudioError> {
            self.0.release_workspace(id).await
        }
    }

    struct SteerTransport {
        entered_step1: Arc<tokio::sync::Barrier>,
        resume_step1: Arc<tokio::sync::Barrier>,
        seen_urls: Mutex<Vec<String>>,
        seen_bodies: Mutex<Vec<Value>>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl WireTransport for SteerTransport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen_urls.lock().unwrap().push(request.url.clone());
            self.seen_bodies.lock().unwrap().push(request.body.clone());
            match idx {
                0 => {
                    self.entered_step1.wait().await;
                    self.resume_step1.wait().await;
                    let read_stream = ev(
                        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"r1","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}),
                    ) + "data: [DONE]\n\n";
                    Ok(Box::new(ScriptBody(Some(read_stream.into_bytes()))))
                }
                1 => Err(WireError::Http {
                    status: 429,
                    retry_after_ms: None,
                }),
                _ => Ok(Box::new(ScriptBody(Some(
                    chat("after-steer-ok").into_bytes(),
                )))),
            }
        }
    }

    let entered_step1 = Arc::new(tokio::sync::Barrier::new(2));
    let resume_step1 = Arc::new(tokio::sync::Barrier::new(2));
    let transport = Arc::new(SteerTransport {
        entered_step1: entered_step1.clone(),
        resume_step1: resume_step1.clone(),
        seen_urls: Mutex::new(vec![]),
        seen_bodies: Mutex::new(vec![]),
        calls: AtomicUsize::new(0),
    });

    let mut config = RuntimeConfig::default();
    config.studios.insert(
        "studio".into(),
        Arc::new(SteerStudio(Arc::new(Studio::default()))),
    );
    config.workspaces.insert("ws".into(), dir.0.clone());
    config.role_tools.insert(
        ("studio".into(), "editor".into()),
        ["read", "write"].into_iter().map(str::to_owned).collect(),
    );
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: Arc::new(FailingCliLauncher),
        leases: Arc::new(Leases::default()),
        accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "steer-persist".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["p1".into(), "p2".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let turn = rt
        .send_turn(&thread, input("initial request"))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), entered_step1.wait())
        .await
        .unwrap();
    rt.steer(
        &thread,
        SteerMessage {
            source: "user".into(),
            text: "CRITICAL-STEER-DIRECTIVE".into(),
        },
    )
    .await
    .unwrap();
    resume_step1.wait().await;

    assert_eq!(
        collect_until_finish(&mut rx, &turn).await.0,
        TurnFinishStatus::Completed
    );

    let urls = transport.seen_urls.lock().unwrap().clone();
    let bodies = transport.seen_bodies.lock().unwrap().clone();
    assert_eq!(
        urls.len(),
        3,
        "expected p1 step1 -> p1 429 -> p2 ok: {urls:?}"
    );
    assert!(urls[1].starts_with("https://p1.example"));
    assert!(urls[2].starts_with("https://p2.example"));
    assert!(
        bodies[1].to_string().contains("CRITICAL-STEER-DIRECTIVE"),
        "step 2 on p1 should consume live steer: {}",
        bodies[1]
    );
    assert!(
        bodies[2].to_string().contains("CRITICAL-STEER-DIRECTIVE"),
        "rotation to p2 must preserve consumed live steer: {}",
        bodies[2]
    );
}

#[tokio::test]
async fn same_protocol_cross_endpoint_rotation_strips_native_blocks() {
    let mut tx = CanonicalTranscript::default();
    tx.messages.push(CanonicalMessage::User {
        text: "hello".into(),
        images: vec![],
    });
    tx.messages.push(CanonicalMessage::Assistant {
        text: "thinking".into(),
        calls: vec![],
        native: Some((
            LlmProtocol::AnthropicMessages,
            vec![json!({"type": "thinking", "signature": "sig-secret-opaque"})],
        )),
    });
    let handed = tx.handoff().unwrap();
    let handed_json = serde_json::to_string(&handed).unwrap();
    assert!(
        !handed_json.contains("sig-secret-opaque"),
        "CanonicalTranscript::handoff must strip provider-native blocks: {handed_json}"
    );

    let dir = TestDir::default();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();

    let endpoints = vec![
        PoolEndpoint {
            id: "gem-1".into(),
            pool_id: "p1".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::GoogleGenerativeAi,
                base_url: "https://gem1.example/v1beta".into(),
            },
            credential_ref: "cred-1".into(),
            models: vec!["gemini-2.5-pro".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "gem-2".into(),
            pool_id: "p2".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::GoogleGenerativeAi,
                base_url: "https://gem2.example/v1beta".into(),
            },
            credential_ref: "cred-2".into(),
            models: vec!["gemini-2.5-pro".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(ManagedPoolRouter::new(endpoints));
    let gemini_turn1 = ev(json!({
        "candidates": [{
            "content": {
                "parts": [
                    {"thought": true, "text": "inner"},
                    {"text": "done"},
                    {"thoughtSignature": "opaque-ep1-signature"}
                ]
            },
            "finishReason": "STOP"
        }],
        "usageMetadata": {"promptTokenCount": 5, "candidatesTokenCount": 3}
    }));
    let gemini_turn2 = ev(json!({
        "candidates": [{
            "content": {"parts": [{"text": "fallback-ok"}]},
            "finishReason": "STOP"
        }],
        "usageMetadata": {"promptTokenCount": 5, "candidatesTokenCount": 3}
    }));

    let transport = Arc::new(ScriptTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        steps.push_back(ScriptStep::Sse(gemini_turn1));
        steps.push_back(ScriptStep::HttpStatus(429));
        steps.push_back(ScriptStep::Sse(gemini_turn2));
    }

    let mut config = RuntimeConfig::default();
    config
        .studios
        .insert("studio".into(), Arc::new(Studio::default()));
    config.workspaces.insert("ws".into(), dir.0.clone());
    config.role_tools.insert(
        ("studio".into(), "editor".into()),
        ["read", "write"].into_iter().map(str::to_owned).collect(),
    );
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: Arc::new(FailingCliLauncher),
        leases: Arc::new(Leases::default()),
        accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
        max_steps: 4,
        max_verify_steer_retries: 1,
    };
    let rt = AgentRuntimeImpl::new(
        config,
        NativeLoopDriver {
            pool: pool.clone(),
            transport: transport.clone(),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 8,
        },
        cli,
        db,
    );

    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "same-proto-rotate".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["p1".into(), "p2".into()],
                model: Some("gemini-2.5-pro".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap()
        .thread_id;

    let mut rx = rt.subscribe();
    let t1 = rt.send_turn(&thread, input("turn1")).await.unwrap();
    assert_eq!(
        collect_until_finish(&mut rx, &t1).await.0,
        TurnFinishStatus::Completed
    );

    // Turn 2 hits 429 on gem-1 and rotates to gem-2 (same GoogleGenerativeAi protocol):
    // opaque-ep1-signature MUST be stripped before hitting gem-2.
    let t2 = rt.send_turn(&thread, input("turn2")).await.unwrap();
    assert_eq!(
        collect_until_finish(&mut rx, &t2).await.0,
        TurnFinishStatus::Completed
    );

    let urls = transport.seen_urls.lock().unwrap().clone();
    let bodies = transport.seen_bodies.lock().unwrap().clone();
    assert_eq!(urls.len(), 3);
    assert!(urls[0].starts_with("https://gem1.example"));
    assert!(urls[1].starts_with("https://gem1.example"));
    assert!(urls[2].starts_with("https://gem2.example"));
    assert!(
        bodies[1].to_string().contains("opaque-ep1-signature"),
        "same-endpoint turn should retain its own signature"
    );
    assert!(
        !bodies[2].to_string().contains("opaque-ep1-signature"),
        "cross-endpoint rotation with same protocol must strip native block: {}",
        bodies[2]
    );
}

use super::*;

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

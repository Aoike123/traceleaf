use super::*;

#[tokio::test]
async fn agy_requires_isolated_home_and_custom_acp_runs_host_auth_with_permission_gating() {
    // `agy` with HostAuth must be rejected before launching any child process.
    {
        let dir = TestDir::default();
        let endpoint = PoolEndpoint {
            id: "cli:agy-host".into(),
            pool_id: "pool_cli_agy".into(),
            endpoint_kind: EndpointKind::CliDriver {
                driver_id: "agy".into(),
                protocol: os_pool::CliProtocol::Acp,
                command: "agy".into(),
                args: vec!["acp".into(), "--stdio".into()],
                auth_mode: os_pool::CliAuthMode::HostAuth,
                isolated_home: None,
                account_id: None,
                api_key_env: None,
                base_url: None,
                api_protocol: None,
                extra_env: Default::default(),
                sandbox_args: vec!["--sandbox".into()],
            },
            credential_ref: String::new(),
            models: vec![],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        };
        let pool_router = Arc::new(DriverPoolRouter {
            endpoint,
            secret: None,
        });
        let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();
        let mut cfg = RuntimeConfig::default();
        cfg.studios
            .insert("studio".into(), Arc::new(Studio::default()));
        cfg.workspaces.insert("ws".into(), std::env::temp_dir());
        let rt = AgentRuntimeImpl::new(
            cfg,
            NativeLoopDriver {
                pool: pool_router.clone(),
                transport: Arc::new(MockTransport::default()),
                telemetry: Arc::new(Store::default()),
                estimator: Arc::new(ByteEstimator {
                    context_window: 10_000,
                }),
                max_steps: 4,
            },
            CliOrchestrator {
                pool: pool_router,
                launcher: Arc::new(AcpHostAuthMock {
                    frames: Arc::new(Mutex::new(Vec::new())),
                    permission_replies: Arc::new(Mutex::new(Vec::new())),
                    saw_host_auth_mode: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                }),
                leases: Arc::new(Leases::default()),
                accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
                max_steps: 8,
                max_verify_steer_retries: 1,
            },
            db,
        );
        let thread = rt
            .create_thread(CreateThreadSpec {
                workspace_id: "ws".into(),
                studio_id: "studio".into(),
                role_id: "editor".into(),
                title: "agy host auth reject".into(),
                track: ExecutionTrack::ExternalCli {
                    backend: CliBackend::Agy,
                    pool_id: "pool_cli_agy".into(),
                    model: None,
                    reasoning_effort: None,
                },
                employee_id: None,
                parent_thread_id: None,
                combo_hub_id: None,
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
            .unwrap();
        let mut rx = rt.subscribe();
        let turn = rt
            .send_turn(&thread.thread_id, input("hello agy"))
            .await
            .unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
        let err = rt.turn_error(&thread.thread_id, &turn).unwrap().unwrap();
        assert!(
            err.contains("isolated_home") || err.contains("host_auth"),
            "expected HostAuth rejection for agy, got: {err}"
        );
    }

    // `agy` runs cleanly under IsolatedHome, and `claude-acp` custom driver runs with HostAuth.
    let iso_dir = TestDir::default();
    let agy_iso_home = iso_dir.0.join("agy-iso-home");
    std::fs::create_dir_all(&agy_iso_home).unwrap();
    for (
        backend,
        driver_id,
        cmd,
        pool_id,
        auth_mode,
        isolated_home,
        account_id,
        expect_host_auth,
    ) in [
        (
            CliBackend::Agy,
            "agy",
            "agy",
            "pool_cli_agy",
            os_pool::CliAuthMode::IsolatedHome,
            Some(agy_iso_home.clone()),
            Some("agy-acc".to_owned()),
            false,
        ),
        (
            CliBackend::Custom("claude-acp".into()),
            "claude-acp",
            "claude-code-acp",
            "pool_cli_claude",
            os_pool::CliAuthMode::HostAuth,
            None,
            None,
            true,
        ),
    ] {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let permission_replies = Arc::new(Mutex::new(Vec::new()));
        let saw_host_auth_mode = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mock = Arc::new(AcpHostAuthMock {
            frames: frames.clone(),
            permission_replies: permission_replies.clone(),
            saw_host_auth_mode: saw_host_auth_mode.clone(),
        });
        let accounts = os_pool::CodexAccountRegistry::new();
        if let Some(ref iso) = isolated_home
            && let Some(ref acc_id) = account_id
        {
            accounts.import_account(acc_id, iso, acc_id).unwrap();
        }
        let endpoint = PoolEndpoint {
            id: format!("cli:{driver_id}"),
            pool_id: pool_id.into(),
            endpoint_kind: EndpointKind::CliDriver {
                driver_id: driver_id.into(),
                protocol: os_pool::CliProtocol::Acp,
                command: cmd.into(),
                args: vec!["acp".into(), "--stdio".into()],
                auth_mode,
                isolated_home,
                account_id,
                api_key_env: None,
                base_url: None,
                api_protocol: None,
                extra_env: Default::default(),
                sandbox_args: vec!["--sandbox".into()],
            },
            credential_ref: String::new(),
            models: vec![],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        };
        let pool_router = Arc::new(DriverPoolRouter {
            endpoint,
            secret: None,
        });
        let dir = TestDir::default();
        let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();
        let mut cfg = RuntimeConfig::default();
        cfg.studios
            .insert("studio".into(), Arc::new(Studio::default()));
        cfg.workspaces.insert("ws".into(), std::env::temp_dir());
        let rt = AgentRuntimeImpl::new(
            cfg,
            NativeLoopDriver {
                pool: pool_router.clone(),
                transport: Arc::new(MockTransport::default()),
                telemetry: Arc::new(Store::default()),
                estimator: Arc::new(ByteEstimator {
                    context_window: 10_000,
                }),
                max_steps: 4,
            },
            CliOrchestrator {
                pool: pool_router,
                launcher: mock,
                leases: Arc::new(Leases::default()),
                accounts: Arc::new(accounts),
                max_steps: 8,
                max_verify_steer_retries: 1,
            },
            db,
        );
        let thread = rt
            .create_thread(CreateThreadSpec {
                workspace_id: "ws".into(),
                studio_id: "studio".into(),
                role_id: "editor".into(),
                title: "acp test".into(),
                track: ExecutionTrack::ExternalCli {
                    backend,
                    pool_id: pool_id.into(),
                    model: None,
                    reasoning_effort: None,
                },
                employee_id: None,
                parent_thread_id: None,
                combo_hub_id: None,
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
            .unwrap();
        let mut rx = rt.subscribe();
        let turn = rt
            .send_turn(&thread.thread_id, input("hello acp"))
            .await
            .unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
        assert_eq!(saw_host_auth_mode.load(Ordering::SeqCst), expect_host_auth);
        let sent = frames.lock().unwrap();
        assert_eq!(
            sent.iter().any(|m| m["method"] == "authenticate"),
            !expect_host_auth
        );
        let replies = permission_replies.lock().unwrap();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["result"]["outcome"]["optionId"], "allow-1");
        assert_eq!(replies[1]["result"]["outcome"]["optionId"], "reject-2");
    }
}
#[tokio::test]
async fn dsh_headless_json_driver_isolates_and_redacts_api_secret() {
    let dir = TestDir::default();
    let iso_home = dir.0.join("dsh-isolated");
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let saw_api_secret = Arc::new(Mutex::new(None));
    let secret_str = "sk-dsh-secret-0123456789";
    let endpoint = PoolEndpoint {
        id: "cli:dsh".into(),
        pool_id: "pool_cli_dsh".into(),
        endpoint_kind: EndpointKind::CliDriver {
            driver_id: "dsh".into(),
            protocol: os_pool::CliProtocol::DshHeadlessJson,
            command: "dsh".into(),
            args: vec!["--profile".into(), "headless".into(), "--json".into()],
            auth_mode: os_pool::CliAuthMode::ApiKeyIsolated,
            isolated_home: Some(iso_home.clone()),
            account_id: Some("ds-main".into()),
            api_key_env: Some("MERIDIAN_DSH_API_KEY".into()),
            base_url: Some("https://api.deepseek.com/v1".into()),
            api_protocol: Some(LlmProtocol::OpenaiCompletions),
            extra_env: Default::default(),
            sandbox_args: vec![],
        },
        credential_ref: "vault:dsh".into(),
        models: vec!["deepseek-chat".into()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    };
    let pool_router = Arc::new(DriverPoolRouter {
        endpoint,
        secret: Some(secret_str.into()),
    });
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();
    let mut cfg = RuntimeConfig::default();
    cfg.studios
        .insert("studio".into(), Arc::new(Studio::default()));
    cfg.workspaces.insert("ws".into(), std::env::temp_dir());
    let rt = AgentRuntimeImpl::new(
        cfg,
        NativeLoopDriver {
            pool: pool_router.clone(),
            transport: Arc::new(MockTransport::default()),
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 4,
        },
        CliOrchestrator {
            pool: pool_router,
            launcher: Arc::new(DshHeadlessMock {
                prompts: prompts.clone(),
                saw_api_secret: saw_api_secret.clone(),
            }),
            leases: Arc::new(Leases::default()),
            accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
            max_steps: 8,
            max_verify_steer_retries: 1,
        },
        db,
    );
    let thread = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "dsh test".into(),
            track: ExecutionTrack::ExternalCli {
                backend: CliBackend::Dsh,
                pool_id: "pool_cli_dsh".into(),
                model: Some("deepseek-chat".into()),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let mut rx = rt.subscribe();
    let _turn = rt
        .send_turn(&thread.thread_id, input("hello dsh"))
        .await
        .unwrap();
    let mut output = String::new();
    loop {
        let ev = rx.recv().await.unwrap();
        assert!(!serde_json::to_string(&ev).unwrap().contains(secret_str));
        match ev {
            RuntimeEvent::StreamDelta {
                channel: DeltaChannel::Text,
                text,
                ..
            } => output.push_str(&text),
            RuntimeEvent::TurnCompleted { status, .. } => {
                assert_eq!(status, TurnFinishStatus::Completed);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(output, "dsh reply with ****");
    assert_eq!(saw_api_secret.lock().unwrap().as_deref(), Some(secret_str));
    assert!(iso_home.is_dir());
    assert_eq!(prompts.lock().unwrap().len(), 1);
}
#[tokio::test]
#[ignore = "requires host agy.exe installed locally"]
async fn live_agy_acp_initialize_handshake() {
    let dir = TestDir::default();
    let gate = Arc::new(tokio::sync::Mutex::new(
        ScopedMcpGate::new(
            ScopedMcpGateConfig {
                session_token: "live-smoke-token".into(),
                thread_id: "thread".into(),
                studio_id: "studio".into(),
                workspace_id: "ws".into(),
                max_verify_steer_retries: 1,
            },
            ctx(),
            Arc::new(Studio::default()),
            Arc::new(Leases::default()),
            None,
            broadcast::channel(16).0,
            "turn-smoke".into(),
            4,
        )
        .unwrap(),
    ));
    let server = crate::mcp_http::McpServer::start(
        gate,
        "live-smoke-token".into(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let driver = os_pool::builtin_cli_presets()
        .into_iter()
        .find(|p| p.driver_id == "agy")
        .expect("agy preset");
    let resolved = os_pool::ResolvedCliDriver {
        driver_id: driver.driver_id,
        protocol: driver.protocol,
        command: driver.command,
        args: driver.args,
        auth_mode: os_pool::CliAuthMode::IsolatedHome,
        isolated_home: Some(dir.0.join("agy-iso-home")),
        account_id: None,
        api_key_env: None,
        base_url: None,
        api_protocol: None,
        extra_env: driver.extra_env,
        sandbox_args: driver.sandbox_args,
    };
    let launch = CliLaunch {
        test_client: server.test_client.clone(),
        backend: CliBackend::Agy,
        driver: resolved,
        home: dir.0.join("unused"),
        account_id: "host".into(),
        accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
        cwd: std::env::current_dir().unwrap(),
        model: None,
        gate_url: server.url.clone(),
        session_token: "live-smoke-token".into(),
        api_secret: None,
        resume_session_id: None,
        guardrails: TurnGuardrails::load(&os_db::OsDb::open_in_memory().unwrap())
            .await
            .unwrap(),
    };
    let mut io = crate::cli_orchestrator::ProcessCliLauncher
        .launch(&launch)
        .await
        .unwrap();
    io.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {},
            "clientInfo": { "name": "meridian-smoke", "version": "1" }
        }
    }))
    .await
    .unwrap();
    let init_resp = tokio::time::timeout(std::time::Duration::from_secs(10), io.recv())
        .await
        .expect("agy initialize timeout")
        .unwrap();
    assert_eq!(init_resp["id"], 1);
    assert_eq!(init_resp["result"]["protocolVersion"], 1);
    assert!(
        init_resp["result"]["agentInfo"]["name"]
            .as_str()
            .is_some_and(|s| s.contains("Antigravity"))
    );

    io.send(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "session/new",
        "params": {
            "cwd": launch.cwd,
            "mcpServers": [{
                "type": "http",
                "name": "studio",
                "url": server.url,
                "headers": [{ "name": "Authorization", "value": "Bearer live-smoke-token" }]
            }]
        }
    }))
    .await
    .unwrap();
    let sess_resp = tokio::time::timeout(std::time::Duration::from_secs(10), io.recv())
        .await
        .expect("agy session/new timeout")
        .unwrap();
    assert_eq!(sess_resp["id"], 2);
    assert!(
        sess_resp["result"]["sessionId"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "unexpected session/new response: {sess_resp}"
    );
    let _ = server.close().await;
}

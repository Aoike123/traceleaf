use super::*;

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

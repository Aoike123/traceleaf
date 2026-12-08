use super::*;

#[tokio::test]
async fn codex_verify_steer_preserves_turn_id_for_subsequent_interrupt() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let steer_sent = Arc::new(tokio::sync::Notify::new());
    let launcher = Arc::new(VerifySteerContinueMock {
        frames: frames.clone(),
        steer_sent: steer_sent.clone(),
    });
    let f = Fixture::configured(vec![], false, |_, cli_orch, _| {
        cli_orch.launcher = launcher;
    });
    f.studio.fail_verify.store(1, Ordering::SeqCst);

    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let notified = steer_sent.notified();
    let turn = f.rt.send_turn(&tid, input("edit")).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), notified)
        .await
        .expect("verify steer sent");

    // Yield once so VerifyReply { ok: true } is processed before cancel fires.
    tokio::task::yield_now().await;
    f.rt.cancel(&tid).await.unwrap();
    let (_, status) = finish(&mut rx, &turn).await;
    assert_eq!(status, TurnFinishStatus::Cancelled);

    let sent = frames.lock().unwrap();
    let interrupt = sent
        .iter()
        .find(|m| m["method"] == "turn/interrupt")
        .expect("expected turn/interrupt frame");
    assert_eq!(interrupt["params"]["threadId"], "session");
    assert_eq!(interrupt["params"]["turnId"], "turn-active-1");
}
#[tokio::test]
async fn cli_session_panic_closes_mcp_releases_leases_and_redacts_secret() {
    struct PanickingCliLauncher {
        panic_first: std::sync::atomic::AtomicBool,
    }
    struct FollowupCliIo {
        queue: VecDeque<Value>,
    }
    #[async_trait]
    impl CliIo for FollowupCliIo {
        async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
            let id = &f["id"];
            match f["method"].as_str().unwrap() {
                "initialize" => self.queue.push_back(json!({"id": id, "result": {}})),
                "initialized" => {}
                "thread/start" => self
                    .queue
                    .push_back(json!({"id": id, "result": {"thread": {"id": "sess-ok"}}})),
                "turn/start" => {
                    self.queue
                        .push_back(json!({"id": id, "result": {"turn": {"id": "turn-ok"}}}));
                    self.queue.push_back(json!({
                        "method": "item/agentMessage/delta",
                        "params": {"delta": "recovered"}
                    }));
                    self.queue.push_back(json!({
                        "method": "turn/completed",
                        "params": {"turn": {"id": "turn-ok", "status": "completed"}}
                    }));
                }
                other => panic!("unexpected frame {other}"),
            }
            Ok(())
        }
        async fn recv(&mut self) -> Result<Value, RuntimeError> {
            self.queue.pop_front().ok_or_else(|| error("eof"))
        }
    }
    #[async_trait]
    impl CliLauncher for PanickingCliLauncher {
        async fn launch(&self, _: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
            if self.panic_first.swap(false, Ordering::SeqCst) {
                panic!("cli launch exploded with super-secret-key");
            }
            Ok(Box::new(FollowupCliIo {
                queue: VecDeque::new(),
            }))
        }
    }

    let leases = Arc::new(Leases::default());
    let f = Fixture::configured(vec![], false, |cfg, cli_orch, _| {
        cfg.redaction_secrets
            .push(zeroize::Zeroizing::new("super-secret-key".into()));
        cli_orch.launcher = Arc::new(PanickingCliLauncher {
            panic_first: std::sync::atomic::AtomicBool::new(true),
        });
        cli_orch.leases = leases.clone();
    });

    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let failed = f.rt.send_turn(&tid, input("first")).await.unwrap();
    let queued = f.rt.enqueue_followup(&tid, input("second")).await.unwrap();

    assert_eq!(finish(&mut rx, &failed).await.1, TurnFinishStatus::Failed);
    let err = f.rt.turn_error(&tid, &failed).unwrap().unwrap();
    assert!(err.contains("panicked"), "unexpected err: {err}");
    assert!(!err.contains("super-secret-key"), "secret leaked: {err}");
    assert!(leases.held.lock().unwrap().is_empty());

    assert_eq!(
        finish(&mut rx, &queued).await.1,
        TurnFinishStatus::Completed
    );
    assert!(
        f.rt.transcript(&tid)
            .unwrap()
            .messages
            .iter()
            .any(|m| matches!(m, CanonicalMessage::Assistant { text, .. } if text == "recovered"))
    );
}
#[tokio::test]
async fn cli_claim_miss_does_not_exclude_prior_healthy_api_endpoint() {
    struct AdaptiveClaimMissPool {
        cli_ep: PoolEndpoint,
        api_ep: PoolEndpoint,
        seen_exclusions: Arc<Mutex<Vec<HashSet<String>>>>,
    }

    #[async_trait::async_trait]
    impl PoolRouter for AdaptiveClaimMissPool {
        async fn acquire(
            &self,
            req: PoolAcquireRequest,
            _cancel: CancellationToken,
        ) -> Result<os_pool::PoolLease, os_pool::PoolError> {
            self.seen_exclusions
                .lock()
                .unwrap()
                .push(req.exclude_endpoint_ids.clone());
            if req.pool_id == self.cli_ep.pool_id {
                return Err(os_pool::PoolError::NoHealthyEndpoint(
                    "cli claim miss".into(),
                ));
            }
            let permit = Arc::new(Semaphore::new(2)).acquire_owned().await.unwrap();
            Ok(os_pool::PoolLease::new(
                self.api_ep.clone(),
                Some(zeroize::Zeroizing::new("secret".into())),
                permit,
            ))
        }
        fn report(&self, _: &str, _: os_pool::EndpointOutcome) {}
        fn report_for_lease(&self, _: &os_pool::PoolLease, _: os_pool::EndpointOutcome) {}
        async fn resolve_adaptive_candidate_for_thread_async(
            &self,
            _pool_chain: &[String],
            _quota_guards: Option<&os_pool::QuotaGuardRegistry>,
            _model: Option<&str>,
            excluded: &HashSet<String>,
            _preferred_cli_backend: Option<&os_pool::CliBackend>,
            _budget_check: Option<&(dyn for<'a> Fn(&'a str) -> bool + Send + Sync)>,
            _thread_id: Option<&str>,
            _vision: bool,
        ) -> Result<os_pool::AdaptiveCandidate, os_pool::PoolError> {
            self.seen_exclusions.lock().unwrap().push(excluded.clone());
            if !excluded.contains(&self.cli_ep.id) {
                return Ok(os_pool::AdaptiveCandidate {
                    pool_id: self.cli_ep.pool_id.clone(),
                    endpoint_id: self.cli_ep.id.clone(),
                    endpoint_kind: self.cli_ep.endpoint_kind.clone(),
                });
            }
            if !excluded.contains(&self.api_ep.id) {
                return Ok(os_pool::AdaptiveCandidate {
                    pool_id: self.api_ep.pool_id.clone(),
                    endpoint_id: self.api_ep.id.clone(),
                    endpoint_kind: self.api_ep.endpoint_kind.clone(),
                });
            }
            Err(os_pool::PoolError::NoHealthyEndpoint("all excluded".into()))
        }
    }

    let dir = TestDir::default();
    let seen_exclusions = Arc::new(Mutex::new(Vec::new()));
    let pool = Arc::new(AdaptiveClaimMissPool {
        cli_ep: PoolEndpoint {
            id: "cli-ep-1".into(),
            pool_id: "pool-cli".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: CliBackend::Codex,
                isolated_home: dir.0.join("cli-home"),
                account_id: "a1".into(),
            },
            credential_ref: String::new(),
            models: vec![],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        api_ep: PoolEndpoint {
            id: "api-ep-1".into(),
            pool_id: "pool-api".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://api.example/v1".into(),
            },
            credential_ref: "v".into(),
            models: vec!["gpt-5.4".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
        seen_exclusions: seen_exclusions.clone(),
    });
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();
    let mut cfg = RuntimeConfig::default();
    cfg.studios
        .insert("studio".into(), Arc::new(Studio::default()));
    cfg.workspaces.insert("ws".into(), std::env::temp_dir());
    let transport = Arc::new(MockTransport::default());
    transport
        .responses
        .lock()
        .unwrap()
        .push_back(Ok(chat("recovered via api-ep-1")));
    let rt = AgentRuntimeImpl::new(
        cfg,
        NativeLoopDriver {
            pool: pool.clone(),
            transport,
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 4,
        },
        CliOrchestrator {
            pool,
            launcher: Arc::new(MockCli::default()),
            leases: Arc::new(Leases::default()),
            accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
            max_steps: 4,
            max_verify_steer_retries: 1,
        },
        db,
    );
    let tid = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "claim miss test".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["pool-cli".into(), "pool-api".into()],
                model: Some("gpt-5.4".into()),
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
    let turn = rt.send_turn(&tid, input("hello")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let snaps = seen_exclusions.lock().unwrap();
    assert!(
        !snaps.iter().any(|s| s.contains("api-ep-1")),
        "CLI claim miss must never mark api-ep-1 excluded: {snaps:?}"
    );
    assert!(
        snaps.iter().any(|s| s.contains("cli-ep-1")),
        "rejected cli-ep-1 must be excluded on rotation: {snaps:?}"
    );
}
#[tokio::test]
async fn verify_completed_releases_gate_lock_and_detects_concurrent_mutation() {
    struct BlockingVerifyStudio {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait::async_trait]
    impl StudioPlugin for BlockingVerifyStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "Studio".into(),
                icon: String::new(),
                concurrency_mode: os_studio_sdk::ConcurrencyMode::ResourceLease,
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
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec![]
        }
        async fn verify_edits(
            &self,
            _: &StudioSessionCtx,
            _: &[String],
        ) -> Result<Vec<String>, StudioError> {
            self.entered.notify_one();
            self.release.notified().await;
            Ok(vec![])
        }
        async fn prepare_workspace(
            &self,
            _: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Mutex::new(
        ScopedMcpGate::new(
            ScopedMcpGateConfig {
                session_token: "tok".into(),
                thread_id: "thread".into(),
                studio_id: "studio".into(),
                workspace_id: "ws".into(),
                max_verify_steer_retries: 1,
            },
            ctx(),
            Arc::new(BlockingVerifyStudio {
                entered: entered.clone(),
                release: release.clone(),
            }),
            Arc::new(Leases::default()),
            None,
            broadcast::channel(8).0,
            "turn-v".into(),
            4,
        )
        .unwrap(),
    ));

    let snap = {
        let g = gate.lock().await;
        g.begin_verify().unwrap()
    };
    let verify_task = tokio::spawn(async move {
        snap.studio
            .verify_edits(&snap.ctx, &snap.targets)
            .await
            .unwrap()
    });
    entered.notified().await;

    // Gate lock MUST remain unheld while verify_edits runs, and any generation change rejects commit.
    let mut g = tokio::time::timeout(std::time::Duration::from_millis(200), gate.lock())
        .await
        .expect("verify_edits must not hold gate mutex");
    g.authenticate("tok").unwrap();
    assert!(g.commit_verify(snap.generation, vec![]).is_ok());
    // Concurrent mutation advances verify_generation while verify_edits runs lock-free.
    g.user("concurrent mutation");
    assert!(matches!(
        g.commit_verify(snap.generation, vec![]),
        Err(RuntimeError::Conflict(_))
    ));
    drop(g);
    release.notify_waiters();
    assert!(verify_task.await.unwrap().is_empty());
}
#[tokio::test]
async fn shutdown_with_timeout_bounds_hung_turn() {
    let dir = TestDir::default();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();
    let pool = Arc::new(Router::default());
    let mut cfg = RuntimeConfig::default();
    let hung_studio = Arc::new(Studio::default());
    hung_studio.block_tool.store(true, Ordering::SeqCst);
    cfg.studios.insert("studio".into(), hung_studio);
    cfg.workspaces.insert("ws".into(), std::env::temp_dir());
    cfg.role_tools.insert(
        ("studio".into(), "editor".into()),
        ["write".into()].into_iter().collect(),
    );
    let transport = Arc::new(MockTransport::default());
    transport
        .responses
        .lock()
        .unwrap()
        .push_back(Ok(tool_stream()));
    let rt = AgentRuntimeImpl::new(
        cfg,
        NativeLoopDriver {
            pool: pool.clone(),
            transport,
            telemetry: Arc::new(Store::default()),
            estimator: Arc::new(ByteEstimator {
                context_window: 10_000,
            }),
            max_steps: 4,
        },
        CliOrchestrator {
            pool,
            launcher: Arc::new(MockCli::default()),
            leases: Arc::new(Leases::default()),
            accounts: Arc::new(os_pool::CodexAccountRegistry::new()),
            max_steps: 4,
            max_verify_steer_retries: 1,
        },
        db,
    );
    let tid = rt
        .create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "hung shutdown".into(),
            track: native(),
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
    let _turn = rt.send_turn(&tid, input("write")).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !matches!(
            rx.recv().await.unwrap(),
            RuntimeEvent::ToolCallStarted { .. }
        ) {}
    })
    .await
    .unwrap();

    let started = std::time::Instant::now();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        rt.shutdown_with_timeout(std::time::Duration::from_millis(120)),
    )
    .await
    .expect("shutdown_with_timeout must bound hung worker tasks");
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

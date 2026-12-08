// Rust guideline compliant 2026-10-09

use super::*;
use crate::mcp_http::McpServer;
use os_pool::{
    AdaptiveCandidate, EndpointHealth, ManagedPoolRouter, PoolEndpoint, PoolError, PoolLease,
    PoolRouter, QuotaGuardRegistry, RoutingStrategy,
};
use std::time::Duration;
use tokio::sync::{Mutex as TokioMutex, Notify, Semaphore, broadcast};

#[tokio::test]
async fn blocking_write_past_turn_timeout_keeps_lease_held_until_writer_unblocks() {
    struct BarrierWriteStudio {
        started: Arc<Notify>,
        cancel_called: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl StudioPlugin for BarrierWriteStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "Barrier".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![tool("write")])
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            self.started.notify_waiters();
            self.release.notified().await;
            Ok(result())
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            self.cancel_called.notify_waiters();
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "guide".into(),
                state: "state".into(),
                state_hash: "hash".into(),
            })
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["resource:barrier".into()]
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
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    let started = Arc::new(Notify::new());
    let cancel_called = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let studio = Arc::new(BarrierWriteStudio {
        started: started.clone(),
        cancel_called: cancel_called.clone(),
        release: release.clone(),
    });
    let leases = Arc::new(Leases::default());
    let f = Fixture::configured(vec![Ok(tool_stream())], false, |cfg, cli, db| {
        cfg.studios.insert("studio".into(), studio.clone());
        cli.leases = leases.clone();
        db.with_conn(|c| Ok(c.execute("UPDATE execution_guardrails SET timeout_seconds=30", [])?))
            .unwrap();
    });
    let thread = f.thread(native()).await;
    let mut events = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("barrier")).await.unwrap();
    started.notified().await;
    assert!(leases.held.lock().unwrap().contains("resource:barrier"));

    let cancel_wait = cancel_called.notified();
    tokio::pin!(cancel_wait);
    cancel_wait.as_mut().enable();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::timeout(Duration::from_secs(1), cancel_wait)
        .await
        .unwrap();
    tokio::time::advance(Duration::from_secs(12)).await;
    tokio::time::resume();

    assert_eq!(finish(&mut events, &turn).await.1, TurnFinishStatus::Failed);
    assert!(
        leases.held.lock().unwrap().contains("resource:barrier"),
        "lease must remain held after outer turn future times out while writer is still at barrier"
    );

    release.notify_waiters();
    for _ in 0..50 {
        if !leases.held.lock().unwrap().contains("resource:barrier") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !leases.held.lock().unwrap().contains("resource:barrier"),
        "lease must release once blocking writer exits"
    );
    let _second = leases
        .acquire("resource:barrier", "other_thread", "studio", 30_000)
        .await
        .expect("second writer can acquire immediately after first writer exits");
}

#[tokio::test]
async fn mcp_http_slow_tool_at_barrier_does_not_stall_concurrent_gate_delta_or_steer() {
    struct SlowMcpStudio {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl StudioPlugin for SlowMcpStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "Slow".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![tool("write")])
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            self.started.notify_waiters();
            self.release.notified().await;
            Ok(result())
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "guide".into(),
                state: "state".into(),
                state_hash: "h".into(),
            })
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["resource:slow".into()]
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
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let studio = Arc::new(SlowMcpStudio {
        started: started.clone(),
        release: release.clone(),
    });
    let (events_tx, _) = broadcast::channel(32);
    let token = "tok-nonblocking".to_owned();
    let cfg = ScopedMcpGateConfig {
        session_token: token.clone(),
        thread_id: "thread".into(),
        studio_id: "studio".into(),
        workspace_id: "ws".into(),
        max_verify_steer_retries: 1,
    };
    let gate = Arc::new(TokioMutex::new(
        ScopedMcpGate::new(
            cfg,
            ctx(),
            studio,
            Arc::new(Leases::default()),
            Some(["write".into()].into_iter().collect()),
            events_tx,
            "turn_nb".into(),
            8,
        )
        .unwrap(),
    ));
    let cancel = CancellationToken::new();
    let server = McpServer::start(gate.clone(), token.clone(), &cancel)
        .await
        .unwrap();
    let client = server.test_client.clone();

    let (_init_body, init_session) = client
        .post(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2025-11-25"}
            }),
            None,
        )
        .await
        .unwrap();
    let session = init_session.unwrap();

    let started_wait = started.notified();
    let call_task = tokio::spawn({
        let client = client.clone();
        let session = session.clone();
        async move {
            client
                .post(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "tools/call",
                        "params": {"name": "write", "arguments": {"file": "a"}}
                    }),
                    Some(&session),
                )
                .await
        }
    });

    started_wait.await;
    // While MCP tool call is paused inside `studio.call_tool`, `gate.lock()` must NOT be held.
    tokio::time::timeout(Duration::from_millis(250), async {
        let mut g = gate.lock().await;
        g.assistant_delta("delta-while-tool-runs");
        g.user("steer-while-tool-runs");
    })
    .await
    .expect("assistant_delta and steer must not stall behind slow MCP tool call");

    release.notify_waiters();
    let (resp_body, _) = call_task.await.unwrap().unwrap();
    assert_eq!(resp_body["result"]["isError"], false);

    server.close().await.unwrap();
    let g = gate.lock().await;
    let rendered = serde_json::to_string(&g.transcript.messages).unwrap();
    assert!(rendered.contains("delta-while-tool-runs"));
    assert!(rendered.contains("steer-while-tool-runs"));
}

#[tokio::test]
async fn rate_limit_429_does_not_mark_quota_exhausted_when_pool_returns_storage_error() {
    struct StorageErrPool {
        endpoint: PoolEndpoint,
    }

    #[async_trait]
    impl PoolRouter for StorageErrPool {
        async fn acquire(
            &self,
            _req: PoolAcquireRequest,
            _cancel: CancellationToken,
        ) -> Result<PoolLease, PoolError> {
            let permit = Arc::new(Semaphore::new(1)).acquire_owned().await.unwrap();
            Ok(PoolLease::new(self.endpoint.clone(), None, permit))
        }

        fn report(&self, _endpoint_id: &str, _outcome: EndpointOutcome) {}

        fn resolve_adaptive_candidate_for_thread(
            &self,
            _pool_chain: &[String],
            _quota_guards: Option<&QuotaGuardRegistry>,
            _model: Option<&str>,
            _exclude_endpoint_ids: &HashSet<String>,
            _preferred_cli_backend: Option<&os_pool::CliBackend>,
            _has_budget: Option<&dyn Fn(&str) -> bool>,
            _thread_id: Option<&str>,
            _require_vision: bool,
        ) -> Result<AdaptiveCandidate, PoolError> {
            Err(PoolError::Storage("sqlite busy simulated".into()))
        }
    }

    let endpoint = PoolEndpoint {
        id: "ep_429".into(),
        pool_id: "pool_sub".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://ep429.example.invalid".into(),
        },
        credential_ref: String::new(),
        models: vec!["m".into()],
        weight: 100,
        max_concurrency: 1,
        enabled: true,
    };
    let guards = Arc::new(QuotaGuardRegistry::default());
    let f = Fixture::configured(vec![Err(429), Err(429)], false, |cfg, cli, _| {
        cfg.quota_guards = Some(guards.clone());
        cli.pool = Arc::new(StorageErrPool { endpoint });
    });

    let thread =
        f.rt.create_thread(CreateThreadSpec {
            studio_id: "studio".into(),
            workspace_id: "ws".into(),
            role_id: "editor".into(),
            title: "storage-err-check".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_sub".into(),
                model: "m".into(),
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
        .unwrap()
        .thread_id;

    let mut rx = f.rt.subscribe();
    let tid = f.rt.send_turn(&thread, input("hit-429")).await.unwrap();
    assert_eq!(finish(&mut rx, &tid).await.1, TurnFinishStatus::Failed);
    assert!(
        guards.select_pool("pool_sub").is_none()
            || matches!(
                guards.select_pool("pool_sub"),
                Some(os_pool::PoolSelection::Subscription { .. })
            ),
        "PoolError::Storage must never mark QuotaGuardRegistry as QuotaExhausted"
    );
}

#[tokio::test]
async fn out_of_order_lease_outcomes_do_not_poison_newer_endpoint_generation() {
    let ep_v1 = PoolEndpoint {
        id: "ep_gen".into(),
        pool_id: "pool_gen".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://gen1.example.invalid".into(),
        },
        credential_ref: String::new(),
        models: vec!["m".into()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    };
    let router = ManagedPoolRouter::new(vec![ep_v1.clone()]);
    let stale_lease = router
        .acquire(
            PoolAcquireRequest {
                pool_id: "pool_gen".into(),
                required_kind: None,
                model: Some("m".into()),
                thread_id: Some("thr_g".into()),
                require_vision: false,
                strategy: RoutingStrategy::default(),
                exclude_endpoint_ids: HashSet::new(),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Upsert endpoint (bumping router generation) before stale outcome arrives.
    let mut ep_v2 = ep_v1;
    ep_v2.weight = 120;
    router.upsert_endpoint(ep_v2);

    router.report_for_lease(
        &stale_lease,
        EndpointOutcome::AuthInvalid {
            reason: "stale 401 from old generation".into(),
        },
    );
    assert_eq!(
        router.endpoint_health("ep_gen").unwrap(),
        Some(EndpointHealth::Healthy),
        "stale lease generation must not mark current endpoint AuthInvalid"
    );
}

#[tokio::test]
async fn adaptive_failover_excludes_actual_acquired_endpoint_not_only_candidate() {
    struct FallbackAcquirePool {
        inner: ManagedPoolRouter,
    }

    #[async_trait]
    impl PoolRouter for FallbackAcquirePool {
        async fn acquire(
            &self,
            _req: PoolAcquireRequest,
            _cancel: CancellationToken,
        ) -> Result<PoolLease, PoolError> {
            unreachable!()
        }

        async fn acquire_preferred(
            &self,
            req: PoolAcquireRequest,
            _preferred_endpoint_id: Option<&str>,
            cancel: CancellationToken,
        ) -> Result<PoolLease, PoolError> {
            // Simulate fallback to `ep_actual` when `ep_pref` was requested.
            let mut adjusted = req;
            if !adjusted.exclude_endpoint_ids.contains("ep_actual") {
                adjusted.exclude_endpoint_ids.insert("ep_pref".into());
            }
            self.inner.acquire(adjusted, cancel).await
        }

        fn report(&self, endpoint_id: &str, outcome: EndpointOutcome) {
            self.inner.report(endpoint_id, outcome);
        }

        fn report_for_lease(&self, lease: &PoolLease, outcome: EndpointOutcome) {
            self.inner.report_for_lease(lease, outcome);
        }

        fn resolve_adaptive_candidate_for_thread(
            &self,
            pool_chain: &[String],
            _quota_guards: Option<&QuotaGuardRegistry>,
            _model: Option<&str>,
            exclude_endpoint_ids: &HashSet<String>,
            _preferred_cli_backend: Option<&os_pool::CliBackend>,
            _has_budget: Option<&dyn Fn(&str) -> bool>,
            _thread_id: Option<&str>,
            _require_vision: bool,
        ) -> Result<AdaptiveCandidate, PoolError> {
            if !exclude_endpoint_ids.contains("ep_actual") {
                Ok(AdaptiveCandidate {
                    pool_id: pool_chain[0].clone(),
                    endpoint_id: "ep_pref".into(),
                    endpoint_kind: EndpointKind::LlmApi {
                        protocol: LlmProtocol::OpenaiCompletions,
                        base_url: "https://pref.example.invalid".into(),
                    },
                })
            } else {
                Ok(AdaptiveCandidate {
                    pool_id: pool_chain
                        .get(1)
                        .cloned()
                        .unwrap_or_else(|| pool_chain[0].clone()),
                    endpoint_id: "ep_backup".into(),
                    endpoint_kind: EndpointKind::LlmApi {
                        protocol: LlmProtocol::OpenaiCompletions,
                        base_url: "https://backup.example.invalid".into(),
                    },
                })
            }
        }
    }

    let endpoints = vec![
        PoolEndpoint {
            id: "ep_pref".into(),
            pool_id: "pool_1".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://pref.example.invalid".into(),
            },
            credential_ref: String::new(),
            models: vec!["m".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep_actual".into(),
            pool_id: "pool_1".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://actual.example.invalid".into(),
            },
            credential_ref: String::new(),
            models: vec!["m".into()],
            weight: 90,
            max_concurrency: 1,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep_backup".into(),
            pool_id: "pool_2".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://backup.example.invalid".into(),
            },
            credential_ref: String::new(),
            models: vec!["m".into()],
            weight: 80,
            max_concurrency: 1,
            enabled: true,
        },
    ];
    let pool = Arc::new(FallbackAcquirePool {
        inner: ManagedPoolRouter::new(endpoints),
    });
    let f = Fixture::configured(vec![Err(429), Ok(chat("recovered"))], false, |_, cli, _| {
        cli.pool = pool;
    });

    let thread =
        f.rt.create_thread(CreateThreadSpec {
            studio_id: "studio".into(),
            workspace_id: "ws".into(),
            role_id: "editor".into(),
            title: "actual-failover".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["pool_1".into(), "pool_2".into()],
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

    let mut rx = f.rt.subscribe();
    let tid = f.rt.send_turn(&thread, input("hi")).await.unwrap();
    let mut failover_from = None;
    let status = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await.unwrap() {
                RuntimeEvent::PoolFailover { from_endpoint, .. } => {
                    failover_from = Some(from_endpoint);
                }
                RuntimeEvent::TurnCompleted {
                    turn_id, status, ..
                } if turn_id == tid => return status,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(status, TurnFinishStatus::Completed);
    assert_eq!(
        failover_from.as_deref(),
        Some("ep_actual"),
        "PoolFailover must report the actual acquired endpoint rather than initial candidate"
    );
}

#[tokio::test]
async fn degraded_finalize_fallback_preserves_consumed_steer_messages() {
    struct SteerWaitStudio {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl StudioPlugin for SteerWaitStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "SteerWait".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![tool("write")])
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            self.entered.notify_waiters();
            self.release.notified().await;
            Ok(result())
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "guide".into(),
                state: "state".into(),
                state_hash: "hash".into(),
            })
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["resource:steer".into()]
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
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let studio = Arc::new(SteerWaitStudio {
        entered: entered.clone(),
        release: release.clone(),
    });
    let f = Fixture::configured(
        vec![Ok(tool_stream()), Ok(chat("TRIGGER_PRIMARY_PERSIST_FAIL"))],
        false,
        |cfg, _, db| {
            cfg.studios.insert("studio".into(), studio.clone());
            // Reject primary persist containing the assistant payload, while allowing degraded
            // fallback save that retains only consumed user steer messages.
            db.with_conn(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER reject_poisoned_assistant_node
                     BEFORE INSERT ON thread_nodes
                     WHEN NEW.payload_json LIKE '%TRIGGER_PRIMARY_PERSIST_FAIL%'
                     BEGIN
                         SELECT RAISE(ABORT, 'injected primary persist failure');
                     END;",
                )?;
                Ok(())
            })
            .unwrap();
        },
    );

    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let tid = f.rt.send_turn(&thread, input("initial")).await.unwrap();
    entered.notified().await;
    f.rt.steer(
        &thread,
        SteerMessage {
            source: "user".into(),
            text: "preserve-this-steer".into(),
        },
    )
    .await
    .unwrap();
    release.notify_waiters();

    assert_eq!(finish(&mut rx, &tid).await.1, TurnFinishStatus::Failed);

    let persisted_nodes: Vec<String> =
        f.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT payload_json FROM thread_nodes WHERE thread_id = ?1 ORDER BY rowid ASC",
            )?;
            let rows = stmt
                .query_map([&thread], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap();
    assert!(
        persisted_nodes
            .iter()
            .any(|json_str| json_str.contains("preserve-this-steer")),
        "degraded fallback persistence must preserve consumed user steer messages: {persisted_nodes:?}"
    );
}

#[tokio::test]
async fn scoped_mcp_gate_rejects_unsupported_tool_schema_keyword() {
    struct BadSchemaStudio;

    #[async_trait]
    impl StudioPlugin for BadSchemaStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "BadSchema".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![ToolDef {
                name: "bad_tool".into(),
                description: "bad".into(),
                parameters_schema: json!({
                    "type": "object",
                    "properties": {
                        "fps": { "type": "number", "exclusiveMinimum": 0 }
                    }
                }),
                is_write: false,
                is_concurrency_safe: true,
            }])
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            Vec::new()
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            unreachable!("unsupported schema must reject before call_tool")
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
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    let (events_tx, _) = broadcast::channel(8);
    let mut gate = ScopedMcpGate::new(
        ScopedMcpGateConfig {
            session_token: "tok".into(),
            thread_id: "thread".into(),
            studio_id: "studio".into(),
            workspace_id: "ws".into(),
            max_verify_steer_retries: 1,
        },
        ctx(),
        Arc::new(BadSchemaStudio),
        Arc::new(Leases::default()),
        Some(["bad_tool".into()].into_iter().collect()),
        events_tx,
        "turn_bad_schema".into(),
        4,
    )
    .unwrap();
    gate.authenticate("tok").unwrap();

    let err = gate
        .call_tool(ToolCall {
            call_id: "c_bad".into(),
            name: "bad_tool".into(),
            arguments: json!({"fps": 30}),
        })
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("exclusiveMinimum"),
        "expected schema validation error for exclusiveMinimum, got: {err}"
    );
}

#[tokio::test]
async fn scoped_mcp_gate_list_tools_rejects_unsupported_tool_schema_keyword() {
    struct BadSchemaListStudio;

    #[async_trait]
    impl StudioPlugin for BadSchemaListStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "BadSchemaList".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![
                ToolDef {
                    name: "good_tool".into(),
                    description: "good".into(),
                    parameters_schema: json!({"type": "object"}),
                    is_write: false,
                    is_concurrency_safe: true,
                },
                ToolDef {
                    name: "bad_uncalled_tool".into(),
                    description: "bad".into(),
                    parameters_schema: json!({
                        "type": "object",
                        "properties": {
                            "items": { "type": "array", "uniqueItems": true }
                        }
                    }),
                    is_write: false,
                    is_concurrency_safe: true,
                },
            ])
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            Vec::new()
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            unreachable!("list_tools must reject before call_tool")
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
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    let (events_tx, _) = broadcast::channel(8);
    let mut gate = ScopedMcpGate::new(
        ScopedMcpGateConfig {
            session_token: "tok".into(),
            thread_id: "thread".into(),
            studio_id: "studio".into(),
            workspace_id: "ws".into(),
            max_verify_steer_retries: 1,
        },
        ctx(),
        Arc::new(BadSchemaListStudio),
        Arc::new(Leases::default()),
        Some(["good_tool".into()].into_iter().collect()),
        events_tx,
        "turn_bad_schema_list".into(),
        4,
    )
    .unwrap();
    gate.authenticate("tok").unwrap();

    let err = gate.list_tools().await.unwrap_err();
    assert!(
        err.to_string().contains("uniqueItems"),
        "expected list_tools schema validation error for uniqueItems, got: {err}"
    );

    let mutex_gate = tokio::sync::Mutex::new(gate);
    let mutex_err = ScopedMcpGate::list_tools_from_mutex(&mutex_gate, &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(
        mutex_err.to_string().contains("uniqueItems"),
        "expected list_tools_from_mutex schema validation error for uniqueItems, got: {mutex_err}"
    );
}

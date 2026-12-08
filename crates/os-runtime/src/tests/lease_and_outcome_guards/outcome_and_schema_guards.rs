use super::*;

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

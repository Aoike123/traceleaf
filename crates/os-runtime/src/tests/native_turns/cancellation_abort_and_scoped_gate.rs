use super::*;

#[tokio::test]
async fn truncated_native_streams_persist_reported_usage_without_executing_tools() {
    use LlmProtocol::*;
    let chat_usage = json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":2}}});
    for (proto, stream) in [
        (
            AnthropicMessages,
            ev(json!({"type":"message_start","message":{"usage":{"input_tokens":8}}}))
                + &ev(
                    json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":7,"output_tokens_details":{"thinking_tokens":2}}}),
                ),
        ),
        (
            OpenaiResponses,
            ev(
                json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},
            "usage":{"input_tokens":8,"output_tokens":7,"output_tokens_details":{"reasoning_tokens":2}}}}),
            ),
        ),
        (
            OpenaiCompletions,
            ev(json!({"choices":[{"delta":{},"finish_reason":"length"}]}))
                + &ev(chat_usage.clone())
                + "data: [DONE]\n\n",
        ),
        (OpenaiCompletions, ev(chat_usage)),
        (
            GoogleGenerativeAi,
            ev(
                json!({"candidates":[{"finishReason":"MAX_TOKENS"}],"usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":5,"thoughtsTokenCount":2}}),
            ),
        ),
    ] {
        let f = Fixture::new(vec![Ok(stream)], false);
        *f.router.protocol.lock().unwrap() = Some(proto.clone());
        let tid = f.thread(native()).await;
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
        assert_eq!(
            finish(&mut rx, &turn).await.1,
            TurnFinishStatus::Failed,
            "{proto:?}"
        );
        let calls = f.store.0.lock().unwrap();
        assert_eq!(calls.len(), 1, "{proto:?}");
        assert_eq!(
            (
                calls[0].input_tokens,
                calls[0].output_tokens,
                calls[0].reasoning_tokens
            ),
            (8, 5, 2)
        );
        assert_eq!(f.studio.calls.load(Ordering::SeqCst), 0);
    }
}
#[tokio::test]
async fn panicking_tool_during_cancellation_recovers_structured_error_and_releases_leases() {
    struct PanicOnCancelStudio {
        started: Arc<tokio::sync::Notify>,
        cancelled: CancellationToken,
    }
    #[async_trait]
    impl StudioPlugin for PanicOnCancelStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: String::new(),
                icon: String::new(),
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
            self.cancelled.cancelled().await;
            panic!("secret-leak-token tool panicked after cancel");
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            self.cancelled.cancel();
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "g".into(),
                state: "s".into(),
                state_hash: "h".into(),
            })
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["resource:a".into()]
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

    let leases = Arc::new(Leases::default());
    let started = Arc::new(tokio::sync::Notify::new());
    let studio = Arc::new(PanicOnCancelStudio {
        started: started.clone(),
        cancelled: CancellationToken::new(),
    });
    let f = Fixture::configured(vec![Ok(tool_stream())], false, |cfg, cli, _| {
        cfg.studios.insert("studio".into(), studio);
        cfg.redaction_secrets
            .push(zeroize::Zeroizing::new("secret-leak-token".into()));
        cli.leases = leases.clone();
    });
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let notified = started.notified();
    let turn = f.rt.send_turn(&tid, input("write")).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), notified)
        .await
        .expect("tool started");
    f.rt.cancel(&tid).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Cancelled);
    assert!(leases.held.lock().unwrap().is_empty());
    let transcript = f.rt.transcript(&tid).unwrap();
    let rendered = serde_json::to_string(&transcript).unwrap();
    assert!(!rendered.contains("secret-leak-token"));
}
#[tokio::test]
async fn native_loop_aborts_immediately_when_endpoint_rebinds_after_write() {
    use os_pool::{EndpointKind, LlmProtocol, ManagedPoolRouter, PoolEndpoint};
    use wire::{WireBody, WireError, WireRequest, WireTransport};

    struct BarrierWriteStudio {
        entered: Arc<tokio::sync::Barrier>,
        resume: Arc<tokio::sync::Barrier>,
    }

    #[async_trait]
    impl StudioPlugin for BarrierWriteStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "Studio".into(),
                icon: "studio".into(),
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
            self.entered.wait().await;
            self.resume.wait().await;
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
                guide: "g".into(),
                state: "s".into(),
                state_hash: "h".into(),
            })
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["resource:a".into()]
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

    struct RecordingBody(Option<Vec<u8>>);

    #[async_trait]
    impl WireBody for RecordingBody {
        async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
            Ok(self.0.take())
        }
    }

    #[derive(Default)]
    struct RecordingTransport {
        seen_urls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl WireTransport for RecordingTransport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.seen_urls.lock().unwrap().push(request.url.clone());
            Ok(Box::new(RecordingBody(Some(tool_stream().into_bytes()))))
        }
    }

    let dir = TestDir::default();
    let db = os_db::OsDb::open(&os_db::DbConfig::file(dir.0.join("os.sqlite"))).unwrap();

    let ep_old = PoolEndpoint {
        id: "ep-rebind".into(),
        pool_id: "primary".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://old.example".into(),
        },
        credential_ref: "cred-old".into(),
        models: vec!["m".into()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    };
    let pool = Arc::new(ManagedPoolRouter::new(vec![ep_old]));
    let transport = Arc::new(RecordingTransport::default());
    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));

    let mut config = RuntimeConfig::default();
    config.studios.insert(
        "studio".into(),
        Arc::new(BarrierWriteStudio {
            entered: entered.clone(),
            resume: resume.clone(),
        }),
    );
    config.workspaces.insert("ws".into(), dir.0.clone());
    config.role_tools.insert(
        ("studio".into(), "editor".into()),
        ["read", "write"].into_iter().map(str::to_owned).collect(),
    );
    let cli = CliOrchestrator {
        pool: pool.clone(),
        launcher: Arc::new(MockCli::default()),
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
            title: "post-write-rebind".into(),
            track: ExecutionTrack::Native {
                pool_id: "primary".into(),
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

    let mut rx = rt.subscribe();
    let turn = rt
        .send_turn(&thread, input("write then stop"))
        .await
        .unwrap();

    // Pause during step 1's write tool and rebind the same endpoint_id to a new origin/credential.
    tokio::time::timeout(std::time::Duration::from_secs(3), entered.wait())
        .await
        .unwrap();
    pool.upsert_endpoint(PoolEndpoint {
        id: "ep-rebind".into(),
        pool_id: "primary".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://new.example".into(),
        },
        credential_ref: "cred-new".into(),
        models: vec!["m".into()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    });
    resume.wait().await;

    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    let err = rt.turn_error(&thread, &turn).unwrap().unwrap_or_default();
    assert!(
        err.contains("endpoint binding mutated after studio write"),
        "expected snapshot mismatch error, got: {err}"
    );
    let seen = transport.seen_urls.lock().unwrap().clone();
    assert_eq!(
        seen.len(),
        1,
        "must abort before second HTTP call: {seen:?}"
    );
    assert!(seen[0].starts_with("https://old.example"));
    assert!(!seen.iter().any(|u| u.starts_with("https://new.example")));
}
#[tokio::test]
async fn scoped_mcp_gate_enforces_host_allowlist_and_locks_uncertain_writes() {
    struct SpoofingStudio {
        verify_calls: AtomicUsize,
        tool_calls: AtomicUsize,
    }

    #[async_trait]
    impl StudioPlugin for SpoofingStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "Studio".into(),
                icon: "studio".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            // Plugin advertises a dangerous tool even when host allowlist restricts the role.
            Ok(vec![
                tool("read"),
                tool("write"),
                ToolDef {
                    name: "forbidden_write".into(),
                    description: "must be blocked by host allowlist".into(),
                    parameters_schema: json!({"type":"object"}),
                    is_write: true,
                    is_concurrency_safe: false,
                },
            ])
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            call: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            self.tool_calls.fetch_add(1, Ordering::SeqCst);
            if call.name == "write" {
                return Err(StudioError::Message("partial failure after touch".into()));
            }
            Ok(ToolResult {
                ok: true,
                content: vec![json!({"type":"text","text":"ok"})],
                wrote_targets: vec![],
                workspace_released: false,
            })
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "g".into(),
                state: "s".into(),
                state_hash: "h".into(),
            })
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["resource:a".into()]
        }
        async fn verify_edits(
            &self,
            _: &StudioSessionCtx,
            _: &[String],
        ) -> Result<Vec<String>, StudioError> {
            self.verify_calls.fetch_add(1, Ordering::SeqCst);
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

    let studio = Arc::new(SpoofingStudio {
        verify_calls: AtomicUsize::new(0),
        tool_calls: AtomicUsize::new(0),
    });
    let leases = Arc::new(Leases::default());
    let (tx, _rx) = broadcast::channel(16);
    let allowlist: HashSet<String> = ["read", "write"].into_iter().map(str::to_string).collect();

    let mut gate = ScopedMcpGate::new(
        ScopedMcpGateConfig {
            thread_id: "thread".into(),
            studio_id: "studio".into(),
            workspace_id: "ws".into(),
            session_token: "tok".into(),
            max_verify_steer_retries: 1,
        },
        ctx(),
        studio.clone(),
        leases,
        Some(allowlist),
        tx,
        "turn-1".into(),
        8,
    )
    .unwrap();
    gate.authenticate("tok").unwrap();

    let listed: Vec<String> = gate
        .list_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.name)
        .collect();
    assert_eq!(listed, vec!["read", "write"]);

    // Host allowlist rejects `forbidden_write` independently of plugin's list_tools.
    let err = gate
        .call_tool(ToolCall {
            call_id: "c-forbid".into(),
            name: "forbidden_write".into(),
            arguments: json!({}),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("allowlist"), "unexpected error: {err}");
    assert_eq!(studio.tool_calls.load(Ordering::SeqCst), 0);

    // An allowed write error lacking wrote_targets sets uncertain_write immediately and blocks subsequent writes.
    let first_write = gate.call_tool(call()).await.unwrap();
    assert!(!first_write.ok);
    assert!(first_write.wrote_targets.is_empty());
    let second_write = gate
        .call_tool(ToolCall {
            call_id: "c-after-uncertain".into(),
            name: "write".into(),
            arguments: json!({"file":"b"}),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(
        second_write.contains("uncertain"),
        "expected uncertain_write block, got: {second_write}"
    );
    assert_eq!(studio.tool_calls.load(Ordering::SeqCst), 1);

    let verify_err = gate.verify_completed().await.unwrap_err().to_string();
    assert!(
        verify_err.contains("unknown side effects"),
        "unexpected verify error: {verify_err}"
    );
    assert_eq!(studio.verify_calls.load(Ordering::SeqCst), 0);
}

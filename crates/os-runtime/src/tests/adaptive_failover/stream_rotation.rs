use super::*;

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

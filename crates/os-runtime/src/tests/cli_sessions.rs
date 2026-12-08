use super::*;

#[tokio::test]
async fn cancelling_a_cli_turn_interrupts_an_inflight_mcp_write() {
    let f = Fixture::new(vec![], true);
    f.studio.block_tool.store(true, Ordering::SeqCst);
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("write")).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !matches!(
            rx.recv().await.unwrap(),
            RuntimeEvent::ToolCallStarted { .. }
        ) {}
    })
    .await
    .unwrap();
    f.rt.cancel(&tid).await.unwrap();
    let (node, status) =
        tokio::time::timeout(std::time::Duration::from_secs(2), finish(&mut rx, &turn))
            .await
            .expect("an MCP write kept the cancelled CLI alive");
    assert_eq!(status, TurnFinishStatus::Cancelled);
    assert_eq!(
        f.db.thread(&tid)
            .unwrap()
            .unwrap()
            .active_leaf_id
            .as_deref(),
        Some(node.as_str())
    );
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cli_rechecks_other_account_homes_immediately_before_launch() {
    let f = Fixture::new(vec![], false);
    let first = f.router.homes.0.join("a");
    let second = f.router.homes.0.join("b");
    std::fs::remove_dir(&second).unwrap();
    if !directory_link(&first, &second) {
        // An endpoint can also directly reference another account's physical HOME.
        std::fs::create_dir(&second).unwrap();
        *f.router.home_override.lock().unwrap() = Some(second);
    }
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 0);
    assert!(f.cli.frames.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cli_verification_retries_on_same_session_then_fails_at_bound() {
    for (failures, expected) in [
        (2, TurnFinishStatus::Completed),
        (3, TurnFinishStatus::Failed),
    ] {
        let f = Fixture::new(vec![], false);
        f.studio.fail_verify.store(failures, Ordering::SeqCst);
        let thread = f.thread(cli()).await;
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&thread, input("edit")).await.unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, expected);
        assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
        assert_eq!(f.studio.verify.load(Ordering::SeqCst), 3);
        let frames = f.cli.frames.lock().unwrap();
        let repairs = frames
            .iter()
            .filter(|m| m["method"] == "turn/steer")
            .collect::<Vec<_>>();
        assert_eq!(repairs.len(), 2);
        assert!(repairs.iter().all(|m| {
            m["params"]["threadId"] == "session"
                && m["params"]["input"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("fix a")
        }));
    }
}

#[tokio::test]
async fn cli_write_through_mcp_blocks_account_failover() {
    let f = Fixture::new(vec![], true);
    let thread = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("edit")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(
        f.studio.calls.load(Ordering::SeqCst),
        1,
        "failure {:?}, MCP replies {:?}",
        f.rt.turn_error(&thread, &turn),
        f.cli.mcp_results.lock().unwrap()
    );
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
    assert_eq!(f.router.requests.lock().unwrap().len(), 1);
    assert!(matches!(
        f.rt.transcript(&thread).unwrap().messages.last(),
        Some(CanonicalMessage::Tool { .. })
    ));
}

#[tokio::test]
async fn fork_followup_and_cross_track_handoff() {
    let f = Fixture::new(vec![Ok(chat("first")), Ok(chat("second"))], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let a = f.rt.send_turn(&thread, input("one")).await.unwrap();
    let b = f.rt.enqueue_followup(&thread, input("two")).await.unwrap();
    let (leaf, status) = finish(&mut rx, &a).await;
    assert_eq!(status, TurnFinishStatus::Completed);
    assert_eq!(finish(&mut rx, &b).await.1, TurnFinishStatus::Completed);
    let fork = f.rt.fork_thread(&thread, &leaf, None).await.unwrap();
    assert_eq!(f.rt.transcript(&fork.thread_id).unwrap().messages.len(), 2);
    f.rt.switch_track(&fork.thread_id, cli()).await.unwrap();
    let c =
        f.rt.send_turn(&fork.thread_id, input("handoff"))
            .await
            .unwrap();
    assert_eq!(finish(&mut rx, &c).await.1, TurnFinishStatus::Completed);
    let frames = f.cli.frames.lock().unwrap();
    let text =
        frames.iter().find(|m| m["method"] == "turn/start").unwrap()["params"]["input"][0]["text"]
            .as_str()
            .unwrap();
    assert!(text.contains("first") && text.contains("handoff"));
    assert!(!text.contains("second"));
    let store = f.store.0.lock().unwrap();
    assert_ne!(store[0].dedupe_key, store[1].dedupe_key);
}

#[tokio::test]
async fn gemini_and_dsh_use_backend_frames_and_isolated_home() {
    for (backend, pool) in [(CliBackend::Gemini, "gemini"), (CliBackend::Dsh, "dsh")] {
        let f = Fixture::new(vec![], false);
        let thread = f
            .thread(ExecutionTrack::ExternalCli {
                backend: backend.clone(),
                pool_id: pool.into(),
                model: Some("m".into()),
                reasoning_effort: None,
            })
            .await;
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&thread, input("hello")).await.unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
        let frames = f.cli.frames.lock().unwrap();
        if backend == CliBackend::Gemini {
            assert_eq!(frames[0]["params"]["protocolVersion"], 1);
            assert_eq!(frames[1]["method"], "session/new");
            assert_eq!(frames[1]["params"]["mcpServers"][0]["name"], "studio");
            assert_eq!(frames[2]["params"]["sessionId"], "s");
        } else {
            let open = frames
                .iter()
                .find(|m| m["method"] == "thread/start")
                .unwrap();
            assert_eq!(open["params"]["sandbox"], "read-only");
            assert_eq!(
                open["params"]["mcpServer"]["bearerTokenEnv"],
                "MERIDIAN_STUDIO_TOKEN"
            );
        }
        let home = std::env::temp_dir().join(pool);
        let env = cli_orchestrator::isolated_env(&home);
        for name in ["CODEX_HOME", "HOME", "USERPROFILE"] {
            assert_eq!(
                env[std::ffi::OsStr::new(name)].as_os_str(),
                home.as_os_str()
            );
        }
    }
}

#[tokio::test]
async fn partial_cli_write_followed_by_429_keeps_original_account() {
    let f = Fixture::new(vec![], true);
    let path = f.router.homes.0.join("partial.txt");
    *f.studio.partial_write.lock().unwrap() = Some(path.clone());
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("edit")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(std::fs::read(path).unwrap(), b"partial");
    assert_eq!(
        f.cli.mcp_results.lock().unwrap()[0]["result"]["isError"],
        true
    );
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 1);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
    assert_eq!(f.router.requests.lock().unwrap().len(), 1);
    assert!(
        f.rt.turn_error(&tid, &turn)
            .unwrap()
            .unwrap()
            .contains("limited")
    );
}

#[tokio::test]
async fn cli_lease_rejection_before_dispatch_still_allows_failover() {
    let f = Fixture::configured(vec![], true, |_, cli, _| {
        let leases = Leases::default();
        leases.deny.store(true, Ordering::SeqCst);
        cli.leases = Arc::new(leases);
    });
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("edit")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 2);
    assert!(
        f.router.requests.lock().unwrap()[1]
            .exclude_endpoint_ids
            .contains("a")
    );
}

#[tokio::test]
async fn cli_events_mcp_replies_and_native_handoff_redact_secrets() {
    let f = Fixture::new(vec![Ok(chat("ok"))], false);
    *f.cli.mcp_call.lock().unwrap() =
        Some(json!({"name":"write","arguments":{"access_token":"private-argument"}}));
    *f.studio.tool_content.lock().unwrap() =
        Some(json!({"nested":{"refresh_token":"private-result"}}));
    *f.cli.notifications.lock().unwrap() = ["sk-split", "secret0123456789 "]
        .into_iter()
        .map(|s| json!({"method":"item/agentMessage/delta","params":{"delta":s}}))
        .collect();
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    f.rt.send_turn(&tid, input("edit")).await.unwrap();
    let mut text = String::new();
    loop {
        let evt = rx.recv().await.unwrap();
        assert!(
            !serde_json::to_string(&evt)
                .unwrap()
                .contains("private-argument")
        );
        match evt {
            RuntimeEvent::StreamDelta { text: chunk, .. } => text.push_str(&chunk),
            RuntimeEvent::TurnCompleted { status, .. } => {
                assert_eq!(status, TurnFinishStatus::Completed);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(text, "**** reply");
    let reply = f.cli.mcp_results.lock().unwrap()[0].to_string();
    assert!(reply.contains("****") && !reply.contains("private-result"));
    f.rt.switch_track(&tid, native()).await.unwrap();
    let turn = f.rt.send_turn(&tid, input("continue")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let handoff = f.transport.requests.lock().unwrap()[0].1.to_string();
    assert!(handoff.contains("**** reply"));
    for secret in [
        "private-argument",
        "private-result",
        "splitsecret0123456789",
    ] {
        assert!(!handoff.contains(secret));
    }
}

#[tokio::test]
async fn duplicate_codex_usage_notifications_bill_each_model_call_once() {
    let f = Fixture::new(vec![], false);
    let frame = |n| {
        json!({"method":"thread/tokenUsage/updated","params":{
        "threadId":"session", "turnId":"t","tokenUsage":{
        "last":{"inputTokens":10,"cachedInputTokens":2,"outputTokens":8,"reasoningOutputTokens":3,"totalTokens":18},
        "total":{"totalTokens":n}}}})
    };
    *f.cli.notifications.lock().unwrap() = vec![frame(18), frame(18), frame(36), frame(18)];
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let calls = f.store.0.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0].dedupe_key, calls[1].dedupe_key);
    for c in calls.iter() {
        assert_eq!(
            (
                c.input_tokens,
                c.cache_read_tokens,
                c.output_tokens,
                c.reasoning_tokens
            ),
            (10, 2, 5, 3)
        );
        assert_eq!(
            (&c.thread_id, c.track_kind.as_str(), c.endpoint_id.as_str()),
            (&tid, "external_cli", "a")
        );
    }
}

#[tokio::test]
async fn sqlite_threads_and_forks_can_write_through_cli_in_their_own_worktrees() {
    struct MockWorktreeStudio {
        worktrees_root: std::path::PathBuf,
        records: Mutex<std::collections::HashMap<String, std::path::PathBuf>>,
    }

    #[async_trait]
    impl StudioPlugin for MockWorktreeStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "code".into(),
                label: "Code".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::GitWorktree,
                cost_unit_label: None,
            }
        }

        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![
                ToolDef {
                    name: "code_write".into(),
                    description: "write file".into(),
                    parameters_schema: json!({"type": "object"}),
                    is_write: true,
                    is_concurrency_safe: false,
                },
                ToolDef {
                    name: "code_revert".into(),
                    description: "revert file".into(),
                    parameters_schema: json!({"type": "object"}),
                    is_write: true,
                    is_concurrency_safe: false,
                },
            ])
        }

        fn normalize_lease_key(
            &self,
            root: &std::path::Path,
            key: &str,
        ) -> Result<String, StudioError> {
            if let Some(rel) = key.strip_prefix("code:file:") {
                let p = std::path::Path::new(rel);
                let normalized = p
                    .strip_prefix(root)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/");
                return Ok(format!("code:file:{normalized}"));
            }
            Ok(key.to_owned())
        }

        fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String> {
            match tool {
                "code_write" | "code_revert" => {
                    let raw = args["path"].as_str().unwrap_or("");
                    let name = std::path::Path::new(raw)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(raw);
                    vec![format!("code:file:{name}")]
                }
                _ => vec![],
            }
        }

        async fn call_tool(
            &self,
            ctx: &StudioSessionCtx,
            call: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            let raw_path = call.arguments["path"]
                .as_str()
                .ok_or_else(|| StudioError::Validation("missing path".into()))?;
            let target = if std::path::Path::new(raw_path).is_absolute() {
                std::path::PathBuf::from(raw_path)
            } else {
                ctx.root_path.join(raw_path)
            };
            match call.name.as_str() {
                "code_write" => {
                    let content = call.arguments["content"]
                        .as_str()
                        .ok_or_else(|| StudioError::Validation("missing content".into()))?;
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| StudioError::Message(e.to_string()))?;
                    }
                    std::fs::write(&target, content.as_bytes())
                        .map_err(|e| StudioError::Message(e.to_string()))?;
                    Ok(ToolResult {
                        ok: true,
                        content: vec![json!({"type": "text", "text": "written"})],
                        wrote_targets: vec![raw_path.to_owned()],
                        workspace_released: false,
                    })
                }
                "code_revert" => {
                    let _ = std::fs::remove_file(&target);
                    Ok(ToolResult {
                        ok: true,
                        content: vec![json!({"type": "text", "text": "reverted"})],
                        wrote_targets: vec![raw_path.to_owned()],
                        workspace_released: false,
                    })
                }
                other => Err(StudioError::Validation(format!("unknown tool {other}"))),
            }
        }

        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            Ok(())
        }

        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "code guide".into(),
                state: "clean".into(),
                state_hash: "clean".into(),
            })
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
            req: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            let mut records = self.records.lock().unwrap();
            let wt_path = records
                .entry(req.thread_id.clone())
                .or_insert_with(|| self.worktrees_root.join(format!("wt-{}", req.thread_id)))
                .clone();
            std::fs::create_dir_all(&wt_path).map_err(|e| StudioError::Message(e.to_string()))?;
            Ok(WorkspaceHandle {
                handle_id: format!("code:{}", req.thread_id),
                effective_cwd: wt_path,
                isolation_ref: format!("wt-{}", req.thread_id),
            })
        }

        async fn release_workspace(&self, handle_id: &str) -> Result<(), StudioError> {
            let tid = handle_id.strip_prefix("code:").unwrap_or(handle_id);
            self.records.lock().unwrap().remove(tid);
            Ok(())
        }
    }

    let repo = TestDir::default();
    let worktrees = TestDir::default();
    let code = Arc::new(MockWorktreeStudio {
        worktrees_root: worktrees.0.clone(),
        records: Mutex::new(std::collections::HashMap::new()),
    });
    let f = Fixture::configured(vec![], false, |cfg, cli, db| {
        cfg.workspaces.insert("ws".into(), repo.0.clone());
        cfg.studios.insert("code".into(), code.clone());
        cli.leases = Arc::new(os_governance::SqliteLeaseManager::new(db.clone()));
    });
    let parent =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "code".into(),
            role_id: "editor".into(),
            title: "parent".into(),
            track: cli(),
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let mut tid = parent.thread_id.clone();
    for content in ["parent", "fork"] {
        assert!(f.db.thread(&tid).unwrap().is_some());
        *f.cli.mcp_call.lock().unwrap() =
            Some(json!({"name":"code_write","arguments":{"path":"out.txt","content":content}}));
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&tid, input("write")).await.unwrap();
        let (node, status) = finish(&mut rx, &turn).await;
        assert_eq!(
            status,
            TurnFinishStatus::Completed,
            "{:?}",
            f.rt.turn_error(&tid, &turn)
        );
        assert_eq!(
            f.cli.mcp_results.lock().unwrap().last().unwrap()["result"]["isError"],
            false
        );
        let wt_path = code.records.lock().unwrap().get(&tid).unwrap().clone();
        assert_eq!(
            std::fs::read_to_string(wt_path.join("out.txt")).unwrap(),
            content
        );
        assert!(!repo.0.join("out.txt").exists());
        if content == "parent" {
            tid =
                f.rt.fork_thread(&tid, &node, Some("fork".into()))
                    .await
                    .unwrap()
                    .thread_id;
            assert_eq!(
                f.db.thread(&tid)
                    .unwrap()
                    .unwrap()
                    .parent_thread_id
                    .as_ref(),
                Some(&parent.thread_id)
            );
        }
    }
    let parent_wt = code
        .records
        .lock()
        .unwrap()
        .get(&parent.thread_id)
        .unwrap()
        .clone();
    let target = parent_wt.join("out.txt");
    let leases = os_governance::SqliteLeaseManager::new(f.db.clone());
    let key = "code:file:out.txt";
    leases.acquire(key, &tid, "code", 30_000).await.unwrap();
    let args = json!({"path":target});
    *f.cli.mcp_call.lock().unwrap() = Some(json!({"name":"code_revert","arguments":args}));
    let mut rx = f.rt.subscribe();
    let blocked =
        f.rt.send_turn(&parent.thread_id, input("revert"))
            .await
            .unwrap();
    finish(&mut rx, &blocked).await;
    let reply = f.cli.mcp_results.lock().unwrap().last().unwrap().clone();
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("LEASE_CONFLICT")
    );
    f.rt.switch_track(&parent.thread_id, native())
        .await
        .unwrap();
    let revert = ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"r","function":{
        "name":"code_revert","arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]}),
    );
    f.transport.responses.lock().unwrap().extend([
        Ok(revert.clone()),
        Ok(chat("blocked")),
        Ok(revert),
        Ok(chat("restored")),
    ]);
    let blocked =
        f.rt.send_turn(&parent.thread_id, input("revert"))
            .await
            .unwrap();
    assert_eq!(
        finish(&mut rx, &blocked).await.1,
        TurnFinishStatus::Completed
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "parent");
    leases.release(key, &tid).await.unwrap();
    let allowed =
        f.rt.send_turn(&parent.thread_id, input("revert"))
            .await
            .unwrap();
    assert_eq!(
        finish(&mut rx, &allowed).await.1,
        TurnFinishStatus::Completed
    );
    assert!(!target.exists());
}

#[tokio::test]
async fn events_tool_payloads_and_cross_track_handoff_redact_split_secrets() {
    let secret = "sk-fakesecret0123456789";
    let credential = "opaque-test-credential";
    let mut stream = ev(
        json!({"choices":[{"delta":{"content":"answer sk-fake","reasoning_content":"think Bear"}}]}),
    );
    stream += &ev(
        json!({"choices":[{"delta":{"content":"secret0123456789.","reasoning_content":"er example-token."}}]}),
    );
    stream += &ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"write","arguments":json!({"file":"a","access_token":"short-private-value"}).to_string()}}]},"finish_reason":"tool_calls"}]}),
    );
    stream += "data: [DONE]\n\n";
    let f = Fixture::configured(vec![Ok(stream), Ok(chat("done"))], false, |cfg, _, _| {
        cfg.redaction_secrets.push(credential.to_owned().into());
    });
    *f.studio.tool_content.lock().unwrap() =
        Some(json!({"nested":{"refresh_token":"another-private-value"},"text":credential}));
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input(credential)).await.unwrap();
    let mut answer = String::new();
    let mut reasoning = String::new();
    loop {
        let event = rx.recv().await.unwrap();
        let serialized = serde_json::to_string(&event).unwrap();
        for raw in [
            secret,
            credential,
            "short-private-value",
            "another-private-value",
            "example-token",
        ] {
            assert!(!serialized.contains(raw));
        }
        match event {
            RuntimeEvent::StreamDelta {
                channel: DeltaChannel::Text,
                text,
                ..
            } => answer.push_str(&text),
            RuntimeEvent::StreamDelta {
                channel: DeltaChannel::Reasoning,
                text,
                ..
            } => reasoning.push_str(&text),
            RuntimeEvent::TurnCompleted {
                turn_id, status, ..
            } => {
                assert_eq!((turn_id, status), (turn, TurnFinishStatus::Completed));
                break;
            }
            _ => {}
        }
    }
    assert_eq!(answer, "answer ****.done");
    assert_eq!(reasoning, "think Bearer ****");
    let transcript = serde_json::to_string(&f.rt.transcript(&tid).unwrap()).unwrap();
    f.rt.switch_track(&tid, cli()).await.unwrap();
    let next = f.rt.send_turn(&tid, input("continue")).await.unwrap();
    assert_eq!(finish(&mut rx, &next).await.1, TurnFinishStatus::Completed);
    let frames = f.cli.frames.lock().unwrap();
    let handoff = frames.iter().find(|f| f["method"] == "turn/start").unwrap()["params"]["input"]
        [0]["text"]
        .as_str()
        .unwrap();
    for safe in [&transcript[..], handoff] {
        assert!(safe.contains("answer ****."));
        for raw in [
            secret,
            credential,
            "short-private-value",
            "another-private-value",
            "example-token",
        ] {
            assert!(!safe.contains(raw));
        }
    }
}

struct DriverPoolRouter {
    endpoint: PoolEndpoint,
    secret: Option<String>,
}

#[async_trait]
impl PoolRouter for DriverPoolRouter {
    async fn acquire(
        &self,
        _req: PoolAcquireRequest,
        _cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        let permit = Arc::new(Semaphore::new(1)).acquire_owned().await.unwrap();
        Ok(PoolLease::new(
            self.endpoint.clone(),
            self.secret.clone().map(Into::into),
            permit,
        ))
    }

    fn report(&self, _endpoint_id: &str, _outcome: EndpointOutcome) {}
}

struct AcpHostAuthMock {
    frames: Arc<Mutex<Vec<Value>>>,
    permission_replies: Arc<Mutex<Vec<Value>>>,
    saw_host_auth_mode: Arc<std::sync::atomic::AtomicBool>,
}

struct AcpHostAuthIo {
    queue: VecDeque<Value>,
    frames: Arc<Mutex<Vec<Value>>>,
    permission_replies: Arc<Mutex<Vec<Value>>>,
    mcp: crate::mcp_http::TestClient,
    sent_permissions: bool,
    host_auth: bool,
}

#[async_trait]
impl CliLauncher for AcpHostAuthMock {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        let host_auth = c.driver.auth_mode == os_pool::CliAuthMode::HostAuth;
        if host_auth {
            self.saw_host_auth_mode.store(true, Ordering::SeqCst);
        }
        Ok(Box::new(AcpHostAuthIo {
            queue: VecDeque::new(),
            frames: self.frames.clone(),
            permission_replies: self.permission_replies.clone(),
            mcp: c.test_client.clone(),
            sent_permissions: false,
            host_auth,
        }))
    }
}

#[async_trait]
impl CliIo for AcpHostAuthIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        self.frames.lock().unwrap().push(f.clone());
        if let Some(method) = f["method"].as_str() {
            let id = &f["id"];
            match method {
                "initialize" => {
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 1,
                            "authMethods": [{ "id": "oauth-personal", "name": "Google" }]
                        }
                    }));
                }
                "authenticate" => {
                    if self.host_auth {
                        panic!("HostAuth ACP must skip interactive authenticate");
                    }
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {}
                    }));
                }
                "session/new" => {
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": "acp-sess-1",
                            "models": { "currentModelId": "gemini-4-neon-high" }
                        }
                    }));
                }
                "session/prompt" => {
                    if !self.sent_permissions {
                        self.sent_permissions = true;
                        // 1) Trusted studio MCP tool call
                        self.queue.push_back(json!({
                            "jsonrpc": "2.0",
                            "id": 9001,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": "acp-sess-1",
                                "toolCall": {
                                    "toolCallId": "tc-studio",
                                    "_meta": { "antigravity": { "mcp": { "server_name": "studio" } } }
                                },
                                "options": [
                                    { "optionId": "allow-1", "kind": "allow_once" },
                                    { "optionId": "reject-1", "kind": "reject_once" }
                                ]
                            }
                        }));
                        // 2) Untrusted external tool call
                        self.queue.push_back(json!({
                            "jsonrpc": "2.0",
                            "id": 9002,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": "acp-sess-1",
                                "toolCall": {
                                    "toolCallId": "tc-shell",
                                    "title": "bash"
                                },
                                "options": [
                                    { "optionId": "allow-2", "kind": "allow_once" },
                                    { "optionId": "reject-2", "kind": "reject_once" }
                                ]
                            }
                        }));
                    }
                    let (_, session) = self
                        .mcp
                        .post(
                            json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{}}),
                            None,
                        )
                        .await?;
                    let _ = self
                        .mcp
                        .post(
                            json!({"jsonrpc":"2.0","method":"tools/call","id":2,"params":{"name":"read","arguments":{}}}),
                            session.as_deref(),
                        )
                        .await?;
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-sess-1",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": "agy acp reply" }
                            }
                        }
                    }));
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "stopReason": "end_turn" }
                    }));
                }
                _ => panic!("unexpected ACP frame {f}"),
            }
        } else if f.get("id").is_some() {
            self.permission_replies.lock().unwrap().push(f);
        }
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        self.queue
            .pop_front()
            .ok_or_else(|| error("acp mock exhausted"))
    }
}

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

struct DshHeadlessMock {
    prompts: Arc<Mutex<Vec<Value>>>,
    saw_api_secret: Arc<Mutex<Option<String>>>,
}

struct DshHeadlessIo {
    queue: VecDeque<Value>,
    prompts: Arc<Mutex<Vec<Value>>>,
    secret_val: Option<String>,
}

#[async_trait]
impl CliLauncher for DshHeadlessMock {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        *self.saw_api_secret.lock().unwrap() =
            c.api_secret.as_ref().map(|s| s.as_str().to_string());
        Ok(Box::new(DshHeadlessIo {
            queue: VecDeque::new(),
            prompts: self.prompts.clone(),
            secret_val: c.api_secret.as_ref().map(|s| s.as_str().to_string()),
        }))
    }
}

#[async_trait]
impl CliIo for DshHeadlessIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        assert_eq!(f["type"], "dsh_prompt");
        self.prompts.lock().unwrap().push(f);
        let secret_leak = self.secret_val.clone().unwrap_or_default();
        self.queue.push_back(json!({
            "type": "session",
            "session_id": "dsh-sess-99"
        }));
        self.queue.push_back(json!({
            "type": "text_delta",
            "delta": format!("dsh reply with {secret_leak}")
        }));
        self.queue.push_back(json!({
            "type": "done",
            "ok": true
        }));
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        self.queue
            .pop_front()
            .ok_or_else(|| error("dsh headless mock exhausted"))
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

struct VerifySteerContinueMock {
    frames: Arc<Mutex<Vec<Value>>>,
    steer_sent: Arc<tokio::sync::Notify>,
}

struct VerifySteerContinueIo {
    queue: VecDeque<Value>,
    frames: Arc<Mutex<Vec<Value>>>,
    steer_sent: Arc<tokio::sync::Notify>,
    pending_recv: bool,
}

#[async_trait]
impl CliLauncher for VerifySteerContinueMock {
    async fn launch(&self, _c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        Ok(Box::new(VerifySteerContinueIo {
            queue: VecDeque::new(),
            frames: self.frames.clone(),
            steer_sent: self.steer_sent.clone(),
            pending_recv: false,
        }))
    }
}

#[async_trait]
impl CliIo for VerifySteerContinueIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        self.frames.lock().unwrap().push(f.clone());
        let id = &f["id"];
        match f["method"].as_str().unwrap_or("") {
            "initialized" => {}
            "initialize" => self.queue.push_back(json!({"id": id, "result": {}})),
            "thread/start" => self
                .queue
                .push_back(json!({"id": id, "result": {"thread": {"id": "session"}}})),
            "turn/start" => {
                self.queue
                    .push_back(json!({"id": id, "result": {"turn": {"id": "turn-active-1"}}}));
                self.queue.push_back(json!({
                    "method": "turn/completed",
                    "params": {"turn": {"id": "turn-active-1", "status": "completed"}}
                }));
            }
            "turn/steer" => {
                // Codex accepts verify steer and continues inside the existing turn without a new turn/started.
                self.queue
                    .push_back(json!({"id": id, "result": {"turnId": "turn-active-1"}}));
                self.pending_recv = true;
                self.steer_sent.notify_waiters();
            }
            "turn/interrupt" => {}
            other => panic!("unexpected frame {other}: {f}"),
        }
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        if let Some(frame) = self.queue.pop_front() {
            return Ok(frame);
        }
        if self.pending_recv {
            std::future::pending::<()>().await;
        }
        Err(error("verify steer mock exhausted"))
    }
}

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

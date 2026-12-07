use super::*;

#[tokio::test]
async fn code_shell_deadline_reaps_the_child_before_releasing_its_write_lease() {
    use os_core::process::AsyncProcessTree;
    use std::{
        net::{SocketAddr, TcpListener},
        process::Stdio,
        time::Duration,
    };
    const TEST: &str =
        "tests::native_turns::code_shell_deadline_reaps_the_child_before_releasing_its_write_lease";
    // The real shell starts this test executable as a descendant. Only that process
    // owns the listening port, so rebinding it at lease release proves the child exited.
    if std::env::var("MERIDIAN_STUDIO").as_deref() == Ok("code")
        && std::path::Path::new("lease-probe.ready-to-run").is_file()
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        std::fs::write(
            "lease-probe.port",
            listener.local_addr().unwrap().to_string(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_secs(30));
        return;
    }

    struct MockShellStudio {
        worktrees_root: std::path::PathBuf,
        cancels: Mutex<std::collections::HashMap<String, CancellationToken>>,
    }

    #[async_trait]
    impl StudioPlugin for MockShellStudio {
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
            Ok(vec![ToolDef {
                name: "code_shell".into(),
                description: "run shell command".into(),
                parameters_schema: json!({"type": "object"}),
                is_write: true,
                is_concurrency_safe: false,
            }])
        }

        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["code:worktree".into()]
        }

        async fn call_tool(
            &self,
            ctx: &StudioSessionCtx,
            call: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            let command = call.arguments["command"]
                .as_str()
                .ok_or_else(|| StudioError::Validation("missing command".into()))?;
            let token = CancellationToken::new();
            self.cancels
                .lock()
                .unwrap()
                .insert(call.call_id.clone(), token.clone());

            let mut cmd = if cfg!(windows) {
                let mut c = tokio::process::Command::new("cmd.exe");
                c.args(["/C", command]);
                c
            } else {
                let mut c = tokio::process::Command::new("sh");
                c.args(["-c", command]);
                c
            };
            cmd.current_dir(&ctx.root_path)
                .env("MERIDIAN_STUDIO", "code")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());

            let mut tree = AsyncProcessTree::spawn(&mut cmd)
                .await
                .map_err(|e| StudioError::Message(e.to_string()))?;

            let res = tokio::select! {
                biased;
                _ = token.cancelled() => {
                    let _ = tree.kill_and_wait().await;
                    Err(StudioError::Message("shell cancelled".into()))
                }
                status = tree.child_mut().wait() => {
                    match status {
                        Ok(s) => Ok(ToolResult {
                            ok: s.success(),
                            content: vec![json!({"type": "text", "text": "done"})],
                            wrote_targets: vec![],
                            workspace_released: false,
                        }),
                        Err(e) => Err(StudioError::Message(e.to_string())),
                    }
                }
            };
            self.cancels.lock().unwrap().remove(&call.call_id);
            res
        }

        async fn cancel_tool(
            &self,
            _: &StudioSessionCtx,
            call_id: &str,
        ) -> Result<(), StudioError> {
            if let Some(token) = self.cancels.lock().unwrap().get(call_id).cloned() {
                token.cancel();
            }
            Ok(())
        }

        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "code".into(),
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
            let wt = self.worktrees_root.join(format!("wt-{}", req.thread_id));
            std::fs::create_dir_all(&wt).map_err(|e| StudioError::Message(e.to_string()))?;
            Ok(WorkspaceHandle {
                handle_id: format!("code:{}", req.thread_id),
                effective_cwd: wt,
                isolation_ref: format!("wt-{}", req.thread_id),
            })
        }

        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    let repo = TestDir::default();
    let worktrees = TestDir::default();
    let code = Arc::new(MockShellStudio {
        worktrees_root: worktrees.0.clone(),
        cancels: Mutex::new(std::collections::HashMap::new()),
    });
    let leases = Arc::new(Leases::default());
    let exe = std::env::current_exe().unwrap();
    #[cfg(windows)]
    let (script, body, command) = (
        "probe.cmd",
        format!("@\"{}\" --exact {TEST} --nocapture\r\n", exe.display()),
        "probe.cmd",
    );
    #[cfg(unix)]
    let (script, body, command) = (
        "probe.sh",
        format!(
            "'{}' --exact {TEST} --nocapture\n",
            exe.display().to_string().replace('\'', "'\\''")
        ),
        "sh probe.sh",
    );
    let stream = ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"shell","function":{
        "name":"code_shell", "arguments":json!({"command":command,"timeout_secs":60}).to_string()
    }}]},"finish_reason":"tool_calls"}]}),
    ) + "data: [DONE]\n\n";
    let f = Fixture::configured(vec![Ok(stream)], false, |cfg, cli, db| {
        cfg.workspaces.insert("ws".into(), repo.0.clone());
        cfg.studios.insert("code".into(), code.clone());
        cli.leases = leases.clone();
        db.with_conn(|c| Ok(c.execute("UPDATE execution_guardrails SET timeout_seconds=30", [])?))
            .unwrap();
    });
    let thread =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "code".into(),
            role_id: "editor".into(),
            title: "shell timeout".into(),
            track: native(),
            employee_id: None,
            parent_thread_id: None,
        })
        .await
        .unwrap()
        .thread_id;
    let cwd = code
        .prepare_workspace(PrepareWorkspaceReq {
            workspace_id: "ws".into(),
            root_path: repo.0.clone(),
            thread_id: thread.clone(),
            role_id: "editor".into(),
        })
        .await
        .unwrap()
        .effective_cwd;
    std::fs::write(cwd.join(script), body).unwrap();
    std::fs::write(cwd.join("lease-probe.ready-to-run"), "").unwrap();

    let mut events = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("run shell")).await.unwrap();
    let address: SocketAddr = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(address) = std::fs::read_to_string(cwd.join("lease-probe.port"))
                .ok()
                .and_then(|s| s.parse().ok())
            {
                break address;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("code_shell descendant started");
    assert!(TcpListener::bind(address).is_err());
    assert!(leases.held.lock().unwrap().contains("code:worktree"));
    let (send, released) = tokio::sync::oneshot::channel();
    *leases.on_release.lock().unwrap() = Some(Box::new(move || {
        send.send(TcpListener::bind(address).is_ok()).unwrap();
    }));
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), released)
            .await
            .unwrap()
            .unwrap(),
        "write lease was released while the shell descendant was alive"
    );
    assert_eq!(finish(&mut events, &turn).await.1, TurnFinishStatus::Failed);
    assert!(leases.held.lock().unwrap().is_empty());
    assert!(
        f.rt.turn_error(&thread, &turn)
            .unwrap()
            .unwrap()
            .contains("timed out after 30 seconds")
    );
}

#[tokio::test]
async fn deadline_waits_for_tool_cleanup_even_after_another_second() {
    use std::time::Duration;
    let cleanup = Arc::new(Semaphore::new(0));
    let studio = Arc::new(Studio {
        block_tool: true.into(),
        finish_cancelled_tool: Some(cleanup.clone()),
        ..Default::default()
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
    let turn = f.rt.send_turn(&thread, input("write")).await.unwrap();
    while !matches!(
        events.recv().await.unwrap(),
        RuntimeEvent::ToolCallStarted { .. }
    ) {}
    assert_eq!(studio.calls.load(Ordering::SeqCst), 1);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::timeout(Duration::from_secs(1), studio.tool_cancelled.cancelled())
        .await
        .unwrap();
    tokio::time::advance(Duration::from_secs(3)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();
    assert!(leases.held.lock().unwrap().contains("resource:a"));
    assert_eq!(
        f.rt.thread_snapshot(&thread)
            .await
            .unwrap()
            .active_turn_id
            .as_deref(),
        Some(turn.as_str())
    );
    cleanup.add_permits(1);
    assert_eq!(finish(&mut events, &turn).await.1, TurnFinishStatus::Failed);
    assert!(leases.held.lock().unwrap().is_empty());
}

#[tokio::test]
async fn stuck_driver_turn_timeout_bounds_execute_and_shutdown() {
    use std::time::Duration;

    struct StuckStudio {
        cancel_called: CancellationToken,
    }

    #[async_trait]
    impl StudioPlugin for StuckStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "Stuck".into(),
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
            // Ignores cancel_tool and hangs forever.
            std::future::pending::<Result<ToolResult, StudioError>>().await
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            self.cancel_called.cancel();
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
            vec!["resource:stuck".into()]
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

    let studio = Arc::new(StuckStudio {
        cancel_called: CancellationToken::new(),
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
    let turn = f.rt.send_turn(&thread, input("stuck")).await.unwrap();
    while !matches!(
        events.recv().await.unwrap(),
        RuntimeEvent::ToolCallStarted { .. }
    ) {}
    assert!(leases.held.lock().unwrap().contains("resource:stuck"));

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::timeout(Duration::from_secs(1), studio.cancel_called.cancelled())
        .await
        .unwrap();
    // Advance past the secondary cleanup grace window (10s).
    tokio::time::advance(Duration::from_secs(12)).await;
    tokio::time::resume();

    assert_eq!(finish(&mut events, &turn).await.1, TurnFinishStatus::Failed);
    assert!(
        f.rt.turn_error(&thread, &turn)
            .unwrap()
            .unwrap()
            .contains("timed out after 30 seconds")
    );
    tokio::time::timeout(Duration::from_secs(2), f.rt.shutdown())
        .await
        .expect("shutdown must not hang on a stuck driver");
    tokio::task::yield_now().await;
    assert!(leases.held.lock().unwrap().is_empty());
}

#[tokio::test]
async fn execution_baseline_is_read_at_turn_start_and_sent_to_both_tracks() {
    let f = Fixture::new(vec![], false);
    let set_baseline = |s: &str| {
        f.db.with_conn(|c| {
            Ok(c.execute(
                "UPDATE execution_guardrails SET execution_baseline=?1 WHERE id=1",
                [s],
            )?)
        })
        .unwrap()
    };
    let thread = f.thread(native()).await;
    let mut events = f.rt.subscribe();
    set_baseline("first baseline");
    let active = f.rt.send_turn(&thread, input("wait")).await.unwrap();
    while !matches!(
        events.recv().await.unwrap(),
        RuntimeEvent::ContextSnapshot { .. }
    ) {}
    let next = f.rt.enqueue_followup(&thread, input("next")).await.unwrap();
    set_baseline("updated baseline");
    f.transport
        .responses
        .lock()
        .unwrap()
        .push_back(Ok(chat("reply")));
    f.rt.cancel(&thread).await.unwrap();
    assert_eq!(
        finish(&mut events, &active).await.1,
        TurnFinishStatus::Cancelled
    );
    assert_eq!(
        finish(&mut events, &next).await.1,
        TurnFinishStatus::Completed
    );
    f.rt.switch_track(&thread, cli()).await.unwrap();
    let external = f.rt.send_turn(&thread, input("handoff")).await.unwrap();
    assert_eq!(
        finish(&mut events, &external).await.1,
        TurnFinishStatus::Completed
    );
    {
        let frames = f.cli.frames.lock().unwrap();
        let prompt = frames.iter().find(|f| f["method"] == "turn/start").unwrap();
        assert!(
            prompt["params"]["input"][0]["text"]
                .as_str()
                .unwrap()
                .contains("updated baseline")
        );
    }
    set_baseline("  \t");
    f.rt.switch_track(&thread, native()).await.unwrap();
    f.transport
        .responses
        .lock()
        .unwrap()
        .push_back(Ok(chat("reply")));
    let blank = f.rt.send_turn(&thread, input("blank")).await.unwrap();
    assert_eq!(
        finish(&mut events, &blank).await.1,
        TurnFinishStatus::Completed
    );
    let requests = f.transport.requests.lock().unwrap();
    let systems: Vec<_> = requests
        .iter()
        .map(|r| r.1["messages"][0]["content"].as_str().unwrap())
        .collect();
    assert_eq!(
        systems,
        [
            "system\nfirst baseline\nguide\nstate",
            "system\nupdated baseline\nguide\nstate",
            "system\nguide\nstate"
        ]
    );
}

#[tokio::test]
async fn git_worktree_manifest_and_release_flag_control_rebinding() {
    let project = TestDir::default();
    let worktree = TestDir::default();
    let studio = Arc::new(Studio {
        worktree: Some(worktree.0.clone()),
        ..Default::default()
    });
    let release = ev(json!({"choices":[{
        "delta":{"tool_calls":[{"index":0,"id":"release","function":{
            "name":"write","arguments":json!({"release":true}).to_string()
        }}]},"finish_reason":"tool_calls"
    }]}))
        + "data: [DONE]\n\n";
    let f = Fixture::configured(
        vec![Ok(release), Ok(tool_stream()), Ok(chat("ok"))],
        false,
        |cfg, _, _| {
            cfg.workspaces.insert("ws".into(), project.0.clone());
            cfg.studios.insert("studio".into(), studio.clone());
        },
    );
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&tid, input("release and write"))
            .await
            .unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    assert_eq!(studio.preparations.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn panicking_write_releases_leases_and_preserves_the_tool_reply() {
    let leases = Arc::new(Leases::default());
    let f = Fixture::configured(
        vec![Ok(tool_stream()), Ok(chat("next"))],
        false,
        |_, cli, _| {
            cli.leases = leases.clone();
        },
    );
    f.studio.panic_next_tool.store(true, Ordering::SeqCst);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let failed = f.rt.send_turn(&tid, input("write")).await.unwrap();
    let queued = f.rt.send_turn(&tid, input("next")).await.unwrap();
    assert_eq!(finish(&mut rx, &failed).await.1, TurnFinishStatus::Failed);
    assert!(leases.held.lock().unwrap().is_empty());
    assert_eq!(
        finish(&mut rx, &queued).await.1,
        TurnFinishStatus::Completed
    );
    assert!(matches!(
        &f.rt.transcript(&tid).unwrap().messages[2],
        CanonicalMessage::Tool { result, .. } if !result.ok
    ));
}

#[tokio::test]
async fn image_attachments_are_opened_only_under_the_workspace() {
    let project = TestDir::default();
    let outside = TestDir::default();
    for p in [&project.0, &outside.0] {
        std::fs::write(p.join("image.png"), b"\x89PNG\r\n\x1a\nsample").unwrap();
    }
    let has_link = directory_link(&outside.0, &project.0.join("link"));
    let f = Fixture::configured(vec![Ok(chat("seen"))], false, |cfg, _, _| {
        cfg.workspaces.insert("ws".into(), project.0.clone());
    });
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    for (path, status) in [
        (
            outside.0.join("image.png").to_str().unwrap(),
            TurnFinishStatus::Failed,
        ),
        ("../image.png", TurnFinishStatus::Failed),
        ("link/image.png", TurnFinishStatus::Failed),
        ("image.png", TurnFinishStatus::Completed),
    ] {
        if path == "link/image.png" && !has_link {
            continue;
        }
        let mut msg = input("image");
        msg.image_paths = vec![path.into()];
        let turn = f.rt.send_turn(&tid, msg).await.unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, status);
    }
    let requests = f.transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].1.to_string().contains("data:image/png;base64,"));
}

#[tokio::test]
async fn scoped_gate_consumes_token_and_checks_role_and_lease_before_write() {
    let studio = Arc::new(Studio::default());
    let leases = Arc::new(Leases::default());
    let cfg = ScopedMcpGateConfig {
        session_token: "bootstrap".into(),
        thread_id: "thread".into(),
        studio_id: "studio".into(),
        workspace_id: "ws".into(),
        max_verify_steer_retries: 1,
    };
    let mut gate = ScopedMcpGate::new(
        cfg,
        ctx(),
        studio.clone(),
        leases.clone(),
        Some(HashSet::from(["write".into()])),
        broadcast::channel(32).0,
        "turn".into(),
        10,
    )
    .unwrap();
    assert!(gate.list_tools().await.is_err());
    assert!(gate.authenticate("invalid").is_err());
    gate.authenticate("bootstrap").unwrap();
    assert!(gate.authenticate("bootstrap").is_err());
    assert_eq!(gate.list_tools().await.unwrap().len(), 1);
    let mut forbidden = call();
    forbidden.name = "read".into();
    assert!(gate.call_tool(forbidden).await.is_err());
    leases.deny.store(true, Ordering::SeqCst);
    assert!(gate.call_tool(call()).await.is_err());
    assert_eq!(studio.calls.load(Ordering::SeqCst), 0);
    assert!(!gate.has_writes());
    leases.deny.store(false, Ordering::SeqCst);
    let r = gate.call_tool(call()).await.unwrap();
    gate.call_tool(call()).await.unwrap();
    assert_eq!(studio.calls.load(Ordering::SeqCst), 1);
    assert!(gate.has_writes());
    assert!(
        r.content.last().unwrap()["text"]
            .as_str()
            .unwrap()
            .ends_with("</studio_state_delta>")
    );
    assert!(leases.held.lock().unwrap().contains("resource:a"));
    studio.fail_verify.store(2, Ordering::SeqCst);
    assert!(
        gate.verify_completed()
            .await
            .unwrap()
            .unwrap()
            .contains("fix a")
    );
    assert!(gate.verify_completed().await.is_err());
    assert_eq!(studio.targets.lock().unwrap()[0], vec!["a"]);
    gate.release().await.unwrap();
    assert!(leases.held.lock().unwrap().is_empty());
}

#[tokio::test]
async fn native_failover_reuses_history_and_records_one_success() {
    let f = Fixture::new(vec![Err(429), Ok(chat("ok"))], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("hello")).await.unwrap();
    let mut snapshots = vec![];
    let mut failovers = vec![];
    let mut recorded = 0;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match rx.recv().await.unwrap() {
                RuntimeEvent::ContextSnapshot { breakdown, .. } => {
                    snapshots.push(breakdown.total_tokens)
                }
                RuntimeEvent::PoolFailover {
                    from_endpoint,
                    to_endpoint,
                    ..
                } => failovers.push((from_endpoint, to_endpoint)),
                RuntimeEvent::UsageRecorded { .. } => {
                    assert_eq!(snapshots.len(), 2);
                    recorded += 1;
                }
                RuntimeEvent::TurnCompleted {
                    status, turn_id, ..
                } => {
                    assert_eq!(turn_id, turn);
                    assert_eq!(status, TurnFinishStatus::Completed);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(recorded, 1);
    assert_eq!(failovers, vec![(String::from("a"), String::from("b"))]);
    assert_eq!(snapshots[0], snapshots[1]);
    let sent = f.transport.requests.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0].0, sent[1].0);
    assert_eq!(sent[0].1, sent[1].1);
    assert!(
        f.router.requests.lock().unwrap()[1]
            .exclude_endpoint_ids
            .contains("a")
    );
    let store = f.store.0.lock().unwrap();
    assert_eq!(store.len(), 1);
    let row = &store[0];
    assert_eq!(row.endpoint_id, "b");
    assert_eq!(
        (row.input_tokens, row.output_tokens, row.reasoning_tokens),
        (8, 5, 2)
    );
    assert!(row.ttft_ms.is_some() && row.stream_duration_ms.is_some());
    assert!(row.context.as_ref().unwrap().tools_schema > 0);
    assert!(row.dedupe_key.contains(&turn));
    assert_eq!(f.rt.transcript(&thread).unwrap().messages.len(), 2);
}

#[tokio::test]
async fn telemetry_measures_first_token_and_generation_interval() {
    let stream = ev(json!({"choices":[{"delta":{"content":"first"}}]})) + &chat("last");
    let f = Fixture::new(vec![Ok(stream)], false);
    f.transport.paced.store(true, Ordering::SeqCst);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("measure")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let store = f.store.0.lock().unwrap();
    let call = &store[0];
    assert!(call.ttft_ms.unwrap() >= 5);
    let ms = call.stream_duration_ms.unwrap();
    assert!(ms >= 5);
    let tps = call.stream_tok_per_sec.unwrap();
    let elapsed_ms = call.output_tokens as f64 * 1000.0 / tps;
    assert!((elapsed_ms - ms as f64).abs() < 1.01);
}

#[tokio::test]
async fn native_write_pins_endpoint_and_forbids_retry() {
    let f = Fixture::new(vec![Ok(tool_stream()), Err(503), Ok(chat("wrong"))], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("write")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 1);
    assert_eq!(f.router.requests.lock().unwrap().len(), 2);
    let sent = f.transport.requests.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0, sent[1].0);
    assert_eq!(sent[1].1["messages"][3]["role"], "tool");
    assert_eq!(f.store.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn reacquired_lease_on_another_endpoint_cannot_send_after_a_write() {
    let f = Fixture::new(vec![Ok(tool_stream()), Ok(chat("wrong endpoint"))], false);
    f.router.routes.lock().unwrap().extend(["a", "b"]);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("write")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(f.router.requests.lock().unwrap().len(), 2);
    assert_eq!(f.transport.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_read_after_a_write_keeps_the_endpoint_pinned() {
    let read = tool_stream()
        .replace("\"write\"", "\"read\"")
        .replace("\"id\":\"c\"", "\"id\":\"r\"");
    let f = Fixture::new(
        vec![Ok(tool_stream()), Ok(read), Err(429), Ok(chat("finished"))],
        false,
    );
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&thread, input("write then inspect"))
            .await
            .unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    let requests = f.transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|r| r.0 == requests[0].0));
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 2);
    assert_eq!(f.store.0.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn cancellation_interrupts_a_pending_transport() {
    let f = Fixture::new(vec![], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let id = f.rt.send_turn(&thread, input("wait")).await.unwrap();
    loop {
        if matches!(
            rx.recv().await.unwrap(),
            RuntimeEvent::ContextSnapshot { .. }
        ) {
            break;
        }
    }
    f.rt.cancel(&thread).await.unwrap();
    assert_eq!(finish(&mut rx, &id).await.1, TurnFinishStatus::Cancelled);
    assert!(f.store.0.lock().unwrap().is_empty());
}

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

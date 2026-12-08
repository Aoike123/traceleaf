use super::*;

#[tokio::test]
async fn code_shell_deadline_reaps_the_child_before_releasing_its_write_lease() {
    use os_core::process::AsyncProcessTree;
    use std::{
        net::{SocketAddr, TcpListener},
        process::Stdio,
        time::Duration,
    };
    const TEST: &str = "tests::native_turns::deadlines_and_cleanup::code_shell_deadline_reaps_the_child_before_releasing_its_write_lease";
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
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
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
    // The stuck writer task ignores cancellation and never exits, so it must retain its write lease
    // rather than releasing it under an active write.
    assert!(leases.held.lock().unwrap().contains("resource:stuck"));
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

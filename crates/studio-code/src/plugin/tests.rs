use super::*;

fn ctx() -> StudioSessionCtx {
    StudioSessionCtx {
        studio_id: "code".into(),
        workspace_id: "ws-1".into(),
        root_path: std::env::temp_dir(),
        thread_id: "thr-1".into(),
        role_id: "architect".into(),
        focus_json: None,
    }
}

#[test]
fn manifest_is_unchanged() {
    let studio = CodeStudio::new();
    let manifest = studio.manifest();
    assert_eq!(manifest.id, "code");
    assert_eq!(manifest.label, "Code Studio");
    assert_eq!(manifest.icon, "code");
    assert_eq!(manifest.concurrency_mode, ConcurrencyMode::GitWorktree);
    assert_eq!(manifest.cost_unit_label.as_deref(), Some("PR / Branch"));
}

#[test]
fn default_backend_is_the_pipes_runner() {
    assert_eq!(CodeStudio::new().pty_backend_id(), "command-pipes");
}

#[tokio::test]
async fn pending_shell_cancellation_is_scoped_to_the_thread_and_call() {
    let studio = CodeStudio::new();
    let ctx = ctx();
    let key = (ctx.thread_id.clone(), "shared".to_owned());
    let first = ShellCall::register(&studio.shells, key.clone()).unwrap();
    let sibling =
        ShellCall::register(&studio.shells, (ctx.thread_id.clone(), "other".into())).unwrap();
    let other_thread =
        ShellCall::register(&studio.shells, ("other".into(), "shared".into())).unwrap();
    studio.cancel_tool(&ctx, "shared").await.unwrap();
    let spec = crate::pty::PtySpawnSpec::new("unused", ctx.root_path);
    let err = studio
        .pty
        .run_cancellable(&spec, first.token())
        .unwrap_err();
    assert!(err.to_string().contains("cancelled"));
    sibling.token().check().unwrap();
    other_thread.token().check().unwrap();
    drop(first);
    ShellCall::register(&studio.shells, key)
        .unwrap()
        .token()
        .check()
        .unwrap();
}

#[test]
fn lease_keys_delegate_to_tools() {
    let studio = CodeStudio::new();
    let keys = studio.resolve_lease_keys("code_edit", &json!({ "path": "src/a.rs" }));
    assert_eq!(keys, vec!["code:file:src/a.rs"]);
    assert!(
        studio
            .resolve_lease_keys("code_read", &json!({ "path": "a.rs" }))
            .is_empty()
    );
}

#[test]
fn handle_id_matches_supervisor() {
    assert_eq!(CodeStudio::handle_id(&ctx()), "code:thr-1");
}

#[test]
fn unknown_tool_is_reported_as_invalid_argument() {
    let studio = CodeStudio::new();
    let call = ToolCall {
        call_id: "c1".into(),
        name: "code_nope".into(),
        arguments: json!({}),
    };
    let err = studio.dispatch(&ctx(), &call, None).unwrap_err();
    assert_eq!(err.kind(), "invalid_argument");
}

#[test]
fn with_config_keeps_supervisor_config() {
    let studio = CodeStudio::with_config(
        GitRunner::default(),
        WorktreeConfig {
            root: std::env::temp_dir().join("meridian-worktrees-test"),
            ..Default::default()
        },
    );
    assert!(
        studio
            .supervisor()
            .config()
            .root
            .ends_with("meridian-worktrees-test")
    );
}

#[tokio::test]
async fn poisoned_shell_registry_returns_error_instead_of_panicking() {
    let studio = CodeStudio::new();
    let ctx = ctx();
    let kept = ShellCall::register(&studio.shells, (ctx.thread_id.clone(), "kept".into()))
        .expect("register before poison");

    let shells = studio.shells.clone();
    let handle = std::thread::spawn(move || {
        shells.poison();
    });
    assert!(handle.join().is_err());

    let err = ShellCall::register(&studio.shells, (ctx.thread_id.clone(), "new".into()))
        .err()
        .expect("poisoned register must return Err");
    assert!(err.to_string().contains("poisoned"));

    let cancel_err = studio
        .cancel_tool(&ctx, "kept")
        .await
        .expect_err("poisoned cancel_tool must return Err");
    assert!(cancel_err.to_string().contains("poisoned"));

    // Dropping an existing ShellCall recovers poison without panicking in Drop.
    drop(kept);
}

#[test]
fn dispatch_code_shell_without_registration_returns_invalid_argument() {
    let dir = std::env::temp_dir().join(format!(
        "meridian-plugin-shell-reg-{}-{}",
        std::process::id(),
        crate::worktree::now_ms()
    ));
    let repo_dir = dir.join("repo");
    let wt_root = dir.join("wt-root");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&wt_root).unwrap();
    let git = GitRunner::default();
    git.run_ok(&repo_dir, ["init"]).unwrap();

    let studio = CodeStudio::with_config(
        git,
        WorktreeConfig {
            root: wt_root,
            ..Default::default()
        },
    );
    let ctx = StudioSessionCtx {
        studio_id: "code".into(),
        workspace_id: "ws-1".into(),
        root_path: repo_dir.clone(),
        thread_id: "thr-unreg".into(),
        role_id: "architect".into(),
        focus_json: None,
    };
    studio
        .supervisor()
        .prepare(&PrepareWorkspaceReq {
            workspace_id: ctx.workspace_id.clone(),
            root_path: repo_dir,
            thread_id: ctx.thread_id.clone(),
            role_id: ctx.role_id.clone(),
        })
        .unwrap();

    let call = ToolCall {
        call_id: "c-shell".into(),
        name: "code_shell".into(),
        arguments: json!({ "command": "echo hi" }),
    };
    let err = studio.dispatch(&ctx, &call, None).unwrap_err();
    assert_eq!(err.kind(), "invalid_argument");

    let _ = studio.supervisor().release_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resolve_lease_keys_handles_unmatched_absolute_path_without_panicking() {
    let studio = CodeStudio::new();
    let outside = std::env::temp_dir().join("outside-worktree/file.rs");
    let keys = studio.resolve_lease_keys(
        "code_write",
        &json!({ "path": outside.to_string_lossy().to_string() }),
    );
    assert!(keys.is_empty());
}

#[tokio::test]
async fn shutdown_completes_cleanly() {
    let studio = CodeStudio::new();
    studio.shutdown().await.unwrap();
}

#[tokio::test]
async fn shutdown_closes_admission_and_drains_blocking_shell_before_releasing_worktrees() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct BlockingMockPty {
        supervisor: Arc<WorktreeSupervisor>,
        handle_id: String,
        started_tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        events: std::sync::Mutex<Vec<&'static str>>,
        pty_shutdown_called: AtomicBool,
    }

    impl PtyBackend for BlockingMockPty {
        fn id(&self) -> &'static str {
            "mock-blocking"
        }

        fn allocates_pty(&self) -> bool {
            false
        }

        fn run(
            &self,
            _spec: &crate::pty::PtySpawnSpec,
        ) -> crate::CodeResult<crate::pty::PtyOutput> {
            unreachable!("code_shell must use run_cancellable")
        }

        fn run_cancellable(
            &self,
            _spec: &crate::pty::PtySpawnSpec,
            cancel: &crate::pty::PtyCancellation,
        ) -> crate::CodeResult<crate::pty::PtyOutput> {
            if let Some(tx) = self.started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            while cancel.check().is_ok() {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            // Worktree MUST still exist and be registered until this one-shot shell finishes draining!
            let record = self
                .supervisor
                .record(&self.handle_id)
                .expect("worktree released prematurely before shell drained");
            assert!(
                record.worktree_path.is_dir(),
                "worktree directory deleted before shell drained"
            );
            assert!(
                !self.pty_shutdown_called.load(Ordering::Acquire),
                "pty.shutdown() ran before one-shot shell drained"
            );
            self.events.lock().unwrap().push("shell_drained");
            cancel.check()?;
            unreachable!()
        }

        fn spawn(
            &self,
            _spec: &crate::pty::PtySpawnSpec,
        ) -> crate::CodeResult<(
            crate::pty::PtySession,
            std::sync::mpsc::Receiver<crate::pty::PtyEvent>,
        )> {
            unreachable!()
        }

        fn kill(&self, _session_id: &str) -> crate::CodeResult<()> {
            Ok(())
        }

        fn shutdown(&self) {
            self.pty_shutdown_called.store(true, Ordering::Release);
            self.events.lock().unwrap().push("pty_shutdown");
        }
    }

    let dir = std::env::temp_dir().join(format!(
        "meridian-shutdown-drain-{}-{}",
        std::process::id(),
        crate::worktree::now_ms()
    ));
    let repo_dir = dir.join("repo");
    let wt_root = dir.join("wt-root");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&wt_root).unwrap();
    let git = GitRunner::default();
    git.run_ok(&repo_dir, ["init"]).unwrap();
    git.run_ok(&repo_dir, ["config", "user.email", "t@example.invalid"])
        .unwrap();
    git.run_ok(&repo_dir, ["config", "user.name", "T"]).unwrap();
    git.run_ok(&repo_dir, ["config", "commit.gpgsign", "false"])
        .unwrap();
    std::fs::write(repo_dir.join("a.txt"), "a\n").unwrap();
    git.run_ok(&repo_dir, ["add", "-A"]).unwrap();
    git.run_ok(&repo_dir, ["commit", "-m", "init"]).unwrap();

    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let mut studio = CodeStudio::with_config(
        git,
        WorktreeConfig {
            root: wt_root,
            ..Default::default()
        },
    );
    let mock_pty = Arc::new(BlockingMockPty {
        supervisor: studio.supervisor.clone(),
        handle_id: "code:thr-drain".into(),
        started_tx: std::sync::Mutex::new(Some(started_tx)),
        events: std::sync::Mutex::new(Vec::new()),
        pty_shutdown_called: AtomicBool::new(false),
    });
    studio.pty = mock_pty.clone();

    let ctx = StudioSessionCtx {
        studio_id: "code".into(),
        workspace_id: "ws-drain".into(),
        root_path: repo_dir.clone(),
        thread_id: "thr-drain".into(),
        role_id: "architect".into(),
        focus_json: None,
    };
    let handle = studio
        .prepare_workspace(PrepareWorkspaceReq {
            workspace_id: ctx.workspace_id.clone(),
            root_path: repo_dir.clone(),
            thread_id: ctx.thread_id.clone(),
            role_id: ctx.role_id.clone(),
        })
        .await
        .unwrap();
    assert!(handle.effective_cwd.is_dir());

    let studio_shell = studio.clone();
    let ctx_shell = ctx.clone();
    let shell_task = tokio::spawn(async move {
        studio_shell
            .call_tool(
                &ctx_shell,
                ToolCall {
                    call_id: "shell-blocking".into(),
                    name: "code_shell".into(),
                    arguments: json!({ "command": "sleep 60" }),
                },
            )
            .await
    });

    started_rx.await.unwrap();

    // Initiate shutdown while the blocking shell call is in flight.
    let studio_shutdown = studio.clone();
    let shutdown_task = tokio::spawn(async move { studio_shutdown.shutdown().await });

    // Wait until admission is closed (happens synchronously on shutdown entry).
    while !studio.gate.is_shutting_down() {
        tokio::task::yield_now().await;
    }

    // New tool and prepare_workspace calls must be rejected immediately.
    let rejected_tool = studio
        .call_tool(
            &ctx,
            ToolCall {
                call_id: "after-shutdown".into(),
                name: "code_read".into(),
                arguments: json!({ "path": "a.txt" }),
            },
        )
        .await
        .unwrap_err();
    assert!(rejected_tool.to_string().contains("shutting down"));

    let rejected_prepare = studio
        .prepare_workspace(PrepareWorkspaceReq {
            workspace_id: ctx.workspace_id.clone(),
            root_path: repo_dir.clone(),
            thread_id: "thr-after".into(),
            role_id: ctx.role_id.clone(),
        })
        .await
        .unwrap_err();
    assert!(rejected_prepare.to_string().contains("shutting down"));

    shutdown_task.await.unwrap().unwrap();
    let shell_err = shell_task.await.unwrap().unwrap_err();
    assert!(shell_err.to_string().contains("cancelled"));

    assert_eq!(
        *mock_pty.events.lock().unwrap(),
        vec!["shell_drained", "pty_shutdown"]
    );
    assert!(studio.supervisor.record("code:thr-drain").is_none());
    assert!(!handle.effective_cwd.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn shutdown_cancels_and_drains_real_blocking_command_pty_shell() {
    let dir = std::env::temp_dir().join(format!(
        "meridian-real-shutdown-{}-{}",
        std::process::id(),
        crate::worktree::now_ms()
    ));
    let repo_dir = dir.join("repo");
    let wt_root = dir.join("wt-root");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&wt_root).unwrap();
    let git = GitRunner::default();
    git.run_ok(&repo_dir, ["init"]).unwrap();
    git.run_ok(&repo_dir, ["config", "user.email", "t@example.invalid"])
        .unwrap();
    git.run_ok(&repo_dir, ["config", "user.name", "T"]).unwrap();
    git.run_ok(&repo_dir, ["config", "commit.gpgsign", "false"])
        .unwrap();
    std::fs::write(repo_dir.join("a.txt"), "a\n").unwrap();
    git.run_ok(&repo_dir, ["add", "-A"]).unwrap();
    git.run_ok(&repo_dir, ["commit", "-m", "init"]).unwrap();

    let studio = CodeStudio::with_config(
        git,
        WorktreeConfig {
            root: wt_root,
            ..Default::default()
        },
    );
    let ctx = StudioSessionCtx {
        studio_id: "code".into(),
        workspace_id: "ws-real-drain".into(),
        root_path: repo_dir.clone(),
        thread_id: "thr-real-drain".into(),
        role_id: "architect".into(),
        focus_json: None,
    };
    let handle = studio
        .prepare_workspace(PrepareWorkspaceReq {
            workspace_id: ctx.workspace_id.clone(),
            root_path: repo_dir.clone(),
            thread_id: ctx.thread_id.clone(),
            role_id: ctx.role_id.clone(),
        })
        .await
        .unwrap();

    #[cfg(windows)]
    let cmd = "ping -n 30 127.0.0.1 >nul";
    #[cfg(not(windows))]
    let cmd = "sleep 30";

    let studio_shell = studio.clone();
    let ctx_shell = ctx.clone();
    let shell_task = tokio::spawn(async move {
        studio_shell
            .call_tool(
                &ctx_shell,
                ToolCall {
                    call_id: "real-blocking".into(),
                    name: "code_shell".into(),
                    arguments: json!({ "command": cmd, "timeout_secs": 30 }),
                },
            )
            .await
    });

    // Wait until the one-shot shell call is registered in `studio.shells`.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while studio.shells.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for shell registration"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    // Give the spawned process a moment to start so shutdown exercises live tree termination.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    studio.shutdown().await.unwrap();
    let shell_err = shell_task.await.unwrap().unwrap_err();
    assert!(
        shell_err.to_string().contains("cancelled")
            || shell_err.to_string().contains("shutting down"),
        "unexpected shell error: {shell_err}"
    );
    assert!(studio.supervisor.records().is_empty());
    assert!(!handle.effective_cwd.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn shutdown_with_expired_deadline_retains_worktree_lock_and_reports_unreaped_shell() {
    let dir = std::env::temp_dir().join(format!(
        "meridian-code-shutdown-timeout-{}-{}",
        std::process::id(),
        crate::worktree::now_ms()
    ));
    let repo_dir = dir.join("repo");
    let wt_root = dir.join("wt-root");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&wt_root).unwrap();
    let git = GitRunner::default();
    git.run_ok(&repo_dir, ["init"]).unwrap();
    git.run_ok(&repo_dir, ["config", "user.email", "t@example.invalid"])
        .unwrap();
    git.run_ok(&repo_dir, ["config", "user.name", "T"]).unwrap();
    git.run_ok(&repo_dir, ["config", "commit.gpgsign", "false"])
        .unwrap();
    std::fs::write(repo_dir.join("a.txt"), "a\n").unwrap();
    git.run_ok(&repo_dir, ["add", "-A"]).unwrap();
    git.run_ok(&repo_dir, ["commit", "-m", "init"]).unwrap();

    let studio = CodeStudio::with_config(
        git,
        WorktreeConfig {
            root: wt_root,
            ..Default::default()
        },
    );
    let ctx = StudioSessionCtx {
        studio_id: "code".into(),
        workspace_id: "ws-timeout".into(),
        root_path: repo_dir.clone(),
        thread_id: "thr-timeout".into(),
        role_id: "architect".into(),
        focus_json: None,
    };
    let handle = studio
        .prepare_workspace(PrepareWorkspaceReq {
            workspace_id: ctx.workspace_id.clone(),
            root_path: repo_dir,
            thread_id: ctx.thread_id.clone(),
            role_id: ctx.role_id.clone(),
        })
        .await
        .unwrap();

    #[cfg(windows)]
    let cmd = "ping -n 30 127.0.0.1 >nul";
    #[cfg(not(windows))]
    let cmd = "sleep 30";

    let studio_shell = studio.clone();
    let ctx_shell = ctx.clone();
    let shell_task = tokio::spawn(async move {
        studio_shell
            .call_tool(
                &ctx_shell,
                ToolCall {
                    call_id: "timeout-blocking".into(),
                    name: "code_shell".into(),
                    arguments: json!({ "command": cmd, "timeout_secs": 30 }),
                },
            )
            .await
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while studio.shells.is_empty() {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let err = studio
        .shutdown_with_timeout(std::time::Duration::ZERO)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("un-reaped") || err.to_string().contains("retained"),
        "unexpected shutdown timeout error: {err}"
    );
    assert!(studio.supervisor.has_active_lock(&handle.handle_id));
    assert!(handle.effective_cwd.exists());

    // Now perform full bounded shutdown to clean up child and release worktree.
    let _ = studio
        .shutdown_with_timeout(std::time::Duration::from_secs(10))
        .await;
    let _ = shell_task.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn shutdown_threads_deadline_into_repo_lock_release_and_retries_cleanly() {
    let dir = std::env::temp_dir().join(format!(
        "meridian-code-repo-lock-deadline-{}-{}",
        std::process::id(),
        crate::worktree::now_ms()
    ));
    let repo_dir = dir.join("repo");
    let wt_root = dir.join("wt-root");
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&wt_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let git = GitRunner::default();
    git.run_ok(&repo_dir, ["init"]).unwrap();
    git.run_ok(&repo_dir, ["config", "user.email", "t@example.invalid"])
        .unwrap();
    git.run_ok(&repo_dir, ["config", "user.name", "T"]).unwrap();
    git.run_ok(&repo_dir, ["config", "commit.gpgsign", "false"])
        .unwrap();
    std::fs::write(repo_dir.join("a.txt"), "a\n").unwrap();
    git.run_ok(&repo_dir, ["add", "-A"]).unwrap();
    git.run_ok(&repo_dir, ["commit", "-m", "init"]).unwrap();

    let studio = CodeStudio::with_config(
        git,
        WorktreeConfig {
            root: wt_root,
            data_dir: Some(data_dir),
            ..Default::default()
        },
    );
    let handle = studio
        .prepare_workspace(PrepareWorkspaceReq {
            workspace_id: "ws-lock-dl".into(),
            root_path: repo_dir.clone(),
            thread_id: "thr-lock-dl".into(),
            role_id: "architect".into(),
        })
        .await
        .unwrap();

    // Hold the repository file lock externally to force `release_all_with_deadline` timeout.
    let common_dir = studio.supervisor.canonical_common_dir(&repo_dir).unwrap();
    let repo_lock_path = studio.supervisor.repo_lock_path(&common_dir);
    let external_repo_lock = os_core::locks::acquire_file_lock(&repo_lock_path).unwrap();

    let started = Instant::now();
    let err = studio
        .shutdown_with_timeout(Duration::from_millis(120))
        .await
        .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "shutdown must respect bounded deadline while repo lock is held (elapsed: {:?})",
        started.elapsed()
    );
    assert!(err.to_string().contains("releasing worktrees"));
    assert!(studio.supervisor.has_active_lock(&handle.handle_id));

    drop(external_repo_lock);
    studio
        .shutdown_with_timeout(Duration::from_secs(5))
        .await
        .expect("retry shutdown after repo lock release must succeed");
    assert!(!studio.supervisor.has_active_lock(&handle.handle_id));
    assert!(studio.supervisor.records().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

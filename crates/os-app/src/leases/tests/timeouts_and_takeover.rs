use super::*;

#[tokio::test]
async fn call_write_timeout_keeps_writer_lease_held_until_barrier_exits() {
    use tokio::sync::Notify;

    struct BarrierStudio {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl StudioPlugin for BarrierStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "block".into(),
                label: "Block".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![])
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["shared:doc".into()]
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            call: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            if call.call_id == "writer_1" {
                self.started.notify_waiters();
                self.release.notified().await;
            }
            Ok(ToolResult {
                ok: true,
                content: vec![],
                wrote_targets: vec!["shared:doc".into()],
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

    let db = OsDb::open_in_memory().unwrap();
    let now = now_ms();
    let dir = std::env::temp_dir().join(format!(
        "meridian-lease-writer-bound-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_wb', 'block', ?1, 'wb', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_w1', 'ws_wb', 'block', 'editor', 't1', '{}', 'idle', ?1, ?1),
                    ('thr_w2', 'ws_wb', 'block', 'editor', 't2', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let plugin = Arc::new(BarrierStudio {
        started: started.clone(),
        release: release.clone(),
    });
    let mut registry = StudioRegistry::new();
    registry.register(plugin.clone());
    let leases = Arc::new(StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(registry),
    ));

    let ctx1 = StudioSessionCtx {
        studio_id: "block".into(),
        workspace_id: "ws_wb".into(),
        root_path: dir.clone(),
        thread_id: "thr_w1".into(),
        role_id: "editor".into(),
        focus_json: None,
    };
    let ctx2 = StudioSessionCtx {
        studio_id: "block".into(),
        workspace_id: "ws_wb".into(),
        root_path: dir.clone(),
        thread_id: "thr_w2".into(),
        role_id: "editor".into(),
        focus_json: None,
    };

    let leases1 = leases.clone();
    let plugin1 = plugin.clone();
    let started_wait = started.notified();
    tokio::pin!(started_wait);
    started_wait.as_mut().enable();
    let mut caller_fut = Box::pin(leases1.call_write(
        plugin1,
        &ctx1,
        ToolCall {
            call_id: "writer_1".into(),
            name: "write".into(),
            arguments: json!({}),
        },
    ));
    tokio::select! {
        _ = &mut caller_fut => panic!("writer_1 should block on barrier"),
        () = &mut started_wait => {}
    }
    // Time out / drop the outer caller future while writer_1 is blocked at the barrier.
    assert!(
        tokio::time::timeout(Duration::from_millis(25), caller_fut)
            .await
            .is_err()
    );

    // Second writer cannot acquire while writer_1 is still executing.
    let conflict = leases
        .call_write(
            plugin.clone(),
            &ctx2,
            ToolCall {
                call_id: "writer_2_blocked".into(),
                name: "write".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(conflict, AppError::Conflict(_)),
        "got {conflict:?}"
    );

    // Release writer_1 and confirm writer_2 can acquire immediately after writer_1 exits.
    release.notify_waiters();
    let mut acquired_after = None;
    for _ in 0..50 {
        if lock_state(&leases.active_call_leases()).is_empty() {
            acquired_after = Some(
                leases
                    .call_write(
                        plugin.clone(),
                        &ctx2,
                        ToolCall {
                            call_id: "writer_2_ok".into(),
                            name: "write".into(),
                            arguments: json!({}),
                        },
                    )
                    .await,
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let res = acquired_after
        .unwrap_or_else(|| {
            let active = lock_state(&leases.active_call_leases()).clone();
            panic!("writer_1 should release lease after unblocking; active={active:?}");
        })
        .unwrap();
    assert!(res.ok);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn heartbeat_loss_cancels_active_writer_and_takeover_awaits_writer_exit() {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use tokio::sync::Notify;

    struct FencedCancelStudio {
        call_num: AtomicUsize,
        w1_entered: Notify,
        w1_cancel_seen: AtomicBool,
        w1_cancel_release: Notify,
        w1_exit_release: Notify,
        w2_entered_while_w1_active: AtomicBool,
        w1_exited: AtomicBool,
    }

    #[async_trait]
    impl StudioPlugin for FencedCancelStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "block".into(),
                label: "Block".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![])
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["fenced:res".into()]
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            call: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            let idx = self.call_num.fetch_add(1, Ordering::SeqCst) + 1;
            if idx == 1 {
                self.w1_entered.notify_waiters();
                self.w1_exit_release.notified().await;
                self.w1_exited.store(true, Ordering::SeqCst);
            } else if !self.w1_exited.load(Ordering::SeqCst) {
                self.w2_entered_while_w1_active
                    .store(true, Ordering::SeqCst);
            }
            Ok(ToolResult {
                ok: true,
                content: vec![],
                wrote_targets: vec![call.call_id],
                workspace_released: false,
            })
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            self.w1_cancel_seen.store(true, Ordering::SeqCst);
            self.w1_cancel_release.notified().await;
            self.w1_exited.store(true, Ordering::SeqCst);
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

    let db = OsDb::open_in_memory().unwrap();
    let now = now_ms();
    let dir = std::env::temp_dir().join(format!(
        "meridian-lease-fenced-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_f', 'block', ?1, 'f', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_f1', 'ws_f', 'block', 'editor', 't1', '{}', 'idle', ?1, ?1),
                    ('thr_f2', 'ws_f', 'block', 'editor', 't2', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let plugin = Arc::new(FencedCancelStudio {
        call_num: AtomicUsize::new(0),
        w1_entered: Notify::new(),
        w1_cancel_seen: AtomicBool::new(false),
        w1_cancel_release: Notify::new(),
        w1_exit_release: Notify::new(),
        w2_entered_while_w1_active: AtomicBool::new(false),
        w1_exited: AtomicBool::new(false),
    });
    let mut registry = StudioRegistry::new();
    registry.register(plugin.clone());
    let leases = Arc::new(StudioLeases::new(
        Arc::new(SqliteLeaseManager::with_defaults(db.clone(), 25, 500)),
        Arc::new(registry),
    ));

    let ctx1 = StudioSessionCtx {
        studio_id: "block".into(),
        workspace_id: "ws_f".into(),
        root_path: dir.clone(),
        thread_id: "thr_f1".into(),
        role_id: "editor".into(),
        focus_json: None,
    };
    let ctx2 = StudioSessionCtx {
        studio_id: "block".into(),
        workspace_id: "ws_f".into(),
        root_path: dir.clone(),
        thread_id: "thr_f2".into(),
        role_id: "editor".into(),
        focus_json: None,
    };

    let entered = plugin.w1_entered.notified();
    tokio::pin!(entered);
    entered.as_mut().enable();

    let l1 = leases.clone();
    let p1 = plugin.clone();
    let t1 = tokio::spawn(async move {
        l1.call_write(
            p1,
            &ctx1,
            ToolCall {
                call_id: "w1".into(),
                name: "write".into(),
                arguments: json!({}),
            },
        )
        .await
    });
    entered.await;

    // Force SQLite expiration so writer_1's heartbeat fails and triggers cancel_tool.
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE resource_leases SET expires_at_ms = 1 WHERE holder_thread = 'thr_f1'",
            [],
        )?;
        Ok(())
    })
    .unwrap();

    for _ in 0..40 {
        if plugin.w1_cancel_seen.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        plugin.w1_cancel_seen.load(Ordering::SeqCst),
        "heartbeat loss must cancel active writer"
    );

    // Concurrent takeover attempt on expired lease must wait until writer_1 finishes exiting.
    let l2 = leases.clone();
    let p2 = plugin.clone();
    let t2 = tokio::spawn(async move {
        l2.call_write(
            p2,
            &ctx2,
            ToolCall {
                call_id: "w2".into(),
                name: "write".into(),
                arguments: json!({}),
            },
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !plugin.w2_entered_while_w1_active.load(Ordering::SeqCst),
        "takeover must await active writer exit before executing"
    );

    plugin.w1_cancel_release.notify_waiters();
    plugin.w1_exit_release.notify_waiters();
    let err1 = t1.await.unwrap().unwrap_err();
    assert!(matches!(err1, AppError::Conflict(_)), "got {err1:?}");
    let res2 = t2.await.unwrap().unwrap();
    assert!(res2.ok);
    assert!(!plugin.w2_entered_while_w1_active.load(Ordering::SeqCst));
    let _ = std::fs::remove_dir_all(&dir);
}

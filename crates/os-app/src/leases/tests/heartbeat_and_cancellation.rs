use super::*;

#[tokio::test]
async fn heartbeat_renewal_failure_cancels_active_write_tool() {
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use tokio::sync::Notify;

    struct BlockingCancelStudio {
        started: Arc<Notify>,
        cancelled: Arc<AtomicBool>,
        cancel_notify: Arc<Notify>,
    }

    #[async_trait]
    impl StudioPlugin for BlockingCancelStudio {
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
            vec!["hb:key".into()]
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            self.started.notify_waiters();
            self.cancel_notify.notified().await;
            Ok(ToolResult {
                ok: false,
                content: vec![],
                wrote_targets: vec![],
                workspace_released: false,
            })
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            self.cancelled.store(true, AtomicOrdering::SeqCst);
            self.cancel_notify.notify_waiters();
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
        "meridian-lease-hb-fail-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_hb', 'block', ?1, 'hb', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_hb', 'ws_hb', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let started = Arc::new(Notify::new());
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());
    let plugin = Arc::new(BlockingCancelStudio {
        started: started.clone(),
        cancelled: cancelled.clone(),
        cancel_notify,
    });
    let mut registry = StudioRegistry::new();
    registry.register(plugin.clone());

    let sqlite = Arc::new(SqliteLeaseManager::new(db.clone()));
    let hb_wait_ms = u64::try_from(sqlite.default_heartbeat_interval_ms().max(1)).unwrap() + 100;
    let leases = Arc::new(StudioLeases::new(sqlite, Arc::new(registry)));

    let leases_task = leases.clone();
    let plugin_task = plugin.clone();
    let dir_task = dir.clone();
    let handle = tokio::spawn(async move {
        leases_task
            .call_write(
                plugin_task,
                &StudioSessionCtx {
                    studio_id: "block".into(),
                    workspace_id: "ws_hb".into(),
                    root_path: dir_task,
                    thread_id: "thr_hb".into(),
                    role_id: "editor".into(),
                    focus_json: None,
                },
                ToolCall {
                    call_id: "c_hb".into(),
                    name: "write".into(),
                    arguments: json!({}),
                },
            )
            .await
    });

    started.notified().await;
    // Delete the lease row out from under the running write so heartbeat renewal fails.
    db.write_async(|tx| {
        tx.execute(
            "DELETE FROM resource_leases WHERE holder_thread = 'thr_hb'",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();

    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(hb_wait_ms)).await;
    tokio::time::resume();

    let err = handle.await.unwrap().unwrap_err();
    assert!(
        matches!(err, AppError::Conflict(_)),
        "expected Conflict when lease heartbeat lost, got: {err:?}"
    );
    assert!(
        cancelled.load(AtomicOrdering::SeqCst),
        "lost lease must invoke studio.cancel_tool to fence active writer"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn batch_lease_acquire_conflict_rolls_back_earlier_keys_and_active_map() {
    struct MultiKeyStudio;

    #[async_trait]
    impl StudioPlugin for MultiKeyStudio {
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
            vec!["key_a".into(), "key_b".into()]
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            unreachable!("conflict must fail before invoking tool")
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
        "meridian-lease-batch-rb-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_rb', 'block', ?1, 'rb', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_1', 'ws_rb', 'block', 'editor', 't1', '{}', 'idle', ?1, ?1),
                    ('thr_2', 'ws_rb', 'block', 'editor', 't2', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let plugin = Arc::new(MultiKeyStudio);
    let mut registry = StudioRegistry::new();
    registry.register(plugin.clone());
    let leases = Arc::new(StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(registry),
    ));

    // Pre-lock key_b for thr_2.
    let _pre = leases
        .acquire("key_b", "thr_2", "block", 30_000)
        .await
        .unwrap();

    let err = leases
        .call_write(
            plugin,
            &StudioSessionCtx {
                studio_id: "block".into(),
                workspace_id: "ws_rb".into(),
                root_path: dir.clone(),
                thread_id: "thr_1".into(),
                role_id: "editor".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "c_rb".into(),
                name: "write".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Conflict(_)), "got {err:?}");

    let thr1_db_rows: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_1'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(thr1_db_rows, 0, "key_a must roll back when key_b conflicts");
    assert!(
        lock_state(&leases.active_call_leases()).is_empty(),
        "active_call_leases must remain empty after transaction rollback"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn held_writes_release_async_cancelled_mid_batch_cleans_remaining_leases() {
    let db = OsDb::open_in_memory().unwrap();
    let now = now_ms();
    let dir = std::env::temp_dir().join(format!(
        "meridian-held-cancel-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_hc', 'block', ?1, 'hc', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_hc', 'ws_hc', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let leases = StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(StudioRegistry::new()),
    );
    let l1 = os_db::ResourceLease {
        lease_key: "block:ws_hc:k1".into(),
        holder_thread: "thr_hc".into(),
        studio_id: "block".into(),
        acquired_at_ms: now,
        heartbeat_at_ms: now,
        expires_at_ms: now + 30_000,
    };
    let l2 = os_db::ResourceLease {
        lease_key: "block:ws_hc:k2".into(),
        holder_thread: "thr_hc".into(),
        studio_id: "block".into(),
        acquired_at_ms: now,
        heartbeat_at_ms: now,
        expires_at_ms: now + 30_000,
    };
    assert!(db.try_acquire_lease(&l1).unwrap());
    assert!(db.try_acquire_lease(&l2).unwrap());
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE resource_leases SET lease_generation = 2 WHERE lease_key = ?1",
            [&l2.lease_key],
        )?;
        Ok(())
    })
    .unwrap();
    increment_active_call_lease(
        &leases.active_call_leases,
        ("thr_hc".into(), l1.lease_key.clone()),
        1,
    );
    increment_active_call_lease(
        &leases.active_call_leases,
        ("thr_hc".into(), l2.lease_key.clone()),
        2,
    );

    let mut held = HeldWrites {
        db: db.clone(),
        leases: vec![(l1, 1), (l2, 2)],
        active_call_leases: leases.active_call_leases.clone(),
        retry_queue: leases.retry_queue.clone(),
        heartbeat: None,
        post_first_delete_hook: Arc::new(StdMutex::new(None)),
    };

    // Block OsDb connection mutex from a worker thread so release_async pauses mid-batch.
    let entered = Arc::new(std::sync::Barrier::new(2));
    let release_lock = Arc::new(std::sync::Barrier::new(2));
    let entered_w = entered.clone();
    let release_w = release_lock.clone();
    let db_w = db.clone();
    let lock_thread = std::thread::spawn(move || {
        db_w.with_conn(|_conn| {
            entered_w.wait();
            release_w.wait();
            Ok(())
        })
        .unwrap();
    });
    entered.wait();

    tokio::select! {
        biased;
        () = tokio::time::sleep(Duration::from_millis(20)) => {}
        _ = held.release_async() => {
            panic!("release_async should be blocked on DB mutex until cancelled");
        }
    }
    // Cancel mid-batch by dropping `held`, then release the SQLite mutex barrier.
    drop(held);
    release_lock.wait();
    lock_thread.join().unwrap();

    for _ in 0..50 {
        let db_count: i64 = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_hc'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        if db_count == 0 && lock_state(&leases.active_call_leases()).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let db_count: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_hc'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(db_count, 0);
    assert!(lock_state(&leases.active_call_leases()).is_empty());

    // Verify Drop outside any Tokio runtime also cleans up synchronously without leaking.
    let l3 = os_db::ResourceLease {
        lease_key: "block:ws_hc:k3".into(),
        holder_thread: "thr_hc".into(),
        studio_id: "block".into(),
        acquired_at_ms: now,
        heartbeat_at_ms: now,
        expires_at_ms: now + 30_000,
    };
    assert!(db.try_acquire_lease(&l3).unwrap());
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE resource_leases SET lease_generation = 3 WHERE lease_key = ?1",
            [&l3.lease_key],
        )?;
        Ok(())
    })
    .unwrap();
    increment_active_call_lease(
        &leases.active_call_leases,
        ("thr_hc".into(), l3.lease_key.clone()),
        3,
    );
    let held_no_rt = HeldWrites {
        db: db.clone(),
        leases: vec![(l3, 3)],
        active_call_leases: leases.active_call_leases.clone(),
        retry_queue: leases.retry_queue.clone(),
        heartbeat: None,
        post_first_delete_hook: Arc::new(StdMutex::new(None)),
    };
    std::thread::spawn(move || drop(held_no_rt)).join().unwrap();
    let db_count_after_sync_drop: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_hc'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(db_count_after_sync_drop, 0);
    assert!(lock_state(&leases.active_call_leases()).is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_writes_release_async_cancelled_after_first_delete_cleans_remaining_keys_via_barrier()
{
    let db = OsDb::open_in_memory().unwrap();
    let now = now_ms();
    db.with_conn(|conn| {
        ensure_lease_generation_schema(conn)?;
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_mid', 'block', '/tmp/mid', 'mid', ?1, ?1)",
            [&now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_mid', 'ws_mid', 'block', 'editor', 't1', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        for key in ["mid:k1", "mid:k2"] {
            conn.execute(
                "INSERT INTO resource_leases(lease_key, holder_thread, studio_id, acquired_at_ms, heartbeat_at_ms, expires_at_ms, lease_generation)
                 VALUES (?1, 'thr_mid', 'block', ?2, ?2, ?3, 1)",
                os_db::rusqlite::params![key, now, now + 60_000],
            )?;
        }
        Ok(())
    })
    .unwrap();

    let mut registry = StudioRegistry::new();
    registry.register(Arc::new(OkWriteStudio));
    let studio_leases = Arc::new(StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(registry),
    ));

    let entered_barrier = Arc::new(std::sync::Barrier::new(2));
    let release_barrier = Arc::new(std::sync::Barrier::new(2));
    let b1 = entered_barrier.clone();
    let b2 = release_barrier.clone();
    let hook_slot: AcquireHookSlot = Arc::new(StdMutex::new(Some(Arc::new(move || {
        b1.wait();
        b2.wait();
    }))));

    let l1 = os_db::ResourceLease {
        lease_key: "mid:k1".into(),
        holder_thread: "thr_mid".into(),
        studio_id: "block".into(),
        acquired_at_ms: now,
        heartbeat_at_ms: now,
        expires_at_ms: now + 60_000,
    };
    let l2 = os_db::ResourceLease {
        lease_key: "mid:k2".into(),
        holder_thread: "thr_mid".into(),
        studio_id: "block".into(),
        acquired_at_ms: now,
        heartbeat_at_ms: now,
        expires_at_ms: now + 60_000,
    };
    increment_active_call_lease(
        &studio_leases.active_call_leases,
        ("thr_mid".into(), "mid:k1".into()),
        1,
    );
    increment_active_call_lease(
        &studio_leases.active_call_leases,
        ("thr_mid".into(), "mid:k2".into()),
        1,
    );

    let mut held = HeldWrites {
        db: db.clone(),
        leases: vec![(l1, 1), (l2, 1)],
        active_call_leases: studio_leases.active_call_leases(),
        retry_queue: studio_leases.retry_queue.clone(),
        heartbeat: None,
        post_first_delete_hook: hook_slot,
    };

    let task = tokio::spawn(async move {
        let _ = held.release_async().await;
    });

    // Pause right after the 1st lease deletion (`mid:k2`), before the 2nd (`mid:k1`).
    tokio::task::spawn_blocking(move || entered_barrier.wait())
        .await
        .unwrap();
    let count_mid: i64 = db
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_mid'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(
        count_mid, 1,
        "first lease deleted, second still present mid-batch"
    );

    // Abort the future while paused, then release barrier so cancellation drops HeldWrites.
    task.abort();
    tokio::task::spawn_blocking(move || release_barrier.wait())
        .await
        .unwrap();
    let _ = task.await;

    for _ in 0..50 {
        let remaining: i64 = db
            .with_conn(|c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_mid'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        if remaining == 0
            && !has_active_call_for_thread(&studio_leases.active_call_leases(), "thr_mid")
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("remaining lease was not cleaned after mid-batch cancellation");
}

use super::*;
use async_trait::async_trait;
use os_core::time::now_ms;
use os_db::OsDb;
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioManifest, ToolDef,
    WorkspaceHandle,
};
use serde_json::{Value, json};

struct OkWriteStudio;

#[async_trait]
impl StudioPlugin for OkWriteStudio {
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
        vec!["protected:poison".into()]
    }
    async fn call_tool(
        &self,
        _: &StudioSessionCtx,
        _: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        Ok(ToolResult {
            ok: true,
            content: vec![],
            wrote_targets: vec!["protected:poison".into()],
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

#[tokio::test]
async fn poisoned_active_call_leases_mutex_remains_panic_free() {
    let db = OsDb::open_in_memory().unwrap();
    let now = now_ms();
    let dir = std::env::temp_dir().join(format!(
        "meridian-lease-poison-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_p', 'block', ?1, 'p', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_p', 'ws_p', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let plugin = Arc::new(OkWriteStudio);
    let mut registry = StudioRegistry::new();
    registry.register(plugin.clone());
    let leases = Arc::new(StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(registry),
    ));

    // Poison `active_call_leases` via a panicking thread while holding the guard.
    let poison_target = leases.active_call_leases.clone();
    let _ = std::thread::spawn(move || {
        let _guard = poison_target.lock().unwrap();
        panic!("intentional mutex poison");
    })
    .join();
    assert!(leases.active_call_leases.is_poisoned());

    // Dropping a HeldWrites guard and calling release_all_for_thread and call_write
    // must remain panic-free after poisoning.
    let mut held = HeldWrites {
        db: db.clone(),
        leases: vec![(
            os_db::ResourceLease {
                lease_key: "block:ws_p:held".into(),
                holder_thread: "thr_p".into(),
                studio_id: "block".into(),
                acquired_at_ms: now,
                heartbeat_at_ms: now,
                expires_at_ms: now + 30_000,
            },
            1,
        )],
        active_call_leases: leases.active_call_leases.clone(),
        retry_queue: leases.retry_queue.clone(),
        heartbeat: None,
        post_first_delete_hook: Arc::new(StdMutex::new(None)),
    };
    increment_active_call_lease(
        &leases.active_call_leases,
        ("thr_p".into(), "block:ws_p:held".into()),
        1,
    );
    drop(held.leases.pop());
    drop(held);

    let removed = leases.release_all_for_thread("thr_p").await.unwrap();
    assert_eq!(removed, 0);

    let res = leases
        .call_write(
            plugin.clone(),
            &StudioSessionCtx {
                studio_id: "block".into(),
                workspace_id: "ws_p".into(),
                root_path: dir.clone(),
                thread_id: "thr_p".into(),
                role_id: "editor".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "c1".into(),
                name: "write".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap();
    assert!(res.ok);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cancelled_acquire_rolls_back_without_leaking_db_or_runtime_leases() {
    let db = OsDb::open_in_memory().unwrap();
    let now = now_ms();
    let dir = std::env::temp_dir().join(format!(
        "meridian-lease-cancel-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_c', 'block', ?1, 'c', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_c', 'ws_c', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let mut registry = StudioRegistry::new();
    registry.register(Arc::new(OkWriteStudio));
    let leases = Arc::new(StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(registry),
    ));

    let (entered_tx, entered_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let entered_tx = StdMutex::new(Some(entered_tx));
    let release_rx = StdMutex::new(Some(release_rx));
    leases.set_acquire_hook(move || {
        if let Some(tx) = lock_state(&entered_tx).take() {
            let _ = tx.send(());
        }
        if let Some(rx) = lock_state(&release_rx).take() {
            let _ = rx.blocking_recv();
        }
    });

    // Poll acquire() through resolve_resource_key and claim_single_lease_sync until it hits the
    // blocking hook, then cancel the caller future mid-flight before releasing the hook.
    let leases_bg = leases.clone();
    tokio::select! {
        _ = entered_rx => {}
        res = leases_bg.acquire("k1", "thr_c", "block", 30_000) => {
            panic!("acquire should remain blocked at in-flight hook until cancelled, got: {res:?}");
        }
    }

    let mid_flight_db_count: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_c'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(
        mid_flight_db_count, 1,
        "lease must be committed in SQLite before caller cancellation triggers rollback"
    );
    let _ = release_tx.send(());

    // Wait until background rollback runs and confirm zero leaked leases remain in DB or memory.
    for _ in 0..50 {
        let db_count: i64 = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_c'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        let runtime_empty = lock_state(&leases.runtime_leases).is_empty();
        if db_count == 0 && runtime_empty {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let db_count: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_c'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(db_count, 0);
    assert!(lock_state(&leases.runtime_leases).is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn release_all_for_thread_retains_active_call_and_stale_entries() {
    let db = OsDb::open_in_memory().unwrap();
    let now = now_ms();
    let dir = std::env::temp_dir().join(format!(
        "meridian-lease-retain-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_r', 'block', ?1, 'r', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_r', 'ws_r', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let mut registry = StudioRegistry::new();
    registry.register(Arc::new(OkWriteStudio));
    let leases = Arc::new(StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(registry),
    ));
    let busy_lease = leases
        .acquire("busy", "thr_r", "block", 30_000)
        .await
        .unwrap();
    let _idle_lease = leases
        .acquire("idle", "thr_r", "block", 30_000)
        .await
        .unwrap();
    let busy_gen = leases.active_generation("thr_r", "busy").unwrap();

    // Mark `busy` as actively held by a write tool call, and check stale generation check.
    increment_active_call_lease(
        &leases.active_call_leases,
        ("thr_r".into(), busy_lease.lease_key.clone()),
        busy_gen,
    );
    assert!(
        leases
            .verify_active_generations("thr_r", &[(busy_lease.lease_key.clone(), busy_gen + 99)])
            .is_err(),
        "stale generation must be rejected"
    );
    leases
        .verify_active_generations("thr_r", &[(busy_lease.lease_key.clone(), busy_gen)])
        .unwrap();

    let removed = leases.release_all_for_thread("thr_r").await.unwrap();
    assert_eq!(
        removed, 1,
        "only unprotected `idle` lease should be removed"
    );
    assert_eq!(leases.active_generation("thr_r", "busy"), Some(busy_gen));
    assert_eq!(leases.active_generation("thr_r", "idle"), None);

    let remaining_keys: Vec<String> = db
        .with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT lease_key FROM resource_leases WHERE holder_thread = 'thr_r'")?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap();
    assert_eq!(remaining_keys, vec![busy_lease.lease_key.clone()]);

    decrement_active_call_lease(
        &leases.active_call_leases,
        &("thr_r".into(), busy_lease.lease_key.clone()),
    );
    let _ = std::fs::remove_dir_all(&dir);
}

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
async fn acquire_cancelled_during_oneshot_handoff_rolls_back_db_and_runtime_leases() {
    let db = OsDb::open_in_memory().unwrap();
    let now = now_ms();
    let dir = std::env::temp_dir().join(format!(
        "meridian-lease-handoff-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_ho', 'block', ?1, 'ho', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_ho_1', 'ws_ho', 'block', 'editor', 't1', '{}', 'idle', ?1, ?1),
                    ('thr_ho_2', 'ws_ho', 'block', 'editor', 't2', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let mut registry = StudioRegistry::new();
    registry.register(Arc::new(OkWriteStudio));
    let leases = Arc::new(StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(registry),
    ));

    let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let entered_hook = entered.clone();
    leases.set_acquire_hook(move || {
        entered_hook.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(60));
    });

    // Drop caller future while DB claim has succeeded and oneshot handoff is pending.
    let timed_out = tokio::time::timeout(
        Duration::from_millis(15),
        leases.acquire("k_handoff", "thr_ho_1", "block", 5_000),
    )
    .await;
    assert!(timed_out.is_err());

    let mut reclaimed = false;
    for _ in 0..50 {
        if let Ok(lease) = leases
            .acquire("k_handoff", "thr_ho_2", "block", 5_000)
            .await
        {
            leases.release("k_handoff", "thr_ho_2").await.unwrap();
            assert_eq!(lease.holder_thread, "thr_ho_2");
            reclaimed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(entered.load(Ordering::SeqCst));
    assert!(
        reclaimed,
        "cancelled acquire must roll back DB and runtime_leases"
    );
    assert!(leases.active_generation("thr_ho_1", "k_handoff").is_none());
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

#[tokio::test]
async fn failed_lease_release_retries_until_deleted_before_clearing_active_call_leases() {
    let db = OsDb::open_in_memory().unwrap();
    let now = now_ms();
    let dir = std::env::temp_dir().join(format!(
        "meridian-lease-retry-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws_retry', 'block', ?1, 'retry', ?2, ?2)",
            [dir.to_string_lossy().as_ref(), &now.to_string()],
        )?;
        conn.execute(
            "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr_retry', 'ws_retry', 'block', 'editor', 't1', '{}', 'idle', ?1, ?1)",
            [&now.to_string()],
        )?;
        Ok(())
    })
    .unwrap();

    let mut registry = StudioRegistry::new();
    let plugin = Arc::new(OkWriteStudio);
    registry.register(plugin.clone());
    let leases = Arc::new(StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(registry),
    ));
    // Fail the initial release_async delete AND the first RetryCleanupQueue attempt.
    leases.inject_next_delete_failures(2);

    let ctx = StudioSessionCtx {
        studio_id: "block".into(),
        workspace_id: "ws_retry".into(),
        root_path: dir.clone(),
        thread_id: "thr_retry".into(),
        role_id: "editor".into(),
        focus_json: None,
    };
    let err = leases
        .call_write(
            plugin,
            &ctx,
            ToolCall {
                call_id: "retry-1".into(),
                name: "write".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.is_retryable(),
        "expected retryable SQLite error, got {err:?}"
    );
    assert!(
        has_active_call_for_thread(&leases.active_call_leases(), "thr_retry"),
        "active_call_leases must remain protected until SQLite deletion succeeds"
    );

    for _ in 0..60 {
        let count: i64 = db
            .with_conn(|c| {
                Ok(c.query_row("SELECT COUNT(*) FROM resource_leases", [], |r| r.get(0))?)
            })
            .unwrap();
        if count == 0 && !has_active_call_for_thread(&leases.active_call_leases(), "thr_retry") {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
    panic!("RetryCleanupQueue did not finish deleting failed lease");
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

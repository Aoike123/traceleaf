use super::*;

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
        busy_gen,
    );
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
            leases.release_handle(&lease).await.unwrap();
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
async fn late_release_and_cleanup_after_same_holder_takeover_preserve_new_generation() {
    let db = OsDb::open_in_memory().unwrap();
    db.with_conn(|conn| {
        conn.execute_batch("INSERT INTO workspaces(id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
            VALUES('ws','block','.','ws',0,0);
            INSERT INTO threads(id,workspace_id,studio_id,role_id,title,track_json,status,created_at_ms,updated_at_ms)
            VALUES('writer','ws','block','editor','writer','{}','idle',0,0)")?;
        Ok(())
    }).unwrap();
    let mut studios = StudioRegistry::new();
    studios.register(Arc::new(OkWriteStudio));
    let leases = StudioLeases::new(
        Arc::new(SqliteLeaseManager::new(db.clone())),
        Arc::new(studios),
    );
    let old = leases
        .acquire("file", "writer", "block", 30_000)
        .await
        .unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE resource_leases SET expires_at_ms=0 WHERE lease_key=?1",
            [&old.lease_key],
        )?;
        Ok(())
    })
    .unwrap();
    let new = leases
        .acquire("file", "writer", "block", 30_000)
        .await
        .unwrap();
    assert!(old.lease_generation < new.lease_generation);
    assert!(leases.renew(&old, 30_000).await.is_err());
    assert!(leases.release_handle(&old).await.is_err());
    leases.retry_queue.try_cleanup_one(&old).unwrap();
    leases.renew(&new, 30_000).await.unwrap();
    assert_eq!(
        leases
            .sqlite
            .get(&new.lease_key)
            .unwrap()
            .unwrap()
            .lease_generation,
        new.lease_generation
    );
    leases.release_handle(&new).await.unwrap();
}

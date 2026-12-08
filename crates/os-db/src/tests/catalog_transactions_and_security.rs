use super::*;

#[test]
fn catalog_and_media_rows_round_trip_and_update_in_place() -> Result<(), DbError> {
    let db = database()?;
    let mut endpoint = PoolEndpoint {
        id: "e".into(),
        pool_id: "p".into(),
        kind: "api".into(),
        protocol: "https".into(),
        base_url: None,
        credential_ref: "ref".into(),
        config_json: "{}".into(),
        weight: 20,
        max_concurrency: 4,
        enabled: true,
        cooldown_until_ms: None,
        cooldown_reason: None,
        auth_invalid_at_ms: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    db.save_pool_endpoint(&endpoint)?;
    endpoint.enabled = false;
    endpoint.updated_at_ms = 2;
    db.save_pool_endpoint(&endpoint)?;
    assert_eq!(db.pool_endpoint("e")?, Some(endpoint));

    let mut route = RoleRoute {
        role_id: "r".into(),
        studio_id: "s".into(),
        primary_track_json: "{}".into(),
        fallback_chain_json: "[]".into(),
        updated_at_ms: 1,
    };
    db.save_role_route(&route)?;
    route.fallback_chain_json = r#"["native"]"#.into();
    db.save_role_route(&route)?;
    assert_eq!(db.role_route("r", "s")?, Some(route));
    assert!(db.role_route("r", "other")?.is_none());

    let mut method = SopMethod {
        id: "m".into(),
        studio_id: "s".into(),
        title: "draft".into(),
        version: 1,
        method_json: "{}".into(),
        gates_json: "[]".into(),
        updated_at_ms: 1,
    };
    db.save_sop_method(&method)?;
    method.version = 2;
    db.save_sop_method(&method)?;
    assert_eq!(db.sop_method("m")?, Some(method));
    let mut workflow = Workflow {
        workspace_id: "w".into(),
        studio_id: "s".into(),
        method_id: Some("m".into()),
        method_version: Some(1),
        active_phase: None,
        high_water_phase: None,
        state_json: "{}".into(),
        updated_at_ms: 1,
    };
    db.save_workflow(&workflow)?;
    assert_eq!(db.workflow("w")?, Some(workflow.clone()));
    workflow.method_version = Some(2);
    workflow.active_phase = Some("draft".into());
    db.save_workflow(&workflow)?;
    assert_eq!(db.workflow("w")?, Some(workflow));

    let mut job = MediaJob {
        job_id: "job".into(),
        workspace_id: "w".into(),
        studio_id: "s".into(),
        thread_id: Some("b".into()),
        deliverable_id: None,
        node_id: None,
        pack: "video".into(),
        operation: "export".into(),
        pool_id: "p".into(),
        endpoint_id: "e".into(),
        driver_id: "d".into(),
        model: None,
        status: "pending".into(),
        duration_ms: None,
        cost_usd: None,
        output_rel_path: None,
        created_at_ms: 1,
        finished_at_ms: None,
    };
    db.save_media_job(&job)?;
    job.status = "done".into();
    job.finished_at_ms = Some(20);
    db.save_media_job(&job)?;
    assert_eq!(db.media_job("job")?, Some(job.clone()));

    job.status = "ambiguous".into();
    db.save_media_job(&job)?;
    for id in ["alert-1", "alert-2"] {
        let mut alert = attention(id, 3, 21);
        alert.kind = "ambiguous_alert".into();
        alert.payload_json = r#"{"job_id":"job"}"#.into();
        db.insert_attention(&alert)?;
    }
    assert!(db.resolve_attention("alert-1", 22)?);
    assert_eq!(db.media_job("job")?.unwrap().status, "ambiguous");
    assert!(db.resolve_attention("alert-2", 23)?);
    assert_eq!(db.media_job("job")?.unwrap().status, "resolved");

    db.with_conn(|c| Ok(c.execute("DELETE FROM threads WHERE id='b'", [])?))?;
    assert!(db.media_job("job")?.unwrap().thread_id.is_none());
    db.delete_workspace("w")?;
    assert!(db.workflow("w")?.is_none());
    assert!(db.media_job("job")?.is_none());
    Ok(())
}

#[test]
fn corrupt_json_decoding_surfaces_structured_errors_without_swallowing() -> Result<(), DbError> {
    let db = database()?;
    db.insert_thread_node(&ThreadNode {
        id: "bad-json".into(),
        thread_id: "a".into(),
        parent_node_id: None,
        turn_seq: 1,
        kind: "message".into(),
        payload_json: "{corrupt".into(),
        created_at_ms: 10,
    })?;
    db.insert_thread_node(&ThreadNode {
        id: "trailing-json".into(),
        thread_id: "a".into(),
        parent_node_id: Some("bad-json".into()),
        turn_seq: 2,
        kind: "message".into(),
        payload_json: r#"{"count":1} trailing"#.into(),
        created_at_ms: 11,
    })?;
    db.insert_thread_node(&ThreadNode {
        id: "valid-json".into(),
        thread_id: "a".into(),
        parent_node_id: Some("trailing-json".into()),
        turn_seq: 3,
        kind: "message".into(),
        payload_json: r#"{"count":42,"ok":true,"items":[-1.5e2,null,"a\u0041"]}"#.into(),
        created_at_ms: 12,
    })?;

    let bad = db.thread_node("bad-json")?.expect("inserted bad-json node");
    let err = validate_json(&bad.payload_json, "thread_nodes.payload_json")
        .expect_err("corrupt JSON must return DbError::InvalidData");
    assert!(
        matches!(err, DbError::InvalidData(ref msg) if msg.contains("thread_nodes.payload_json")),
        "unexpected error: {err:?}"
    );

    let trailing = db
        .thread_node("trailing-json")?
        .expect("inserted trailing-json node");
    let trailing_err = validate_optional_json(Some(&trailing.payload_json), "payload_json")
        .expect_err("trailing tokens must return DbError::InvalidData");
    assert!(matches!(trailing_err, DbError::InvalidData(_)));
    validate_optional_json(None, "payload_json")?;
    validate_json("", "empty").expect_err("empty JSON must return DbError::InvalidData");

    let row_err = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT payload_json FROM thread_nodes WHERE id='bad-json'",
                [],
                |row| row_valid_json(row, "payload_json"),
            )?)
        })
        .expect_err("row_valid_json must surface corrupt JSON");
    assert!(matches!(
        row_err,
        DbError::Sqlite(rusqlite::Error::FromSqlConversionFailure(..))
    ));

    let opt_row_err = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT payload_json FROM thread_nodes WHERE id='trailing-json'",
                [],
                |row| row_optional_valid_json(row, "payload_json"),
            )?)
        })
        .expect_err("row_optional_valid_json must surface trailing garbage");
    assert!(matches!(
        opt_row_err,
        DbError::Sqlite(rusqlite::Error::FromSqlConversionFailure(..))
    ));

    let parsed: Option<String> = db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT payload_json FROM thread_nodes WHERE id='valid-json'",
            [],
            |row| row_optional_valid_json(row, "payload_json"),
        )?)
    })?;
    assert_eq!(
        parsed.as_deref(),
        Some(r#"{"count":42,"ok":true,"items":[-1.5e2,null,"a\u0041"]}"#)
    );
    Ok(())
}

#[test]
fn write_transaction_and_outbox_drain_roll_back_atomically_on_error() -> Result<(), DbError> {
    let db = database()?;

    // Multi-table write_transaction failure leaves zero partial writes.
    let err = db
        .write_transaction(|tx| -> Result<(), DbError> {
            Workspace {
                id: "w-rollback".into(),
                studio_id: "s".into(),
                root_path: "/rollback".into(),
                display_name: "Rollback".into(),
                fingerprint: None,
                created_at_ms: 1,
                last_opened_ms: 1,
            }
            .write(tx, "")?;
            attention("att-rollback", 1, 10).write(tx, "")?;
            Err(DbError::InvalidData("abort transaction".into()))
        })
        .expect_err("transaction error should propagate");
    assert!(matches!(err, DbError::InvalidData(_)));
    assert!(db.workspace("w-rollback")?.is_none());
    assert!(db.attention_item("att-rollback")?.is_none());
    assert!(db.drain_attention_outbox()?.is_empty());

    // Corrupt row decoding during drain_attention_outbox must roll back outbox deletion.
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO attention_queue
             (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
             VALUES ('corrupt-row', 's', 'w', 'a', 'approval', 1, X'DEADBEEF', '{}', 'pending', 10)",
            [],
        )?;
        Ok(())
    })?;
    let drain_err = db
        .drain_attention_outbox()
        .expect_err("blob in TEXT summary must fail row decoding");
    assert!(matches!(drain_err, DbError::Sqlite(_)));
    let outbox_count: i64 = db.with_conn(|conn| {
        Ok(conn.query_row("SELECT count(*) FROM attention_outbox", [], |r| r.get(0))?)
    })?;
    assert_eq!(outbox_count, 1, "failed drain must not delete outbox rows");
    Ok(())
}

#[test]
fn db_config_applies_wal_and_busy_timeout_pragmas_on_file_db() -> Result<(), DbError> {
    let temp = TempDb::new()?;
    let path = temp.0.join("pragmas.sqlite");
    let config = DbConfig::file(&path).with_busy_timeout_ms(2_500);
    assert_eq!(config.path(), path.as_path());
    assert_eq!(config.busy_timeout_ms(), 2_500);

    let db = OsDb::open(&config)?;
    let (journal_mode, busy_timeout, foreign_keys): (String, i64, i64) = db.with_conn(|conn| {
        let jm: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
        let bt: i64 = conn.pragma_query_value(None, "busy_timeout", |r| r.get(0))?;
        let fk: i64 = conn.pragma_query_value(None, "foreign_keys", |r| r.get(0))?;
        Ok((jm, bt, fk))
    })?;
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    assert_eq!(busy_timeout, 2_500);
    assert_eq!(foreign_keys, 1);
    Ok(())
}

#[tokio::test]
async fn cancellable_db_helpers_and_active_resource_lease_check() -> Result<(), DbError> {
    let db = database()?;
    let active_lease = lease("a", 100);
    assert!(db.try_acquire_lease(&active_lease)?);

    assert!(db.has_active_resource_lease("a", 129)?);
    assert!(!db.has_active_resource_lease("a", 130)?);
    assert!(!db.has_active_resource_lease("b", 110)?);
    db.write_transaction(|tx| {
        assert!(has_active_resource_lease(tx, "a", 110)?);
        Ok(())
    })?;

    let token = CancellationToken::new();
    let count: i64 = db
        .run_cancellable(&token, |conn| {
            Ok(conn.query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))?)
        })
        .await?;
    assert_eq!(count, 2);

    token.cancel();
    let read_err = db
        .run_cancellable(&token, |_| Ok(1))
        .await
        .expect_err("cancelled run_cancellable must fail");
    assert!(matches!(read_err, DbError::Cancelled));

    let write_err = db
        .write_cancellable(&token, |tx| {
            tx.execute(
                "UPDATE threads SET title='should-not-commit' WHERE id='a'",
                [],
            )?;
            Ok(())
        })
        .await
        .expect_err("cancelled write_cancellable must fail");
    assert!(matches!(write_err, DbError::Cancelled));
    assert_eq!(db.thread("a")?.unwrap().title, "a");
    Ok(())
}

#[tokio::test]
async fn write_cancellable_rolls_back_mid_flight_at_barrier_without_leaking_leases()
-> Result<(), DbError> {
    let db = database()?;
    let entered = std::sync::Arc::new(Barrier::new(2));
    let release = std::sync::Arc::new(Barrier::new(2));
    let entered_task = std::sync::Arc::clone(&entered);
    let release_task = std::sync::Arc::clone(&release);

    let token = CancellationToken::new();
    let db_for_task = db.clone();
    let token_for_task = token.clone();
    let handle = tokio::spawn(async move {
        db_for_task
            .write_cancellable(&token_for_task, move |tx| {
                ResourceLease {
                    lease_key: "lease:midflight".into(),
                    holder_thread: "a".into(),
                    studio_id: "s".into(),
                    acquired_at_ms: 100,
                    heartbeat_at_ms: 100,
                    expires_at_ms: 200,
                }
                .write(tx, "")?;
                tx.execute("UPDATE threads SET title='mid-flight' WHERE id='a'", [])?;
                entered_task.wait();
                release_task.wait();
                Ok(42usize)
            })
            .await
    });

    // Wait until the blocking transaction has written uncommitted rows inside `f(&tx)`.
    tokio::task::spawn_blocking(move || entered.wait())
        .await
        .map_err(std::io::Error::other)?;
    token.cancel();
    tokio::task::spawn_blocking(move || release.wait())
        .await
        .map_err(std::io::Error::other)?;

    let err = handle
        .await
        .map_err(std::io::Error::other)?
        .expect_err("mid-flight cancellation before commit must roll back");
    assert!(matches!(err, DbError::Cancelled));
    assert!(db.resource_lease("lease:midflight")?.is_none());
    assert!(!db.has_active_resource_lease("a", 150)?);
    assert_eq!(db.thread("a")?.unwrap().title, "a");
    Ok(())
}

#[tokio::test]
async fn write_cancellable_preserves_committed_result_when_cancelled_post_commit()
-> Result<(), DbError> {
    let db = database()?;
    let wakeup = db.subscribe_attention_wakeup();
    let token = CancellationToken::new();
    let release = std::sync::Arc::new(Barrier::new(2));
    let release_writer = release.clone();
    let write = db.write_cancellable(&token, move |tx| {
        release_writer.wait();
        attention("post-commit-item", 2, 50).write(tx, "")?;
        Ok("committed-value")
    });
    tokio::pin!(write);
    // Poll once to launch the writer, then stop polling the caller until the
    // post-commit wakeup arrives. The biased cancellation arm must win next.
    let wake = wakeup.notified();
    tokio::pin!(wake);
    wake.as_mut().enable();
    tokio::select! {
        biased;
        result = &mut write => panic!("writer returned before handoff: {result:?}"),
        () = std::future::ready(()) => {}
    }
    tokio::task::spawn_blocking(move || release.wait())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), wake)
        .await
        .unwrap();
    token.cancel();
    let value = write.await?;
    assert_eq!(value, "committed-value");
    assert!(db.attention_item("post-commit-item")?.is_some());
    let _ = db.drain_attention_outbox()?;
    Ok(())
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "reentrant OsDb call")]
fn with_conn_rejects_reentrant_call_on_same_instance() {
    let db = database().unwrap();
    let _ = db.with_conn(|_| db.with_conn(|_| Ok(())));
}

#[test]
fn db_open_and_read_only_reject_unsafe_paths_without_creating_dirs() -> Result<(), DbError> {
    let temp = TempDb::new()?;
    let bad_rel = PathBuf::from("relative_dir/os.sqlite");
    assert!(matches!(
        OsDb::open(&DbConfig::file(&bad_rel)),
        Err(DbError::InvalidData(_))
    ));
    assert!(!bad_rel.exists());

    assert!(matches!(
        OsDb::open_read_only_existing(&bad_rel),
        Err(DbError::InvalidData(_))
    ));

    let dotdot = temp.0.join("nested").join("..").join("escape.sqlite");
    assert!(matches!(
        OsDb::open(&DbConfig::file(&dotdot)),
        Err(DbError::InvalidData(_))
    ));
    assert!(!temp.0.join("nested").exists());
    Ok(())
}

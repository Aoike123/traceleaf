use super::*;
use std::sync::Barrier;
use std::sync::atomic::{AtomicU64, Ordering};

mod org_and_migration;
mod playbooks_and_mcn;

fn seed(db: &OsDb) -> Result<(), DbError> {
    db.insert_workspace(&Workspace {
        id: "w".into(),
        studio_id: "s".into(),
        root_path: "/project".into(),
        display_name: "Project".into(),
        fingerprint: Some("fp".into()),
        created_at_ms: 1,
        last_opened_ms: 2,
    })?;
    for id in ["a", "b"] {
        db.insert_thread(&Thread {
            id: id.into(),
            workspace_id: "w".into(),
            studio_id: "s".into(),
            parent_thread_id: None,
            role_id: "writer".into(),
            title: id.into(),
            active_leaf_id: None,
            track_json: "{}".into(),
            ext_session_id: Some("session".into()),
            isolation_ref: None,
            status: "active".into(),
            archived: false,
            created_at_ms: 3,
            updated_at_ms: 3,
            combo_hub_id: None,
            usage_priority_json: r#"{"mode":"matrix"}"#.into(),
            pinned_pool_id: None,
            employee_id: None,
            usage_priority_explicit: false,
        })?;
    }
    Ok(())
}

fn database() -> Result<OsDb, DbError> {
    let db = OsDb::open_in_memory()?;
    seed(&db)?;
    Ok(db)
}

fn node(id: &str, parent: Option<&str>, seq: i64) -> ThreadNode {
    ThreadNode {
        id: id.into(),
        thread_id: "a".into(),
        parent_node_id: parent.map(str::to_owned),
        turn_seq: seq,
        kind: "message".into(),
        payload_json: format!("\"{id}\""),
        created_at_ms: 10 + seq,
    }
}

fn call() -> LlmCall {
    LlmCall {
        id: "call".into(),
        dedupe_key: "response".into(),
        workspace_id: "w".into(),
        studio_id: "s".into(),
        thread_id: "a".into(),
        parent_thread_id: None,
        deliverable_id: None,
        workflow_phase: None,
        purpose: "test".into(),
        track_kind: "native".into(),
        pool_id: "p".into(),
        endpoint_id: "e".into(),
        model: "m".into(),
        input_tokens: 100,
        cache_read_tokens: 12,
        cache_write_tokens: 3,
        output_tokens: 25,
        reasoning_tokens: 7,
        ttft_ms: Some(1),
        stream_duration_ms: None,
        stream_tok_per_sec: None,
        context_json: Some("{}".into()),
        cost_usd: None,
        cost_source: "local".into(),
        created_at_ms: 15,
    }
}

fn attention(id: &str, priority: i64, created_at_ms: i64) -> AttentionItem {
    AttentionItem {
        id: id.into(),
        studio_id: "s".into(),
        workspace_id: "w".into(),
        thread_id: Some("a".into()),
        kind: "approval".into(),
        priority,
        summary: "Approve".into(),
        payload_json: "{}".into(),
        status: "pending".into(),
        created_at_ms,
        resolved_at_ms: None,
    }
}

fn lease(holder: &str, now: i64) -> ResourceLease {
    ResourceLease {
        lease_key: "renderer".into(),
        holder_thread: holder.into(),
        studio_id: "s".into(),
        acquired_at_ms: now,
        heartbeat_at_ms: now,
        expires_at_ms: now + 30,
    }
}

#[test]
fn migration_preserves_data_and_relink_preserves_identity() -> Result<(), DbError> {
    let db = database()?;
    db.migrate_idempotent()?;
    assert!(db.relink_workspace("w", "/moved", 99)?);
    db.migrate_idempotent()?;
    let project = db.workspace_by_fingerprint("fp")?.unwrap();
    assert_eq!(
        (
            project.id.as_str(),
            project.root_path.as_str(),
            project.last_opened_ms
        ),
        ("w", "/moved", 99)
    );
    assert_eq!(db.thread("a")?.unwrap().workspace_id, project.id);
    let table_count: i64 = db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )?)
    })?;
    assert_eq!(table_count, 43);
    Ok(())
}

#[test]
fn migration_versions_and_defaults_are_applied_once_across_reopens() -> Result<(), DbError> {
    fn migrations(db: &OsDb) -> Result<Vec<(i64, String, i64)>, DbError> {
        db.select(
            "SELECT version, name, applied_at_ms FROM schema_migrations ORDER BY version",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
    }

    let temp = TempDb::new()?;
    let config = DbConfig::file(temp.0.join("db.sqlite"));
    let db = OsDb::open(&config)?;
    let applied = migrations(&db)?;
    assert_eq!(applied.len(), 13);
    assert_eq!(
        (applied[0].0, applied[0].1.as_str()),
        (1, "0001_schema.sql")
    );
    assert_eq!(
        (applied[1].0, applied[1].1.as_str()),
        (2, "0002_seed_defaults.sql")
    );
    assert_eq!(
        (applied[2].0, applied[2].1.as_str()),
        (3, "0003_assets_browser_guardrails.sql")
    );
    assert_eq!(
        (applied[3].0, applied[3].1.as_str()),
        (4, "0004_pool_strategies_and_turn_recovery.sql")
    );
    assert_eq!(
        (applied[4].0, applied[4].1.as_str()),
        (5, "0005_departments_and_employees.sql")
    );
    assert_eq!(
        (applied[5].0, applied[5].1.as_str()),
        (6, "0006_extensible_studios_and_integrity.sql")
    );
    assert_eq!(
        (applied[6].0, applied[6].1.as_str()),
        (7, "0007_runtime_dispatch_and_scheduler_ledger.sql")
    );
    assert_eq!(
        (applied[7].0, applied[7].1.as_str()),
        (8, "0008_dispatch_lease_and_cleanup_jobs.sql")
    );
    assert_eq!(
        (applied[8].0, applied[8].1.as_str()),
        (9, "0009_cleanup_quarantine_and_quota_keys.sql")
    );
    assert_eq!(
        (applied[9].0, applied[9].1.as_str()),
        (10, "0010_endpoint_generation.sql")
    );
    assert_eq!(
        (applied[10].0, applied[10].1.as_str()),
        (11, "0011_config_version_and_overrides.sql")
    );
    assert_eq!(
        (applied[11].0, applied[11].1.as_str()),
        (12, "0012_lease_generation.sql")
    );
    assert_eq!(
        (applied[12].0, applied[12].1.as_str()),
        (13, "0013_media_dispatch_idempotency.sql")
    );
    assert!(applied.iter().all(|(_, _, time)| *time > 0));
    let fk_violations: Vec<(String, i64, String, i64)> = db.with_conn(|conn| {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })?;
    assert!(
        fk_violations.is_empty(),
        "unexpected foreign key violations after fresh migration: {fk_violations:?}"
    );
    assert!(db.role_profile("writer:budget")?.is_some());
    assert!(db.role_profile("rust_architect:flagship")?.is_some());
    assert!(db.role_profile("video_director:balanced")?.is_some());
    assert!(db.role_profile("voice_actor:budget")?.is_some());
    assert_eq!(db.list_departments()?.len(), 2);
    assert_eq!(db.list_employees(None)?.len(), 3);
    assert_eq!(db.list_combo_hubs()?.len(), 3);
    assert_eq!(db.list_method_combo_bindings()?.len(), 3);
    db.with_conn(|conn| {
        let invalid_strategy = conn.execute(
            "INSERT INTO pool_strategies (pool_id, strategy, updated_at_ms) VALUES ('p', 'unknown', 1)",
            [],
        ).unwrap_err();
        assert_eq!(invalid_strategy.sqlite_error_code(), Some(rusqlite::ErrorCode::ConstraintViolation));
        conn.execute(
            "DELETE FROM role_profiles WHERE profile_id='writer:budget'",
            [],
        )?;
        Ok(())
    })?;
    db.migrate_idempotent()?;
    drop(db);

    let db = OsDb::open(&config)?;
    assert_eq!(migrations(&db)?, applied);
    assert!(db.role_profile("writer:budget")?.is_none());
    db.seed_playbook_defaults()?;
    assert!(db.role_profile("writer:budget")?.is_some());
    assert_eq!(migrations(&db)?, applied);
    Ok(())
}

#[test]
fn forks_copy_only_the_selected_prefix_and_survive_parent_deletion() -> Result<(), DbError> {
    let db = database()?;
    let root = node("root", None, 1);
    let left = node("left", Some("root"), 2);
    let right = node("right", Some("root"), 2);
    let tip = node("tip", Some("right"), 3);
    for n in [&root, &left, &right, &tip] {
        db.insert_thread_node(n)?;
    }
    assert_eq!(db.list_branch_leaves("a")?, vec![left, tip.clone()]);
    assert_eq!(db.trace_ancestry("tip")?, vec![root, right, tip]);
    let fork = db.fork_thread("a", "right", "fork", Some("alternate"), 100)?;
    assert_eq!(
        db.thread("a")?.unwrap().active_leaf_id.as_deref(),
        Some("tip")
    );
    assert_eq!(fork.parent_thread_id.as_deref(), Some("a"));
    assert!(fork.ext_session_id.is_none());
    let leaf = fork.active_leaf_id.unwrap();
    let copied = db.trace_ancestry(&leaf)?;
    assert_eq!(
        copied
            .iter()
            .map(|n| n.payload_json.as_str())
            .collect::<Vec<_>>(),
        [r#""root""#, r#""right""#]
    );
    assert!(copied.iter().all(|n| n.thread_id == "fork"));
    assert_eq!(db.list_branch_leaves("fork")?, vec![copied[1].clone()]);
    assert!(db.fork_thread("b", "right", "bad", None, 101).is_err());
    assert!(db.thread("bad")?.is_none());
    db.with_conn(|c| Ok(c.execute("DELETE FROM threads WHERE id='a'", [])?))?;
    assert!(db.thread("fork")?.unwrap().parent_thread_id.is_none());
    assert_eq!(db.trace_ancestry(&leaf)?, copied);
    Ok(())
}

#[test]
fn list_thread_nodes_and_switch_branch_enforce_order_and_thread_ownership() -> Result<(), DbError> {
    let db = database()?;
    let root = node("root", None, 1);
    let left = node("left", Some("root"), 2);
    let right = node("right", Some("root"), 2);
    let tip = node("tip", Some("right"), 3);
    for n in [&root, &right, &tip, &left] {
        db.insert_thread_node(n)?;
    }

    let mut other = node("other-node", None, 1);
    other.thread_id = "b".into();
    db.insert_thread_node(&other)?;

    assert_eq!(
        db.list_thread_nodes("a")?,
        vec![root.clone(), left.clone(), right.clone(), tip.clone()]
    );
    assert!(db.list_thread_nodes("missing")?.is_empty());

    assert_eq!(
        db.thread("a")?.unwrap().active_leaf_id.as_deref(),
        Some("left")
    );

    let switched = db.switch_branch("a", "tip")?;
    assert_eq!(switched.active_leaf_id.as_deref(), Some("tip"));
    assert_eq!(
        db.thread("a")?.unwrap().active_leaf_id.as_deref(),
        Some("tip")
    );

    let switched_root = db.switch_branch("a", "root")?;
    assert_eq!(switched_root.active_leaf_id.as_deref(), Some("root"));

    // Cross-thread node and missing node / missing thread must fail without mutating active_leaf_id.
    assert!(db.switch_branch("a", "other-node").is_err());
    assert!(db.switch_branch("a", "does-not-exist").is_err());
    assert!(db.switch_branch("missing-thread", "root").is_err());
    assert_eq!(
        db.thread("a")?.unwrap().active_leaf_id.as_deref(),
        Some("root")
    );
    assert_eq!(
        db.thread("b")?.unwrap().active_leaf_id.as_deref(),
        Some("other-node")
    );
    Ok(())
}

#[test]
fn cycles_and_foreign_parents_fail_without_partial_writes() -> Result<(), DbError> {
    let db = database()?;
    db.insert_thread_node(&node("one", None, 1))?;
    db.insert_thread_node(&node("two", Some("one"), 2))?;
    let mut foreign = node("cross", Some("one"), 3);
    foreign.thread_id = "b".into();
    assert!(db.insert_thread_node(&foreign).is_err());
    assert!(db.thread_node("cross")?.is_none());
    db.with_conn(|c| {
        Ok(c.execute(
            "UPDATE thread_nodes SET parent_node_id='two' WHERE id='one'",
            [],
        )?)
    })?;
    assert!(db.trace_ancestry("two").is_err());
    assert!(db.fork_thread("a", "two", "broken", None, 10).is_err());
    assert!(db.thread("broken")?.is_none());
    Ok(())
}

#[test]
fn dedupe_is_key_specific_and_preserves_distinct_token_counts() -> Result<(), DbError> {
    let db = database()?;
    let original = call();
    assert!(db.insert_deduped(&original)?);
    let mut retry = original.clone();
    retry.id = "retry".into();
    retry.output_tokens = 300;
    assert!(!db.insert_deduped(&retry)?);
    assert_eq!(db.llm_call("call")?, Some(original.clone()));
    assert!(db.llm_call("retry")?.is_none());
    let mut collision = original;
    collision.dedupe_key = "other".into();
    assert!(db.insert_deduped(&collision).is_err());
    Ok(())
}

#[test]
fn attention_orders_pending_by_priority_then_age_and_resolves_once() -> Result<(), DbError> {
    let db = database()?;
    let low = attention("low", 1, 1);
    let early = attention("early", 3, 2);
    let late = attention("late", 3, 3);
    for item in [&low, &late, &early] {
        db.insert_attention(item)?;
    }
    assert_eq!(
        db.pending_attention("s")?,
        vec![early, late.clone(), low.clone()]
    );
    assert!(db.resolve_attention("early", 5)?);
    assert!(!db.resolve_attention("early", 9)?);
    let item = db.attention_item("early")?.unwrap();
    assert_eq!(item.status, "resolved");
    assert_eq!(item.resolved_at_ms, Some(5));
    assert_eq!(db.pending_attention("s")?, vec![late, low]);
    assert!(db.pending_attention("other")?.is_empty());
    Ok(())
}

#[test]
fn attention_outbox_drains_trigger_events_in_sequence_order() -> Result<(), DbError> {
    let db = database()?;
    let mut first = attention("z", 1, 30);
    let second = attention("a", 1, 20);
    let removed = attention("removed", 1, 10);
    db.insert_attention(&first)?;
    db.with_conn(|conn| {
        second.write(conn, "")?;
        removed.write(conn, "")?;
        conn.execute("DELETE FROM attention_queue WHERE id='removed'", [])?;
        conn.execute(
            "UPDATE attention_queue SET summary='Updated' WHERE id='z'",
            [],
        )?;
        Ok(())
    })?;
    first.summary = "Updated".into();
    assert_eq!(
        db.drain_attention_outbox()?,
        [first.clone(), second, first.clone()]
    );
    assert!(db.drain_attention_outbox()?.is_empty());
    assert_eq!(
        db.with_conn(|conn| Ok(conn.query_row(
            "SELECT count(*) FROM attention_outbox",
            [],
            |row| row.get::<_, i64>(0)
        )?))?,
        0
    );

    assert!(db.resolve_attention(&first.id, 40)?);
    first.status = "resolved".into();
    first.resolved_at_ms = Some(40);
    assert_eq!(db.drain_attention_outbox()?, [first]);
    Ok(())
}

#[tokio::test]
async fn async_db_operations_use_blocking_threads_and_wake_after_commit() -> Result<(), DbError> {
    use std::time::Duration;
    use tokio::time::timeout;

    let db = database()?;
    let wakeup = db.clone().subscribe_attention_wakeup();
    let wait = Duration::from_secs(1);
    // Initial migration and non-attention writes must not emit spurious wakeups.
    db.write_async(|tx| {
        tx.execute(
            "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws-quiet', 'video', '/tmp/ws-quiet', 'Quiet', 1, 1)",
            [],
        )?;
        Ok(())
    })
    .await?;
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup for non-attention write"),
        _ = std::future::ready(()) => {},
    }
    let runtime_thread = std::thread::current().id();
    let (read_thread, title) = db
        .run(|conn| {
            let title: String =
                conn.query_row("SELECT title FROM threads WHERE id='a'", [], |row| {
                    row.get(0)
                })?;
            Ok((std::thread::current().id(), title))
        })
        .await?;
    assert_ne!(read_thread, runtime_thread);
    assert_eq!(title, "a");

    let first = attention("first", 1, 10);
    db.insert_attention(&first)?;
    timeout(wait, wakeup.notified()).await.unwrap();
    assert_eq!(db.drain_attention_outbox()?, [first]);

    let rolled_back = db
        .write_async(|tx| -> Result<(), DbError> {
            attention("rolled-back", 1, 20).write(tx, "")?;
            Err(DbError::Conflict("rollback".into()))
        })
        .await;
    assert!(matches!(rolled_back, Err(DbError::Conflict(_))));
    assert!(db.attention_item("rolled-back")?.is_none());
    assert!(db.drain_attention_outbox()?.is_empty());
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup after rollback or drain"),
        _ = std::future::ready(()) => {},
    }

    let committed = attention("committed", 1, 30);
    let item = committed.clone();
    let write_thread = db
        .write_async(move |tx| {
            item.write(tx, "")?;
            Ok(std::thread::current().id())
        })
        .await?;
    assert_ne!(write_thread, runtime_thread);
    timeout(wait, wakeup.notified()).await.unwrap();
    assert_eq!(db.drain_attention_outbox()?, [committed]);
    Ok(())
}

struct TempDb(std::path::PathBuf);
impl TempDb {
    fn new() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "meridian-db-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}
impl Drop for TempDb {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn expired_lease_has_one_winner_across_independent_connections() -> Result<(), DbError> {
    let temp = TempDb::new()?;
    let config = DbConfig::file(temp.0.join("db.sqlite"));
    let db = OsDb::open(&config)?;
    seed(&db)?;
    let first = lease("a", 10);
    assert!(db.try_acquire_lease(&first)?);
    assert!(db.renew_lease(&first, 35, 65)?);
    assert!(!db.try_acquire_lease(&lease("b", 64))?);
    let other = OsDb::open(&config)?;
    let barrier = Barrier::new(2);
    let outcomes = std::thread::scope(|scope| {
        let competing = scope.spawn(|| {
            barrier.wait();
            other.try_acquire_lease(&lease("a", 65))
        });
        barrier.wait();
        (
            db.try_acquire_lease(&lease("b", 65)),
            competing.join().unwrap(),
        )
    });
    let won_b = outcomes.0?;
    assert_ne!(won_b, outcomes.1?);
    assert!(!db.release_lease(&first)?);
    assert!(!db.renew_lease(&first, 66, 100)?);
    let winner = lease(if won_b { "b" } else { "a" }, 65);
    assert_eq!(db.resource_lease("renderer")?, Some(winner.clone()));
    assert!(db.release_lease(&winner)?);
    Ok(())
}

#[test]
fn workspace_and_quota_deletion_cascade_through_foreign_keys() -> Result<(), DbError> {
    let db = database()?;
    let cycle = QuotaCycle {
        id: "cycle".into(),
        pool_id: "p".into(),
        endpoint_id: "e".into(),
        window_kind: "month".into(),
        cycle_start_ms: None,
        resets_at_ms: 100,
        ended_at_ms: None,
        peak_used_fraction: 0.2,
        external_used_fraction: 0.1,
        implied_value_usd: None,
        calibration_json: None,
        frozen: false,
    };
    db.save_quota_cycle(&cycle)?;
    assert_eq!(db.quota_cycle("cycle")?, Some(cycle));
    let obs = db.append_quota_observation("cycle", 9, 0.5, false)?;
    assert_eq!(db.quota_observation(obs)?.unwrap().used_fraction, 0.5);
    assert!(db.append_quota_observation("cycle", 9, 0.9, false).is_err());
    assert!(
        db.append_quota_observation("missing", 9, 0.5, false)
            .is_err()
    );
    db.with_conn(|c| Ok(c.execute("DELETE FROM quota_cycles WHERE id='cycle'", [])?))?;
    assert!(db.quota_observation(obs)?.is_none());

    db.insert_thread_node(&node("root", None, 1))?;
    db.insert_deduped(&call())?;
    db.try_acquire_lease(&lease("a", 10))?;
    db.insert_attention(&attention("review", 1, 10))?;
    db.delete_workspace("w")?;
    assert!(db.thread("a")?.is_none());
    assert!(db.thread_node("root")?.is_none());
    assert!(db.llm_call("call")?.is_none());
    assert!(db.resource_lease("renderer")?.is_none());
    assert!(db.attention_item("review")?.is_none());
    Ok(())
}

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

#[tokio::test]
async fn selective_attention_wakeup_ignores_unrelated_and_noop_writes() -> Result<(), DbError> {
    use std::time::Duration;
    use tokio::time::timeout;

    let db = database()?;
    let wakeup = db.subscribe_attention_wakeup();

    // Resolving a non-existent attention item must return false and emit no wakeup.
    assert!(!db.resolve_attention("missing-id", 10)?);
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup for missing attention resolve"),
        _ = std::future::ready(()) => {},
    }

    // Non-attention write_transaction must not wake attention consumer.
    db.write_transaction(|tx| {
        tx.execute("UPDATE threads SET title='updated-title' WHERE id='a'", [])?;
        Ok(())
    })?;
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup for non-attention write_transaction"),
        _ = std::future::ready(()) => {},
    }

    // Inserting attention wakes once, and resolving wakes once; duplicate resolve does not wake.
    let item = attention("selective-1", 2, 10);
    db.insert_attention(&item)?;
    timeout(Duration::from_secs(1), wakeup.notified())
        .await
        .expect("insert_attention must wake subscriber");
    assert_eq!(db.drain_attention_outbox()?, std::slice::from_ref(&item));

    assert!(db.resolve_attention(&item.id, 20)?);
    timeout(Duration::from_secs(1), wakeup.notified())
        .await
        .expect("pending resolve_attention must wake subscriber");
    let drained = db.drain_attention_outbox()?;
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].status, "resolved");

    assert!(!db.resolve_attention(&item.id, 30)?);
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup for already-resolved attention"),
        _ = std::future::ready(()) => {},
    }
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
    let db_for_task = db.clone();
    let token_for_task = token.clone();

    let handle = tokio::spawn(async move {
        db_for_task
            .write_cancellable(&token_for_task, |tx| {
                attention("post-commit-item", 2, 50).write(tx, "")?;
                Ok("committed-value")
            })
            .await
    });

    // `attention_wakeup` fires strictly AFTER `tx.commit()` has succeeded.
    tokio::time::timeout(std::time::Duration::from_secs(2), wakeup.notified())
        .await
        .expect("attention wakeup must fire after tx.commit()");
    token.cancel();

    let value = handle.await.map_err(std::io::Error::other)?.expect(
        "committed write_cancellable must return committed result even if cancelled post-commit",
    );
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
fn attention_outbox_peek_ack_and_quarantine_preserve_siblings() -> Result<(), DbError> {
    let db = database()?;
    let first = attention("att-1", 1, 10);
    let second = attention("att-2", 2, 20);
    db.insert_attention(&first)?;
    db.insert_attention(&second)?;

    // Deleted attention row yields None item while preserving outbox sequence entry.
    let deleted = attention("att-deleted", 1, 30);
    db.with_conn(|conn| {
        deleted.write(conn, "")?;
        conn.execute("DELETE FROM attention_queue WHERE id = 'att-deleted'", [])?;
        Ok(())
    })?;

    let peeked = db.peek_attention_outbox(10)?;
    assert_eq!(peeked.len(), 3);
    assert_eq!(peeked[0].1, "att-1");
    assert_eq!(peeked[0].2.as_ref(), Some(&first));
    assert_eq!(peeked[1].1, "att-2");
    assert_eq!(peeked[1].2.as_ref(), Some(&second));
    assert_eq!(peeked[2].1, "att-deleted");
    assert_eq!(peeked[2].2, None);

    // Non-destructive peek leaves all rows intact.
    assert_eq!(db.peek_attention_outbox(10)?.len(), 3);

    // Quarantine entry 2 and ack entry 3; entry 1 remains pending for retry.
    db.quarantine_attention_outbox(peeked[1].0, &peeked[1].1, "simulated corrupt payload", 999)?;
    assert_eq!(db.ack_attention_outbox(&[peeked[2].0])?, 1);

    let remaining = db.peek_attention_outbox(10)?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, peeked[0].0);

    let quarantined: (String, String, i64) = db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT attention_id, error_message, quarantined_at_ms FROM attention_outbox_quarantine WHERE seq = ?1",
            [peeked[1].0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?)
    })?;
    assert_eq!(
        quarantined,
        (
            "att-2".to_owned(),
            "simulated corrupt payload".to_owned(),
            999
        )
    );

    assert_eq!(db.ack_attention_outbox(&[peeked[0].0])?, 1);
    assert!(db.peek_attention_outbox(10)?.is_empty());
    Ok(())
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

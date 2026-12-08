use super::*;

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

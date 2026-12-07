use std::future::Future;

use os_core::OsError;
use os_db::OsDb;
use serde_json::{Value, json};

use super::*;

mod playbooks_and_mcn;

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("Tokio test runtime")
        .block_on(future)
}

fn test_db() -> OsDb {
    OsDb::open_in_memory().expect("in-memory sqlite database")
}

fn seed_workspace(db: &OsDb, workspace_id: &str, studio_id: &str) {
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces \
             (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            (
                workspace_id,
                studio_id,
                format!("C:/meridian/{workspace_id}"),
                format!("Workspace {workspace_id}"),
                1_i64,
            ),
        )?;
        Ok(())
    })
    .expect("seed workspace");
}

fn seed_thread(db: &OsDb, workspace_id: &str, thread_id: &str, studio_id: &str) {
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO threads \
             (id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            (
                thread_id,
                workspace_id,
                studio_id,
                "ceo",
                format!("Thread {thread_id}"),
                "{}",
                "active",
                1_i64,
            ),
        )?;
        Ok(())
    })
    .expect("seed thread");
}

fn read_lease_row(db: &OsDb, lease_key: &str) -> Option<(String, i64, i64)> {
    db.with_conn(|conn| {
        let mut statement = conn.prepare(
            "SELECT holder_thread, heartbeat_at_ms, expires_at_ms \
             FROM resource_leases WHERE lease_key = ?1",
        )?;
        let mut rows = statement.query((lease_key,))?;
        if let Some(row) = rows.next()? {
            Ok(Some((row.get(0)?, row.get(1)?, row.get(2)?)))
        } else {
            Ok(None)
        }
    })
    .expect("read lease row")
}

#[test]
fn lease_conflict_expiry_takeover_heartbeat_and_release_all() {
    let db = test_db();
    seed_workspace(&db, "ws-lease", "studio-lease");
    seed_thread(&db, "ws-lease", "thread-a", "studio-lease");
    seed_thread(&db, "ws-lease", "thread-b", "studio-lease");

    let manager = SqliteLeaseManager::new(db.clone());

    let first = block_on(manager.acquire("lease:render", "thread-a", "studio-lease", 10_000))
        .expect("first acquire");
    assert_eq!(first.lease_key, "lease:render");
    assert_eq!(first.holder_thread, "thread-a");
    assert_eq!(first.expires_at_ms - first.heartbeat_at_ms, 10_000);

    let conflict = block_on(manager.acquire("lease:render", "thread-b", "studio-lease", 10_000))
        .expect_err("active lease must conflict");
    match conflict {
        OsError::Conflict(message) => {
            assert!(message.starts_with("LEASE_CONFLICT: "), "{message}");
            assert!(message.contains("thread-a"), "{message}");
        }
        other => panic!("expected lease conflict, got {other:?}"),
    }

    // Force expiry rather than sleeping for the full TTL.
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE resource_leases SET expires_at_ms = 0, heartbeat_at_ms = 0 \
             WHERE lease_key = ?1",
            ("lease:render",),
        )?;
        Ok(())
    })
    .expect("expire lease");

    let takeover = block_on(manager.acquire("lease:render", "thread-b", "studio-lease", 10_000))
        .expect("expired lease must be reclaimable");
    assert_eq!(takeover.holder_thread, "thread-b");

    let before_heartbeat = read_lease_row(&db, "lease:render").expect("takeover row");
    block_on(manager.heartbeat("lease:render", "thread-b", 20_000)).expect("heartbeat");
    let after_heartbeat = read_lease_row(&db, "lease:render").expect("heartbeat row");
    assert_eq!(after_heartbeat.0, "thread-b");
    assert_eq!(after_heartbeat.2 - after_heartbeat.1, 20_000);
    assert!(after_heartbeat.2 > before_heartbeat.2);

    let wrong_holder = block_on(manager.heartbeat("lease:render", "thread-a", 20_000))
        .expect_err("old holder must not heartbeat");
    assert!(matches!(wrong_holder, OsError::Conflict(_)));

    block_on(manager.release("lease:render", "thread-b")).expect("release takeover lease");
    assert!(
        manager
            .get("lease:render")
            .expect("get release lease")
            .is_none()
    );

    block_on(manager.acquire("lease:a1", "thread-a", "studio-lease", 10_000)).expect("acquire a1");
    block_on(manager.acquire("lease:a2", "thread-a", "studio-lease", 10_000)).expect("acquire a2");
    block_on(manager.acquire("lease:b1", "thread-b", "studio-lease", 10_000)).expect("acquire b1");

    let released = block_on(manager.release_all_for_thread("thread-a")).expect("release all");
    assert_eq!(released, 2);
    assert!(manager.get("lease:a1").expect("get a1").is_none());
    assert!(manager.get("lease:a2").expect("get a2").is_none());
    assert_eq!(
        manager
            .get("lease:b1")
            .expect("get b1")
            .expect("b1 still held")
            .holder_thread,
        "thread-b"
    );

    let release_conflict = block_on(manager.release("lease:b1", "thread-a"))
        .expect_err("foreign release must conflict");
    assert!(matches!(release_conflict, OsError::Conflict(_)));

    block_on(manager.release("lease:b1", "thread-b")).expect("release b1");
    assert!(matches!(
        block_on(manager.release("lease:b1", "thread-b")),
        Err(OsError::NotFound(_))
    ));

    let default_lease = block_on(manager.acquire("lease:default", "thread-a", "studio-lease", 0))
        .expect("default TTL acquire");
    assert_eq!(
        default_lease.expires_at_ms - default_lease.heartbeat_at_ms,
        DEFAULT_LEASE_TTL_MS
    );
    assert_eq!(
        manager.default_heartbeat_interval_ms(),
        DEFAULT_LEASE_HEARTBEAT_MS
    );
    block_on(manager.release("lease:default", "thread-a")).expect("release default");
}

#[test]
fn lease_keys_are_workspace_scoped_and_safe_to_scope_twice() {
    let key = scoped_lease_key("code", "ws-1", "file:notes.txt");
    assert_eq!(key, "code:ws-1:file:notes.txt");
    assert_eq!(scoped_lease_key("code", "ws-1", &key), key);
    assert_ne!(scoped_lease_key("code", "ws-2", "file:notes.txt"), key);
    assert_ne!(scoped_lease_key("video", "ws-1", "file:notes.txt"), key);
}

fn attention_item(
    id: &str,
    kind: AttentionKind,
    priority: i32,
    created_at_ms: i64,
) -> AttentionItem {
    AttentionItem {
        id: id.to_string(),
        studio_id: "studio-attention".to_string(),
        workspace_id: "ws-attention".to_string(),
        thread_id: Some("thread-attention".to_string()),
        kind,
        priority,
        summary: format!("attention item {id}"),
        payload_json: json!({ "sequence": created_at_ms }),
        status: ATTENTION_STATUS_PENDING.to_string(),
        created_at_ms,
    }
}

#[test]
fn attention_queue_priority_order_all_kinds_and_atomic_resolution() {
    let db = test_db();
    seed_workspace(&db, "ws-attention", "studio-attention");
    seed_thread(&db, "ws-attention", "thread-attention", "studio-attention");
    let queue = SqliteAttentionQueue::new(db.clone());

    let items = vec![
        attention_item("a", AttentionKind::Approval, 5, 100),
        attention_item("b", AttentionKind::AskUser, 9, 300),
        attention_item("c", AttentionKind::PhaseGate, 9, 100),
        attention_item("d", AttentionKind::AmbiguousAlert, 2, 50),
        attention_item("e", AttentionKind::MergeConflict, 5, 50),
    ];
    for item in items {
        block_on(queue.enqueue(item)).expect("enqueue attention item");
    }

    let pending = block_on(queue.list_pending()).expect("list pending");
    let ids: Vec<&str> = pending.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, vec!["c", "b", "e", "a", "d"]);
    let kinds: Vec<AttentionKind> = pending.iter().map(|item| item.kind.clone()).collect();
    assert_eq!(
        kinds,
        vec![
            AttentionKind::PhaseGate,
            AttentionKind::AskUser,
            AttentionKind::MergeConflict,
            AttentionKind::Approval,
            AttentionKind::AmbiguousAlert,
        ]
    );

    block_on(queue.resolve("c", json!({ "decision": "approved" }))).expect("resolve phase gate");
    let remaining = block_on(queue.list_pending()).expect("list after resolve");
    assert_eq!(
        remaining
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["b", "e", "a", "d"]
    );

    let stored: (String, Option<i64>, String) = db
        .with_conn(|conn| {
            let row = conn.query_row(
                "SELECT status, resolved_at_ms, payload_json FROM attention_queue WHERE id = ?1",
                ("c",),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            Ok(row)
        })
        .expect("read resolved item");
    assert_eq!(stored.0, ATTENTION_STATUS_RESOLVED);
    let first_resolved_at = stored.1.expect("resolved_at_ms");
    assert!(first_resolved_at > 0);
    let payload: Value = serde_json::from_str(&stored.2).expect("payload json");
    assert_eq!(payload["resolution"]["decision"], "approved");
    assert_eq!(payload["resolved_at_ms"].as_i64(), Some(first_resolved_at));

    // A second resolve is idempotent and must not move the timestamp.
    block_on(queue.resolve("c", json!({ "decision": "rejected" }))).expect("second resolve");
    let second_resolved_at: Option<i64> = db
        .with_conn(|conn| {
            let value = conn.query_row(
                "SELECT resolved_at_ms FROM attention_queue WHERE id = ?1",
                ("c",),
                |row| row.get(0),
            )?;
            Ok(value)
        })
        .expect("read second resolution");
    assert_eq!(second_resolved_at, Some(first_resolved_at));

    assert!(matches!(
        block_on(queue.resolve("missing", json!({}))),
        Err(OsError::NotFound(_))
    ));

    assert!(matches!(
        resolve_attention_and_apply(&db, "d", json!({"decision":"approved"})),
        Err(OsError::InvalidArgument(_))
    ));
    assert!(matches!(
        resolve_attention_and_apply(&db, "d", json!({"approved":false})),
        Err(OsError::InvalidArgument(_))
    ));
    assert_eq!(
        db.attention_item("d").unwrap().unwrap().status,
        ATTENTION_STATUS_PENDING
    );

    let mut alert = attention_item("job-alert", AttentionKind::AmbiguousAlert, 1, 500);
    alert.payload_json = json!({"job_id":"job-1"});
    block_on(queue.enqueue(alert)).unwrap();
    let resolution = json!({"decision":"confirmed_not_billed"});
    let (item, job) = resolve_attention_and_apply(&db, "job-alert", resolution.clone()).unwrap();
    assert_eq!(item.status, ATTENTION_STATUS_RESOLVED);
    assert_eq!(job.as_deref(), Some("job-1"));
    let (_, retry_job) = resolve_attention_and_apply(&db, "job-alert", resolution).unwrap();
    assert_eq!(retry_job, None);

    // Threadless AmbiguousAlert is allowed and resolves with `{ verified, outcome }`.
    let mut threadless_alert =
        attention_item("job-alert-null", AttentionKind::AmbiguousAlert, 1, 501);
    threadless_alert.thread_id = None;
    threadless_alert.payload_json = json!({"job_id":"job-null-1"});
    block_on(queue.enqueue(threadless_alert)).unwrap();
    let (resolved_null, job_null) = resolve_attention_and_apply(
        &db,
        "job-alert-null",
        json!({"verified": true, "outcome": "not_billed"}),
    )
    .unwrap();
    assert_eq!(resolved_null.thread_id, None);
    assert_eq!(resolved_null.status, ATTENTION_STATUS_RESOLVED);
    assert_eq!(job_null.as_deref(), Some("job-null-1"));

    // Threadless non-ambiguous attention items are rejected.
    let mut threadless_approval = attention_item("bad-null", AttentionKind::Approval, 1, 502);
    threadless_approval.thread_id = None;
    assert!(matches!(
        block_on(queue.enqueue(threadless_approval)),
        Err(OsError::InvalidArgument(_))
    ));
}

fn make_steps(count: usize) -> Vec<WorkflowStep> {
    (0..count)
        .map(|index| {
            let phase = match index {
                0 => "draft",
                1 => "assets",
                _ => "final",
            };
            let status = if index == 0 {
                WORKFLOW_STEP_IN_PROGRESS
            } else {
                WORKFLOW_STEP_PENDING
            };
            WorkflowStep::new(
                format!("step-{index}"),
                format!("Step {index}"),
                phase,
                status,
            )
        })
        .collect()
}

fn gate_specs() -> Vec<GateSpec> {
    vec![
        GateSpec {
            phase: "draft".to_string(),
            required_packs: vec!["compose".to_string()],
            human_confirm: false,
        },
        GateSpec {
            phase: "final".to_string(),
            required_packs: vec!["render".to_string()],
            human_confirm: true,
        },
    ]
}

#[test]
fn role_routes_round_trip_fallback_chain_and_delete() {
    let db = test_db();
    let routes = SqliteRoleRouteTable::new(db.clone());

    let coder = RoleRoute {
        role_id: "coder".to_string(),
        studio_id: "studio-code".to_string(),
        primary_pool_id: "pool-primary".to_string(),
        fallback_pool_ids: vec!["pool-fallback-a".to_string(), "pool-fallback-b".to_string()],
    };
    routes.upsert(&coder).expect("upsert coder route");
    let loaded_coder = routes
        .get("coder", "studio-code")
        .expect("get coder route")
        .expect("coder route exists");
    assert_eq!(loaded_coder.role_id, coder.role_id);
    assert_eq!(loaded_coder.studio_id, coder.studio_id);
    assert_eq!(loaded_coder.primary_pool_id, coder.primary_pool_id);
    assert_eq!(loaded_coder.fallback_pool_ids, coder.fallback_pool_ids);

    let primary_json: String = db
        .with_conn(|conn| {
            let value = conn.query_row(
                "SELECT primary_track_json FROM role_routes \
                 WHERE role_id = ?1 AND studio_id = ?2",
                ("coder", "studio-code"),
                |row| row.get(0),
            )?;
            Ok(value)
        })
        .expect("read primary track json");
    assert_eq!(
        serde_json::from_str::<Value>(&primary_json).unwrap(),
        json!({"pool_id": "pool-primary"})
    );

    let mut stored = db.role_route("coder", "studio-code").unwrap().unwrap();
    stored.primary_track_json = json!({
        "track": "native", "pool_id": "pool-primary", "model": "test-model", "reasoning_effort": null
    }).to_string();
    db.save_role_route(&stored).unwrap();
    let mut updated = routes.get("coder", "studio-code").unwrap().unwrap();
    assert_eq!(updated.primary_pool_id, "pool-primary");
    updated.fallback_pool_ids.push("pool-extra".into());
    routes.upsert(&updated).unwrap();
    assert_eq!(
        db.role_route("coder", "studio-code")
            .unwrap()
            .unwrap()
            .primary_track_json,
        stored.primary_track_json
    );

    let reviewer = RoleRoute {
        role_id: "reviewer".to_string(),
        studio_id: "studio-code".to_string(),
        primary_pool_id: "pool-review".to_string(),
        fallback_pool_ids: vec![],
    };
    routes.set(&reviewer).expect("set reviewer route");

    let listed = routes
        .list_for_studio("studio-code")
        .expect("list studio routes");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].role_id, "coder");
    assert_eq!(listed[1].role_id, "reviewer");
    assert_eq!(routes.list_all().expect("list all routes").len(), 2);

    assert!(
        routes
            .remove("coder", "studio-code")
            .expect("remove coder route")
    );
    assert!(
        routes
            .get("coder", "studio-code")
            .expect("get removed route")
            .is_none()
    );
    assert!(
        !routes
            .delete("coder", "studio-code")
            .expect("delete missing route")
    );
}

#[test]
fn explicit_tracks_replace_metadata_and_pool_only_edits_stay_scoped() {
    let db = test_db();
    let routes = SqliteRoleRouteTable::new(db.clone());
    let mut route = RoleRoute {
        role_id: "editor".into(),
        studio_id: "code".into(),
        primary_pool_id: "main".into(),
        fallback_pool_ids: vec![],
    };
    let native = json!({"track":"native", "pool_id":"main", "model":"one"});
    routes.upsert_with_track(&route, Some(&native)).unwrap();
    let video = RoleRoute {
        studio_id: "video".into(),
        ..route.clone()
    };
    routes.upsert_with_track(&video, Some(&native)).unwrap();

    let stored = |studio| -> Value {
        let row = db.role_route("editor", studio).unwrap().unwrap();
        serde_json::from_str(&row.primary_track_json).unwrap()
    };
    let cli = json!({"track":"external_cli", "pool_id":"main", "backend":"codex", "model":"two"});
    routes.upsert_with_track(&route, Some(&cli)).unwrap();
    route.fallback_pool_ids.push("backup".into());
    routes.upsert(&route).unwrap();
    assert_eq!(stored("code"), cli);
    assert_eq!(
        routes
            .get("editor", "code")
            .unwrap()
            .unwrap()
            .fallback_pool_ids,
        ["backup"]
    );

    route.primary_pool_id = "other".into();
    routes.upsert(&route).unwrap();
    assert_eq!(stored("code"), json!({"pool_id":"other"}));
    assert_eq!(stored("video"), native);

    let mut legacy = db.role_route("editor", "video").unwrap().unwrap();
    let legacy_track = json!({"primary_pool_id":"main", "model":"legacy"});
    legacy.primary_track_json = legacy_track.to_string();
    db.save_role_route(&legacy).unwrap();
    routes.upsert(&video).unwrap();
    assert_eq!(stored("video"), legacy_track);
}

#[test]
fn lease_exact_expiry_boundary_and_attention_validation() {
    let db = test_db();
    seed_workspace(&db, "ws-boundary", "studio-boundary");
    seed_thread(&db, "ws-boundary", "thread-a", "studio-boundary");
    seed_thread(&db, "ws-boundary", "thread-b", "studio-boundary");

    let manager = SqliteLeaseManager::new(db.clone());
    let lease = block_on(manager.acquire("lease:edge", "thread-a", "studio-boundary", 5_000))
        .expect("acquire initial lease");
    assert!(!lease.is_expired_at(lease.expires_at_ms - 1));
    assert!(lease.is_expired_at(lease.expires_at_ms));

    // Set expires_at_ms strictly in the past relative to now_ms() and verify exact boundary semantics.
    let now = now_ms();
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE resource_leases SET expires_at_ms = ?1 WHERE lease_key = ?2",
            (now, "lease:edge"),
        )?;
        Ok(())
    })
    .unwrap();

    // At or past expires_at_ms, heartbeat fails and another thread can take over.
    assert!(matches!(
        block_on(manager.heartbeat("lease:edge", "thread-a", 5_000)),
        Err(OsError::Conflict(_))
    ));
    let reclaimed = block_on(manager.acquire("lease:edge", "thread-b", "studio-boundary", 5_000))
        .expect("expired lease takeover");
    assert_eq!(reclaimed.holder_thread, "thread-b");

    // Attention queue rejects invalid status and blank ids.
    let queue = SqliteAttentionQueue::new(db);
    let mut bad_status = attention_item("bad-status", AttentionKind::Approval, 1, 1);
    bad_status.status = "unknown_status".into();
    assert!(matches!(
        block_on(queue.enqueue(bad_status)),
        Err(OsError::InvalidArgument(_))
    ));
    assert!(matches!(
        block_on(queue.resolve("   ", json!({}))),
        Err(OsError::InvalidArgument(_))
    ));
}

mod org_and_routes;
mod sop;
mod workflow;

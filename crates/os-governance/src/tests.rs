use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

use os_core::OsError;
use os_db::OsDb;
use serde_json::{Value, json};

use super::*;

mod playbooks_and_mcn;

unsafe fn clone_raw(_: *const ()) -> RawWaker {
    RawWaker::new(std::ptr::null(), &VTABLE)
}
unsafe fn wake_raw(_: *const ()) {}
unsafe fn wake_by_ref_raw(_: *const ()) {}
unsafe fn drop_raw(_: *const ()) {}

static VTABLE: RawWakerVTable = RawWakerVTable::new(clone_raw, wake_raw, wake_by_ref_raw, drop_raw);

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);

    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => std::thread::yield_now(),
        }
    }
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
        thread_id: "thread-attention".to_string(),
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
fn workflow_gates_reject_same_turn_and_advance_on_next_turn() {
    let evaluator = GateEvaluator::parse(
        r#"[
            {"phase":"draft","required_packs":["compose"],"human_confirm":false},
            {"phase":"final","required_packs":["render"],"human_confirm":true}
        ]"#,
    )
    .expect("parse gates array");
    assert_eq!(evaluator.gates().len(), 2);
    assert!(GateEvaluator::parse(
        r#"{"version":1,"gates":[{"phase":"final","required_packs":["render"],"human_confirm":true}]}"#
    )
    .is_ok());
    assert!(GateEvaluator::parse("not-json").is_err());
    assert!(
        GateEvaluator::parse(
            r#"[{"phase":"final","required_packs":[],"human_confirm":true},
            {"phase":"final","required_packs":[],"human_confirm":true}]"#
        )
        .is_err()
    );

    let packs = vec!["compose".to_string(), "render".to_string()];

    let same_turn_human = evaluator.evaluate("final", 4, 4, &packs, true);
    match same_turn_human {
        WorkflowGateDecision::AwaitHumanConfirm { reason } => {
            assert!(reason.contains("GATE_SELF_APPROVAL"), "{reason}");
        }
        other => panic!("expected same-turn human confirmation deferral, got {other:?}"),
    }

    let same_turn_auto = evaluator.evaluate("draft", 4, 4, &packs, false);
    match same_turn_auto {
        WorkflowGateDecision::Blocked { reason } => {
            assert!(reason.contains("GATE_SELF_APPROVAL"), "{reason}");
        }
        other => panic!("expected same-turn automatic gate block, got {other:?}"),
    }

    assert_eq!(
        evaluator.evaluate("draft", 4, 5, &packs, false),
        WorkflowGateDecision::Allow
    );
    assert!(matches!(
        evaluator.evaluate("final", 4, 5, &packs, false),
        WorkflowGateDecision::AwaitHumanConfirm { .. }
    ));
    assert_eq!(
        evaluator.evaluate("final", 4, 5, &packs, true),
        WorkflowGateDecision::Allow
    );
    let missing = evaluator.evaluate("final", 4, 5, &["compose".to_string()], true);
    match missing {
        WorkflowGateDecision::Blocked { reason } => {
            assert!(reason.contains("GATE_MISSING_PACKS"), "{reason}");
        }
        other => panic!("expected missing-pack block, got {other:?}"),
    }

    assert!(WorkflowEngine::validate_live_plan(&make_steps(1)).is_err());
    assert!(WorkflowEngine::validate_live_plan(&make_steps(7)).is_err());
    assert!(WorkflowEngine::validate_live_plan(&make_steps(2)).is_ok());
    assert!(WorkflowEngine::validate_live_plan(&make_steps(6)).is_ok());
}

#[test]
fn workflow_engine_persists_and_enforces_cross_turn_gate() {
    let db = test_db();
    seed_workspace(&db, "ws-workflow", "video");
    let engine = WorkflowEngine::new(db.clone());

    let record = WorkflowRecord {
        workspace_id: "ws-workflow".to_string(),
        studio_id: "video".to_string(),
        method_id: Some("sop-video".to_string()),
        active_phase: "draft".to_string(),
        high_water_phase: "draft".to_string(),
        ready_turn_seq: 4,
        current_turn_seq: 4,
        steps: make_steps(3),
        gates: gate_specs(),
    };
    engine.save_workflow(&record).expect("save workflow");

    let loaded = engine
        .load_workflow("ws-workflow")
        .expect("load workflow")
        .expect("workflow exists");
    assert_eq!(loaded.method_id.as_deref(), Some("sop-video"));
    assert_eq!(loaded.steps.len(), 3);
    assert_eq!(loaded.ready_turn_seq, 4);
    assert_eq!(loaded.current_turn_seq, 4);

    let state_json: String = db
        .with_conn(|conn| {
            let value = conn.query_row(
                "SELECT state_json FROM workflows WHERE workspace_id = ?1",
                ("ws-workflow",),
                |row| row.get(0),
            )?;
            Ok(value)
        })
        .expect("read workflow state");
    assert!(state_json.contains("ready_turn_seq"));
    assert!(state_json.contains("\"gates\""));

    let packs = vec!["compose".to_string(), "render".to_string()];
    let same_turn = engine
        .evaluate_gate("ws-workflow", "final", &packs, true)
        .expect("same turn gate");
    assert!(matches!(
        same_turn,
        WorkflowGateDecision::AwaitHumanConfirm { .. }
    ));

    let advanced = engine
        .advance_turn("ws-workflow")
        .expect("advance workflow turn");
    assert_eq!(advanced.current_turn_seq, 5);
    assert_eq!(advanced.ready_turn_seq, 4);

    let next_turn = engine
        .evaluate_gate("ws-workflow", "final", &packs, true)
        .expect("next turn gate");
    assert_eq!(next_turn, WorkflowGateDecision::Allow);
    assert_eq!(
        engine
            .evaluate_gate("ws-workflow", "draft", &packs, false)
            .expect("automatic gate"),
        WorkflowGateDecision::Allow
    );

    let evaluator = engine
        .gate_evaluator("ws-workflow")
        .expect("gate evaluator")
        .expect("workflow exists");
    assert!(evaluator.get("final").is_some());
}

#[test]
fn ceo_inbox_resolves_an_ambiguous_job_from_an_older_ledger() {
    let db = test_db();
    seed_workspace(&db, "ws-media", "video");
    db.with_conn(|conn| {
        conn.execute("INSERT INTO telemetry_media_jobs
            (job_id,workspace_id,studio_id,pack,operation,pool_id,endpoint_id,driver_id,status,created_at_ms)
            VALUES ('legacy','ws-media','video','render','export','media','old-endpoint','renderer','ambiguous',1)", [])?;
        Ok(())
    }).unwrap();
    let router = os_pool::ManagedPoolRouter::with_db([], db.clone()).unwrap();
    let queue = SqliteAttentionQueue::new(db.clone());
    let pending = block_on(queue.list_pending()).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, AttentionKind::AmbiguousAlert);
    assert_eq!(pending[0].workspace_id, "ws-media");
    assert_eq!(pending[0].payload_json["job_id"], "legacy");
    assert!(router.is_pool_fail_closed("media"));
    block_on(queue.resolve(&pending[0].id, json!({"verified": true}))).unwrap();
    assert!(!router.is_job_fail_closed("legacy"));
    assert_eq!(db.media_job("legacy").unwrap().unwrap().status, "resolved");
}

#[test]
fn concurrent_plan_roll_and_gate_ready_preserve_both_updates() {
    use std::sync::{Arc, Barrier};
    let path = std::env::temp_dir().join(format!(
        "meridian-workflow-{}-{}.db",
        std::process::id(),
        now_ms()
    ));
    let config = os_db::DbConfig::file(&path);
    let plan = WorkflowEngine::new(OsDb::open(&config).unwrap());
    let gate = WorkflowEngine::new(OsDb::open(&config).unwrap());
    let workspace = "ws-race";
    seed_workspace(plan.db(), workspace, "video");
    let original = WorkflowRecord {
        workspace_id: workspace.into(),
        studio_id: "video".into(),
        steps: make_steps(2),
        ..Default::default()
    };
    plan.save_workflow(&original).unwrap();

    let barrier = Arc::new(Barrier::new(2));
    for turn in 1..=24 {
        let mut steps = make_steps(2);
        steps[0].title = format!("Plan for turn {turn}");
        std::thread::scope(|scope| {
            let start = barrier.clone();
            let gate = &gate;
            scope.spawn(move || {
                start.wait();
                gate.mark_gate_ready(workspace, turn).unwrap();
            });
            barrier.wait();
            plan.roll_live_plan(workspace, steps.clone()).unwrap();
        });
        let saved = plan.load_workflow(workspace).unwrap().unwrap();
        assert_eq!(saved.steps, steps);
        assert_eq!(saved.ready_turn_seq, turn);
    }
    plan.save_workflow(&original).unwrap();
    assert_eq!(
        gate.load_workflow(workspace)
            .unwrap()
            .unwrap()
            .ready_turn_seq,
        24
    );
    drop((gate, plan));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn sop_masks_structured_credentials_before_preview_and_commit() {
    let db = test_db();
    let distiller = SopDistiller::new(db.clone());
    let mut draft = SopDraft::new(
        "oauth",
        "video",
        "OAuth",
        1,
        "The new access credential is plain-access",
    );
    draft.base_content = Some("The old refresh credential was plain-refresh".into());
    draft.method_json = json!({"oauth": [{"AcCeSs_ToKeN":"plain-access", "refresh_token":"plain-refresh",
        "id_token":"plain-id", "token_count":7}], "X-API-Key":"plain-api"});
    draft.gates_json = json!([{"Authorization":"plain-header","cookie":"plain-cookie",
        "Session_Token":"plain-session","password":98456321,"secret":{"nested":"plain-nested"}}]);
    let preview = distiller.prepare(draft, &[]).unwrap();
    let oauth = &preview.sanitized.method_json["oauth"][0];
    assert_eq!(oauth["AcCeSs_ToKeN"], "****");
    assert_eq!(oauth["token_count"], 7);
    assert_eq!(preview.sanitized.gates_json[0]["password"], "****");
    assert!(!preview.diff.is_empty());
    distiller.commit(&preview).unwrap();
    let stored: String = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT method_json || gates_json FROM sop_methods WHERE id='oauth'",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    for value in [serde_json::to_string(&preview).unwrap(), stored] {
        assert!(!value.contains("plain-"));
        assert!(!value.contains("98456321"));
    }
    let mut old_preview = preview;
    old_preview.sanitized.method_json["access_token"] = json!("plain-legacy");
    assert!(distiller.commit(&old_preview).is_err());
    assert!(
        !distiller
            .load_method("oauth")
            .unwrap()
            .unwrap()
            .method_json
            .to_string()
            .contains("plain-legacy")
    );
}

#[test]
fn sop_distillation_redacts_secrets_and_produces_line_diff() {
    let db = test_db();
    let distiller = SopDistiller::new(db.clone());
    let secret = "sk-live-ABCDEF123456";

    let draft = SopDraft {
        id: "sop-secret".to_string(),
        studio_id: "studio-code".to_string(),
        title: "Secret-free SOP".to_string(),
        version: 2,
        content: format!("# Plan\napi_key={secret}\nrender final"),
        method_json: json!({
            "summary": format!("use {secret} carefully"),
            "steps": ["open", "render"]
        }),
        gates_json: json!([
            {"phase": "final", "required_packs": ["render"], "human_confirm": true}
        ]),
        base_content: Some("# Plan\napi_key=OLD\nrender final".to_string()),
    };

    let preview = distiller
        .prepare(draft, &[secret.to_string()])
        .expect("prepare sop");
    assert_eq!(preview.redactions_count, 2);
    assert!(!preview.sanitized.content.contains(secret));
    assert!(!preview.sanitized.title.contains(secret));
    assert_eq!(preview.diff.modified, 1);
    assert!(preview.diff.changes.iter().all(|change| {
        change
            .before
            .as_deref()
            .map_or(true, |line| !line.contains(secret))
            && change
                .after
                .as_deref()
                .map_or(true, |line| !line.contains(secret))
    }));

    let committed = distiller.commit(&preview).expect("commit sop");
    assert_eq!(committed.id, "sop-secret");
    assert!(!committed.content().contains(secret));
    assert!(committed.content().contains("****"));
    assert_eq!(committed.redactions_count(), 2);

    let raw: (String, String, String) = db
        .with_conn(|conn| {
            let row = conn.query_row(
                "SELECT title, method_json, gates_json FROM sop_methods WHERE id = ?1",
                ("sop-secret",),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            Ok(row)
        })
        .expect("read sop row");
    assert!(!raw.0.contains(secret));
    assert!(!raw.1.contains(secret));
    assert!(!raw.2.contains(secret));
    let stored: Value = serde_json::from_str(&raw.1).expect("stored method json");
    assert_eq!(stored["redactions_count"].as_u64(), Some(2));
    assert!(
        stored["content"]
            .as_str()
            .expect("content")
            .contains("****")
    );

    let loaded = distiller
        .load_method("sop-secret")
        .expect("load method")
        .expect("method exists");
    assert_eq!(loaded.version, 2);
    assert!(!loaded.content().contains(secret));

    let mut second = SopDraft::new(
        "sop-secret-2",
        "studio-code",
        "Second sanitized SOP",
        1,
        format!("token={secret}\nsecond line"),
    );
    second.method_json = json!({ "summary": "second" });
    let result = distiller
        .distill_and_commit(second, &[secret.to_string()])
        .expect("distill and commit");
    assert!(!result.method.content().contains(secret));
    assert!(!result.diff.is_empty());
}

#[test]
fn sop_line_diff_is_structured_and_short_secrets_are_masked() {
    let changes = SopDistiller::diff_lines("alpha\nbeta\ngamma", "alpha\nBETA\ngamma\ndelta");
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].change, SopLineChange::Modified);
    assert_eq!(changes[0].line_no, 2);
    assert_eq!(changes[0].before.as_deref(), Some("beta"));
    assert_eq!(changes[0].after.as_deref(), Some("BETA"));
    assert_eq!(changes[1].change, SopLineChange::Added);
    assert_eq!(changes[1].after.as_deref(), Some("delta"));

    let removed = SopDistiller::diff_lines("alpha\nbeta\ngamma", "alpha\ngamma");
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].change, SopLineChange::Removed);
    assert_eq!(removed[0].before.as_deref(), Some("beta"));

    let redacted = SopDistiller::redact_text("token=abc123", &["abc123".to_string()]);
    assert_eq!(redacted.text, "token=****");
    assert_eq!(redacted.redactions, 1);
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
    assert_eq!(primary_json, "\"pool-primary\"");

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

use super::*;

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

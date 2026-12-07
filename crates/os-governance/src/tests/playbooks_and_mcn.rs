use super::*;
use os_db::{Account, DbConfig, ScopeRoleBinding};
use std::sync::Barrier;

const VIDEO: &str = "mcn-short-video-v1";
const CODE: &str = "code-crud-feature-v1";

fn account(id: &str, daily: f64, monthly: f64) -> Account {
    Account {
        account_id: id.into(),
        name: id.into(),
        platform: "video".into(),
        workspace_id: None,
        profile_tier: None,
        daily_budget_usd: daily,
        monthly_budget_usd: monthly,
        spent_today_usd: 0.0,
        spent_month_usd: 0.0,
        circuit_broken: false,
        circuit_reason: None,
        status: "active".into(),
        created_at: 1,
        updated_at: now_ms(),
    }
}

fn bind(db: &OsDb, scope: &str, id: &str, profile: Option<&str>, patch: Value, priority: i64) {
    db.save_scope_role_binding(&ScopeRoleBinding {
        binding_id: format!("{scope}:{id}:writer"),
        scope_type: scope.into(),
        scope_id: id.into(),
        role_id: "writer".into(),
        profile_id: profile.map(str::to_owned),
        override_json: patch.to_string(),
        priority,
        created_at: 1,
        updated_at: 1,
    })
    .unwrap();
}

fn step(id: &str, owner: &str) -> Value {
    json!({"id": id, "title": id, "owner_role": owner, "expected_outputs": [id]})
}

fn definition(id: &str, version: i64, steps: Vec<Value>) -> Value {
    json!({"id":id, "version":version, "scope":"video", "title":"Episode",
        "steps":steps, "role_overrides":[], "gates":[], "pitfall_notes":["check audio"]})
}

fn read_definition(db: &OsDb, method: &str, version: i64) -> Value {
    let row = db.sop_method_version(method, version).unwrap().unwrap();
    serde_json::from_str(&row.definition_json).unwrap()
}

fn file_db(name: &str) -> (DbConfig, OsDb, OsDb) {
    let path = std::env::temp_dir().join(format!(
        "meridian-{name}-{}-{}.db",
        std::process::id(),
        now_ms()
    ));
    let config = DbConfig::file(path);
    let first = OsDb::open(&config).unwrap();
    let second = OsDb::open(&config).unwrap();
    (config, first, second)
}

#[test]
fn seeds_all_roles_and_two_runnable_unified_methods_once() {
    let db = test_db();
    seed_playbook_defaults(&db).unwrap();
    seed_playbook_defaults(&db).unwrap();
    let roles = [
        "researcher",
        "writer",
        "coder",
        "reviewer",
        "director",
        "media_producer",
        "qa_auditor",
        "dept_head",
    ];
    for role in roles {
        assert_eq!(db.list_role_profiles(role).unwrap().len(), 3);
        for tier in ["Flagship", "Balanced", "Budget"] {
            let profile = db.role_profile_for_tier(role, tier).unwrap().unwrap();
            assert!(profile.daily_token_cap.unwrap() > 0);
            assert!(profile.model.is_some());
        }
    }
    assert_eq!(db.list_sop_methods(None).unwrap().len(), 2);
    for (id, scope) in [(VIDEO, "video"), (CODE, "code")] {
        let head = db.sop_method(id).unwrap().unwrap();
        let versions = db.list_sop_method_versions(id).unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(head.studio_id, scope);
        assert_eq!(head.version, 1);
        assert_eq!(head.method_json, versions[0].definition_json);
        let body = read_definition(&db, id, 1);
        let gates = GateEvaluator::parse(&head.gates_json).unwrap();
        let gate = &gates.gates()[0];
        assert!(gate.human_confirm);
        assert!(!gate.required_packs.is_empty());
        assert!(
            body["steps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|step| step["id"] == gate.phase)
        );
        for step in body["steps"].as_array().unwrap() {
            let result = resolve_role_binding(
                &db,
                &RoleBindingRequest {
                    role_id: step["owner_role"].as_str().unwrap(),
                    method_id: Some(id),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(result.source_level, RoleBindingLevel::Global);
            assert_eq!(result.tier, "balanced");
        }
    }
}

#[test]
fn resolves_all_four_levels_with_attribution_and_ephemeral_run_overrides() {
    let db = test_db();
    let mut request = RoleBindingRequest {
        role_id: "writer",
        ..Default::default()
    };
    bind(
        &db,
        "global",
        "*",
        Some("writer:flagship"),
        json!({"daily_token_cap":600}),
        0,
    );
    let global = resolve_role_binding(&db, &request).unwrap();
    assert_eq!(global.source_level, RoleBindingLevel::Global);
    assert_eq!(global.profile_id, "writer:flagship");
    assert_eq!(global.daily_token_cap, Some(600));

    seed_workspace(&db, "ws", "video");
    bind(
        &db,
        "workspace",
        "ws",
        None,
        json!({"model":"studio-model"}),
        0,
    );
    request.workspace_id = Some("ws");
    let workspace = resolve_role_binding(&db, &request).unwrap();
    assert_eq!(workspace.source_level, RoleBindingLevel::Workspace);
    assert_eq!(workspace.model.as_deref(), Some("studio-model"));
    assert_eq!(workspace.daily_token_cap, Some(600));

    let mut a = account("daily", 2.0, 20.0);
    a.workspace_id = Some("ws".into());
    a.profile_tier = Some("Budget".into());
    db.insert_account(&a).unwrap();
    request.workspace_id = None;
    request.account_id = Some("daily");
    let scoped = resolve_role_binding(&db, &request).unwrap();
    assert_eq!(scoped.source_level, RoleBindingLevel::Account);
    assert_eq!(scoped.tier, "budget");
    assert_eq!(scoped.daily_token_cap, Some(50_000));
    bind(
        &db,
        "account",
        "daily",
        None,
        json!({"pool_endpoint_id":"account-endpoint"}),
        0,
    );
    let mut method = definition("episode", 1, vec![step("script", "writer")]);
    method["role_overrides"] =
        json!([{"role_id":"writer","tier_id":"balanced","pool_id":"method-endpoint"}]);
    publish_method_version(&db, &method, "initial", "owner").unwrap();
    request.method_id = Some("episode");
    let playbook = resolve_role_binding(&db, &request).unwrap();
    assert_eq!(playbook.source_level, RoleBindingLevel::Method);
    assert_eq!(playbook.profile_id, "writer:balanced");
    assert_eq!(
        playbook.pool_endpoint_id.as_deref(),
        Some("method-endpoint")
    );

    let patch = RoleOverride {
        reasoning_effort: Some("high".into()),
        daily_token_cap: Some(0),
        ..Default::default()
    };
    request.run_override = Some(&patch);
    let run = resolve_role_binding(&db, &request).unwrap();
    assert_eq!(run.source_level, RoleBindingLevel::Run);
    assert_eq!(run.profile_id, playbook.profile_id);
    assert_eq!(run.pool_endpoint_id, playbook.pool_endpoint_id);
    assert_eq!(run.model, playbook.model);
    assert_eq!(run.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(run.daily_token_cap, Some(0));
    request.run_override = None;
    assert_eq!(resolve_role_binding(&db, &request).unwrap(), playbook);
    assert_eq!(read_definition(&db, "episode", 1), method);
    request.role_id = "reviewer";
    assert_eq!(
        resolve_role_binding(&db, &request).unwrap().source_level,
        RoleBindingLevel::Account
    );
    let writers_only = RoleOverride {
        role_id: Some("writer".into()),
        model: Some("one-off".into()),
        ..Default::default()
    };
    request.run_override = Some(&writers_only);
    assert_eq!(
        resolve_role_binding(&db, &request).unwrap().source_level,
        RoleBindingLevel::Account
    );
    request.role_id = "writer";
    assert_eq!(
        resolve_role_binding(&db, &request)
            .unwrap()
            .model
            .as_deref(),
        Some("one-off")
    );
}

#[test]
fn scoped_priority_account_ties_and_empty_overrides_are_deterministic() {
    let db = test_db();
    seed_workspace(&db, "newsroom", "video");
    let mut a = account("daily", 2.0, 20.0);
    a.workspace_id = Some("newsroom".into());
    db.insert_account(&a).unwrap();
    let empty = RoleOverride::default();
    let request = RoleBindingRequest {
        role_id: "writer",
        account_id: Some("daily"),
        run_override: Some(&empty),
        ..Default::default()
    };
    bind(
        &db,
        "workspace",
        "newsroom",
        None,
        json!({"model":"workspace","daily_token_cap":10}),
        5,
    );
    bind(
        &db,
        "account",
        "daily",
        None,
        json!({"model":"account","reasoning_effort":"low"}),
        5,
    );
    let tie = resolve_role_binding(&db, &request).unwrap();
    assert_eq!(tie.model.as_deref(), Some("account"));
    assert_eq!(tie.source_level, RoleBindingLevel::Account);
    assert_eq!(tie.daily_token_cap, Some(10));
    bind(
        &db,
        "workspace",
        "newsroom",
        None,
        json!({"model":"workspace"}),
        6,
    );
    let prioritized = resolve_role_binding(&db, &request).unwrap();
    assert_eq!(prioritized.model.as_deref(), Some("workspace"));
    assert_eq!(prioritized.source_level, RoleBindingLevel::Workspace);
    assert_eq!(prioritized.reasoning_effort.as_deref(), Some("low"));
}

#[test]
fn rejects_missing_mismatched_or_malformed_role_sources() {
    let db = test_db();
    let mut req = RoleBindingRequest {
        role_id: "unknown",
        ..Default::default()
    };
    assert!(matches!(
        resolve_role_binding(&db, &req),
        Err(OsError::NotFound(_))
    ));
    req.role_id = "writer";
    req.account_id = Some("absent");
    assert!(matches!(
        resolve_role_binding(&db, &req),
        Err(OsError::NotFound(_))
    ));
    seed_workspace(&db, "home", "video");
    let mut a = account("absent", 1.0, 1.0);
    a.workspace_id = Some("home".into());
    db.insert_account(&a).unwrap();
    req.workspace_id = Some("other");
    assert!(matches!(
        resolve_role_binding(&db, &req),
        Err(OsError::InvalidArgument(_))
    ));
    req.workspace_id = None;
    req.method_id = Some("missing");
    assert!(matches!(
        resolve_role_binding(&db, &req),
        Err(OsError::NotFound(_))
    ));
    req.method_id = None;
    let other_role = RoleOverride {
        profile_id: Some("coder:balanced".into()),
        ..Default::default()
    };
    req.run_override = Some(&other_role);
    assert!(matches!(
        resolve_role_binding(&db, &req),
        Err(OsError::NotFound(_))
    ));
    req.run_override = None;
    bind(
        &db,
        "account",
        "absent",
        None,
        json!({"daily_token_cap":-5}),
        0,
    );
    assert!(matches!(
        resolve_role_binding(&db, &req),
        Err(OsError::InvalidArgument(_))
    ));
    bind(&db, "account", "absent", None, json!("invalid object"), 0);
    assert!(matches!(
        resolve_role_binding(&db, &req),
        Err(OsError::Storage(_))
    ));
}

#[test]
fn version_diff_uses_stable_steps_and_rollback_restores_the_complete_definition() {
    let db = test_db();
    let old = definition(
        "story",
        1,
        vec![
            step("idea", "writer"),
            step("old", "writer"),
            step("qa", "reviewer"),
        ],
    );
    let v1 = publish_method_version(&db, &old, "first", "author").unwrap();
    let mut new = definition(
        "story",
        2,
        vec![
            step("intro", "director"),
            step("idea", "researcher"),
            step("qa", "reviewer"),
        ],
    );
    new["title"] = json!("New title");
    new["scope"] = json!("research");
    new["role_overrides"] = json!({"reviewer":{"tier":"flagship"}});
    new["gates"] =
        json!([{"after_step":"qa","programmatic_checks":["quality"],"human_confirm":true}]);
    let v2 = publish_method_version(&db, &new, "revise", "editor").unwrap();
    let diff = diff_method_versions(&db, "story", 1, 2).unwrap();
    let changes: Vec<_> = diff
        .iter()
        .map(|d| (d.step_id.as_str(), d.change))
        .collect();
    assert_eq!(
        changes,
        [
            ("old", StepChange::Removed),
            ("intro", StepChange::Added),
            ("idea", StepChange::Modified)
        ]
    );
    assert_eq!(diff[2].before.as_ref().unwrap()["owner_role"], "writer");
    assert_eq!(diff[2].after.as_ref().unwrap()["owner_role"], "researcher");
    let mut reordered = new.clone();
    reordered["version"] = json!(3);
    reordered["steps"].as_array_mut().unwrap().swap(0, 2);
    publish_method_version(&db, &reordered, "move steps", "editor").unwrap();
    let moves = diff_method_versions(&db, "story", 2, 3).unwrap();
    assert_eq!(moves.len(), 2);
    assert!(
        moves
            .iter()
            .all(|d| d.change == StepChange::Moved && d.before_index != d.after_index)
    );
    let restored = rollback_method_version(&db, "story", 1, "owner").unwrap();
    assert_eq!(restored.version_num, 4);
    assert_eq!(restored.created_by, "owner");
    assert!(restored.changelog.contains("v1"));
    let mut expected = old;
    expected["version"] = json!(4);
    assert_eq!(read_definition(&db, "story", 4), expected);
    let head = db.sop_method("story").unwrap().unwrap();
    assert_eq!(
        (
            head.title.as_str(),
            head.studio_id.as_str(),
            head.gates_json.as_str()
        ),
        ("Episode", "video", "[]")
    );
    assert_eq!(head.method_json, restored.definition_json);
    assert!(diff_method_versions(&db, "story", 1, 4).unwrap().is_empty());
    assert_eq!(db.sop_method_version("story", 1).unwrap(), Some(v1));
    assert_eq!(db.sop_method_version("story", 2).unwrap(), Some(v2));
    seed_playbook_defaults(&db).unwrap();
    assert_eq!(db.list_sop_method_versions("story").unwrap().len(), 4);
}

#[test]
fn first_publish_from_0001_preserves_the_legacy_sop_for_diff_and_rollback() {
    let db = test_db();
    let legacy = os_db::SopMethod {
        id: "custom".into(),
        studio_id: "research".into(),
        title: "Research notes".into(),
        version: 7,
        method_json: r#"{"content":"check sources","steps":["scan"]}"#.into(),
        gates_json: r#"[{"phase":"done","human_confirm":true}]"#.into(),
        updated_at_ms: 17,
    };
    db.save_sop_method(&legacy).unwrap();
    let new = definition("custom", 8, vec![step("scan", "researcher")]);
    publish_method_version(&db, &new, "structure the brief", "editor").unwrap();
    let old = read_definition(&db, "custom", 7);
    assert_eq!(old["content"], "check sources");
    assert_eq!(old["gates"][0]["phase"], "done");
    assert_eq!(
        diff_method_versions(&db, "custom", 7, 8).unwrap()[0].change,
        StepChange::Modified
    );
    rollback_method_version(&db, "custom", 7, "editor").unwrap();
    let restored = db.sop_method("custom").unwrap().unwrap();
    assert_eq!(
        (restored.title, restored.studio_id, restored.version),
        (legacy.title, legacy.studio_id, 9)
    );
    assert_eq!(read_definition(&db, "custom", 9)["steps"], json!(["scan"]));
}

#[test]
fn reviewed_distiller_edits_publish_redacted_unified_snapshots() {
    let db = test_db();
    let distiller = SopDistiller::new(db.clone());
    let original = read_definition(&db, CODE, 1);
    let mut draft = SopDraft::new(CODE, "code", "Reviewed CRUD", 2, "Checked internal-token");
    draft.gates_json = original["gates"].clone();
    draft.method_json = original.clone();
    draft.method_json["steps"][0]["title"] = json!("Review internal-token");
    let preview = distiller
        .prepare(draft, &["internal-token".into()])
        .unwrap();
    let saved = distiller.commit(&preview).unwrap();
    assert_eq!(saved, distiller.load_method(CODE).unwrap().unwrap());
    assert_eq!(saved.method_json, read_definition(&db, CODE, 2));
    assert_eq!(saved.method_json["title"], "Reviewed CRUD");
    assert!(!saved.method_json.to_string().contains("internal-token"));
    assert_eq!(read_definition(&db, CODE, 1), original);
    assert!(matches!(
        distiller.commit(&preview),
        Err(OsError::Conflict(_))
    ));
    assert_eq!(db.list_sop_method_versions(CODE).unwrap().len(), 2);
}

#[test]
fn invalid_versions_and_missing_history_leave_the_head_untouched() {
    let db = test_db();
    let head = db.sop_method(CODE).unwrap();
    let mut candidate = read_definition(&db, CODE, 1);
    candidate["version"] = json!(3);
    assert!(matches!(
        publish_method_version(&db, &candidate, "skip", "author"),
        Err(OsError::Conflict(_))
    ));
    candidate["version"] = json!(2);
    let mut duplicate = candidate.clone();
    let first = duplicate["steps"][0].clone();
    duplicate["steps"].as_array_mut().unwrap().push(first);
    assert!(publish_method_version(&db, &duplicate, "duplicate", "author").is_err());
    candidate["role_overrides"] =
        json!([{"role_id":"coder","tier":"budget"},{"role_id":"coder","tier":"balanced"}]);
    assert!(publish_method_version(&db, &candidate, "ambiguous", "author").is_err());
    candidate["role_overrides"] = json!([]);
    candidate["api_key"] = json!("unmasked");
    assert!(publish_method_version(&db, &candidate, "unsafe preview", "author").is_err());
    assert!(matches!(
        rollback_method_version(&db, CODE, 66, "editor"),
        Err(OsError::NotFound(_))
    ));
    assert!(matches!(
        diff_method_versions(&db, CODE, 66, 1),
        Err(OsError::NotFound(_))
    ));
    assert_eq!(db.sop_method(CODE).unwrap(), head);
    assert_eq!(db.list_sop_method_versions(CODE).unwrap().len(), 1);
}

#[test]
fn competing_publishers_create_one_revision_across_database_connections() {
    let (config, a, b) = file_db("publish-race");
    let mut candidate = read_definition(&a, VIDEO, 1);
    candidate["version"] = json!(2);
    let mut other = candidate.clone();
    other["title"] = json!("Different edit");
    let start = Barrier::new(2);
    let (first, second) = std::thread::scope(|s| {
        let editor = s.spawn(|| {
            start.wait();
            publish_method_version(&b, &other, "revision", "second")
        });
        start.wait();
        (
            publish_method_version(&a, &candidate, "revision", "first"),
            editor.join().unwrap(),
        )
    });
    let winner = match (first, second) {
        (Ok(v), Err(OsError::Conflict(_))) | (Err(OsError::Conflict(_)), Ok(v)) => v,
        outcomes => panic!("unexpected publisher outcomes: {outcomes:?}"),
    };
    a.migrate_idempotent().unwrap();
    assert_eq!(
        a.sop_method(VIDEO).unwrap().unwrap().method_json,
        winner.definition_json
    );
    assert_eq!(b.list_sop_method_versions(VIDEO).unwrap().len(), 2);
    drop((a, b));
    std::fs::remove_file(config.path).unwrap();
}

#[test]
fn daily_cap_blocks_dispatch_and_books_in_flight_spend() {
    let db = test_db();
    let a = account("daily", 1.0, 100.0);
    db.insert_account(&a).unwrap();
    for _ in 0..9 {
        check_account_budget(&db, "daily").unwrap();
        record_account_spend(&db, "daily", 0.1).unwrap();
    }
    assert!(matches!(
        record_account_spend(&db, "daily", 0.1),
        Err(OsError::Conflict(_))
    ));
    let tripped = db.account("daily").unwrap().unwrap();
    assert_eq!(
        (tripped.spent_today_usd, tripped.spent_month_usd),
        (1.0, 1.0)
    );
    assert!(tripped.circuit_broken);
    assert!(
        tripped
            .circuit_reason
            .as_deref()
            .unwrap()
            .contains("daily budget")
    );
    assert!(check_account_budget(&db, "daily").is_err());
    assert!(record_account_spend(&db, "daily", 2.5).is_err());
    let booked = db.account("daily").unwrap().unwrap();
    assert_eq!((booked.spent_today_usd, booked.spent_month_usd), (3.5, 3.5));
    assert!(booked.circuit_broken);
}

#[test]
fn monthly_overshoot_zero_limits_and_existing_latches_block_independently() {
    let db = test_db();
    let mut monthly = account("monthly", 10.0, 20.0);
    monthly.spent_month_usd = 19.0;
    db.insert_account(&monthly).unwrap();
    assert!(record_account_spend(&db, "monthly", 1.25).is_err());
    let saved = db.account("monthly").unwrap().unwrap();
    assert_eq!(
        (saved.spent_today_usd, saved.spent_month_usd),
        (1.25, 20.25)
    );
    assert!(saved.circuit_reason.unwrap().contains("monthly budget"));
    let mut exact = account("month-end", 10.0, 30.0);
    exact.spent_month_usd = 30.0;
    db.insert_account(&exact).unwrap();
    assert!(matches!(
        check_account_budget(&db, "month-end"),
        Err(OsError::Conflict(_))
    ));
    assert!(db.account("month-end").unwrap().unwrap().circuit_broken);
    let mut large = account("large", f64::MAX, f64::MAX);
    large.spent_today_usd = f64::MAX / 2.0;
    db.insert_account(&large).unwrap();
    assert!(matches!(
        record_account_spend(&db, "large", f64::MAX),
        Err(OsError::Conflict(_))
    ));
    assert!(db.account("large").unwrap().unwrap().circuit_broken);
    db.insert_account(&account("zero", 0.0, 0.0)).unwrap();
    assert!(check_account_budget(&db, "zero").is_err());
    let zero = db.account("zero").unwrap().unwrap();
    assert!(zero.circuit_broken);
    assert!(zero.circuit_reason.unwrap().contains("daily and monthly"));
    let mut capped = account("import", 5.0, 40.0);
    capped.spent_today_usd = 5.0;
    db.insert_account(&capped).unwrap();
    assert!(record_account_spend(&db, "import", 1.0).is_err());
    assert_eq!(db.account("import").unwrap().unwrap().spent_today_usd, 6.0);
    let mut manual = account("manual", 50.0, 100.0);
    manual.circuit_broken = true;
    manual.circuit_reason = Some("operator hold".into());
    db.insert_account(&manual).unwrap();
    assert!(record_account_spend(&db, "manual", 1.0).is_err());
    let held = db.account("manual").unwrap().unwrap();
    assert_eq!((held.spent_today_usd, held.spent_month_usd), (1.0, 1.0));
    assert_eq!(held.circuit_reason, manual.circuit_reason);
    assert!(held.circuit_broken);
}

#[test]
fn invalid_spend_and_unknown_accounts_cannot_change_the_ledger() {
    let db = test_db();
    let original = account("one", 1.0, 10.0);
    db.insert_account(&original).unwrap();
    for value in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(matches!(
            record_account_spend(&db, "one", value),
            Err(OsError::InvalidArgument(_))
        ));
    }
    assert!(matches!(
        check_account_budget(&db, "missing"),
        Err(OsError::NotFound(_))
    ));
    assert!(matches!(
        record_account_spend(&db, "missing", 1.0),
        Err(OsError::NotFound(_))
    ));
    record_account_spend(&db, "one", 0.0).unwrap();
    assert_eq!(db.account("one").unwrap(), Some(original));
    record_account_spend(&db, "one", 0.0000000001).unwrap();
    assert_eq!(
        db.account("one").unwrap().unwrap().spent_today_usd,
        0.0000000001
    );
}

#[test]
fn concurrent_spend_is_serialized_and_the_latch_survives_reopening() {
    let (config, a, b) = file_db("account-race");
    a.insert_account(&account("race", 5.0, 100.0)).unwrap();
    a.insert_account(&account("other", 5.0, 100.0)).unwrap();
    let start = Barrier::new(2);
    let charge = |db: &OsDb| {
        start.wait();
        (0..10)
            .filter(|_| record_account_spend(db, "race", 1.0).is_ok())
            .count()
    };
    let allowed = std::thread::scope(|s| {
        let other = s.spawn(|| charge(&b));
        charge(&a) + other.join().unwrap()
    });
    assert_eq!(allowed, 4);
    drop((a, b));
    let reopened = OsDb::open(&config).unwrap();
    assert!(check_account_budget(&reopened, "race").is_err());
    let saved = reopened.account("race").unwrap().unwrap();
    assert_eq!((saved.spent_today_usd, saved.spent_month_usd), (20.0, 20.0));
    check_account_budget(&reopened, "other").unwrap();
    drop(reopened);
    std::fs::remove_file(config.path).unwrap();
}

#[test]
fn utc_midnight_rolls_only_due_periods_and_preserves_operator_freezes() {
    let db = test_db();
    const DAY: i64 = 86_400_000;
    let jan30_end = 30 * DAY - 1;
    for (id, reason, monthly) in [
        ("daily", "daily budget reached for account daily", 7.0),
        (
            "both",
            "daily and monthly budget reached for account both",
            10.0,
        ),
        ("manual", "manual: audit", 7.0),
        ("operator", "operator hold", 7.0),
    ] {
        let mut row = account(id, 2.0, 10.0);
        row.updated_at = jan30_end;
        row.spent_today_usd = 2.0;
        row.spent_month_usd = monthly;
        row.circuit_broken = true;
        row.circuit_reason = Some(reason.into());
        db.insert_account(&row).unwrap();
        assert!(check_account_budget_at(&db, id, jan30_end).is_err());
        assert_eq!(
            check_account_budget_at(&db, id, jan30_end + 1).is_ok(),
            id == "daily"
        );
        let next = db.account(id).unwrap().unwrap();
        assert_eq!((next.spent_today_usd, next.spent_month_usd), (0.0, monthly));
        assert_eq!(
            check_account_budget_at(&db, id, 31 * DAY).is_ok(),
            matches!(id, "daily" | "both")
        );
        let next = db.account(id).unwrap().unwrap();
        assert_eq!((next.spent_today_usd, next.spent_month_usd), (0.0, 0.0));
        if matches!(id, "manual" | "operator") {
            assert_eq!(next.circuit_reason.as_deref(), Some(reason));
        }
    }
}

#[test]
fn publish_and_rollback_allocate_past_immutable_canaries() {
    let db = test_db();
    let insert_trial = |n| {
        let mut trial = db.sop_method_version(VIDEO, 1).unwrap().unwrap();
        let mut body = read_definition(&db, VIDEO, 1);
        body["version"] = json!(n);
        body["title"] = json!(format!("Trial {n}"));
        trial.version_num = n;
        trial.version_id = format!("trial-{n}");
        trial.canary_state = "canary".into();
        trial.definition_json = body.to_string();
        db.insert_sop_method_version(&trial).unwrap();
        trial
    };
    let trial = insert_trial(2);
    let body = read_definition(&db, VIDEO, 2);
    let published = publish_method_version(&db, &body, "promote trial", "owner").unwrap();
    assert_eq!(
        (published.version_num, published.canary_state.as_str()),
        (3, "active")
    );
    assert_eq!(db.sop_method_version(VIDEO, 2).unwrap(), Some(trial));
    let later = insert_trial(4);
    let restored = rollback_method_version(&db, VIDEO, 1, "owner").unwrap();
    assert_eq!(restored.version_num, 5);
    assert_eq!(db.sop_method_version(VIDEO, 4).unwrap(), Some(later));
    let mut original = read_definition(&db, VIDEO, 1);
    original["version"] = json!(5);
    assert_eq!(read_definition(&db, VIDEO, 5), original);
    assert_eq!(db.sop_method(VIDEO).unwrap().unwrap().version, 5);
    let reserved = insert_trial(6);
    original["version"] = json!(6);
    original["title"] = json!("Independent publication");
    let published = publish_method_version(&db, &original, "publish edit", "editor").unwrap();
    assert_eq!(published.version_num, 7);
    assert_eq!(
        read_definition(&db, VIDEO, 7)["title"],
        "Independent publication"
    );
    assert_eq!(db.sop_method_version(VIDEO, 6).unwrap(), Some(reserved));
}

#[test]
fn approved_sop_rollback_and_attention_resolution_commit_together() {
    let db = test_db();
    seed_workspace(&db, "ws-attention", "studio-attention");
    seed_thread(&db, "ws-attention", "thread-attention", "studio-attention");
    let mut newer = read_definition(&db, VIDEO, 1);
    newer["version"] = json!(2);
    newer["title"] = json!("Updated method");
    publish_method_version(&db, &newer, "update", "owner").unwrap();

    let queue = SqliteAttentionQueue::new(db.clone());
    let mut item = attention_item("approve-rollback", AttentionKind::Approval, 1, 1);
    item.payload_json = json!({"gate":"sop", "method_id":VIDEO, "action":"rollback", "version":1});
    block_on(queue.enqueue(item)).unwrap();

    db.with_conn(|conn| Ok(conn.execute_batch(
        "CREATE TEMP TRIGGER abort_attention_resolution BEFORE UPDATE OF status ON attention_queue
         WHEN NEW.id = 'approve-rollback' AND NEW.status = 'resolved'
         BEGIN
             SELECT RAISE(ABORT, 'SOP head was not updated first')
              WHERE NOT EXISTS (SELECT 1 FROM sop_methods WHERE id = 'mcn-short-video-v1' AND version = 3);
             SELECT RAISE(ABORT, 'forced attention update failure');
         END;",
    )?)).unwrap();

    let approval = json!({"approved":true});
    let error = resolve_attention_and_apply(&db, "approve-rollback", approval.clone()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("forced attention update failure")
    );
    assert_eq!(db.sop_method(VIDEO).unwrap().unwrap().version, 2);
    assert!(db.sop_method_version(VIDEO, 3).unwrap().is_none());
    let pending = db.attention_item("approve-rollback").unwrap().unwrap();
    assert_eq!(pending.status, ATTENTION_STATUS_PENDING);
    assert_eq!(pending.resolved_at_ms, None);

    db.with_conn(|conn| Ok(conn.execute_batch("DROP TRIGGER abort_attention_resolution")?))
        .unwrap();
    let (resolved, job_id) =
        resolve_attention_and_apply(&db, "approve-rollback", approval.clone()).unwrap();
    assert_eq!(job_id, None);
    assert_eq!(resolved.status, ATTENTION_STATUS_RESOLVED);
    assert_eq!(resolved.payload_json["resolution"], approval);
    let stored = db.attention_item("approve-rollback").unwrap().unwrap();
    assert_eq!(stored.status, ATTENTION_STATUS_RESOLVED);
    assert_eq!(
        stored.resolved_at_ms,
        resolved.payload_json["resolved_at_ms"].as_i64()
    );
    let mut original = read_definition(&db, VIDEO, 1);
    original["version"] = json!(3);
    let head = db.sop_method(VIDEO).unwrap().unwrap();
    assert_eq!(head.version, 3);
    assert_eq!(
        serde_json::from_str::<Value>(&head.method_json).unwrap(),
        original
    );

    let (retried, _) =
        resolve_attention_and_apply(&db, "approve-rollback", json!({"approved":false})).unwrap();
    assert_eq!(retried.payload_json, resolved.payload_json);
    assert_eq!(db.sop_method(VIDEO).unwrap().unwrap().version, 3);
}

#[test]
fn approved_sop_publish_activates_an_immutable_draft() {
    let db = test_db();
    seed_workspace(&db, "ws-attention", "studio-attention");
    seed_thread(&db, "ws-attention", "thread-attention", "studio-attention");
    let mut draft = db.sop_method_version(VIDEO, 1).unwrap().unwrap();
    let mut definition = read_definition(&db, VIDEO, 1);
    definition["version"] = json!(2);
    definition["title"] = json!("Reviewed draft");
    draft.version_id = "reviewed-draft".into();
    draft.version_num = 2;
    draft.definition_json = definition.to_string();
    draft.canary_state = "draft".into();
    db.insert_sop_method_version(&draft).unwrap();

    let queue = SqliteAttentionQueue::new(db.clone());
    let mut item = attention_item("approve-publish", AttentionKind::Approval, 1, 1);
    item.payload_json = json!({"gate":"sop", "method_id":VIDEO, "action":"publish", "version":2});
    block_on(queue.enqueue(item)).unwrap();
    block_on(queue.resolve("approve-publish", json!({"approved":true}))).unwrap();

    let head = db.sop_method(VIDEO).unwrap().unwrap();
    assert_eq!(head.version, 3);
    assert_eq!(head.title, "Reviewed draft");
    assert_eq!(db.sop_method_version(VIDEO, 2).unwrap(), Some(draft));
    assert_eq!(
        db.sop_method_version(VIDEO, 3)
            .unwrap()
            .unwrap()
            .canary_state,
        "active"
    );
    assert_eq!(
        db.attention_item("approve-publish")
            .unwrap()
            .unwrap()
            .status,
        ATTENTION_STATUS_RESOLVED
    );
}

#[test]
fn settings_edits_roll_old_spend_before_advancing_the_ledger_timestamp() {
    let db = test_db();
    let mut row = account("settings", 2.0, 10.0);
    row.updated_at = 1;
    row.spent_today_usd = 2.0;
    row.spent_month_usd = 8.0;
    row.circuit_broken = true;
    row.circuit_reason = Some("daily budget reached for account settings".into());
    db.insert_account(&row).unwrap();
    row.name = "new name".into();
    row.updated_at = 86_400_000;
    assert!(db.update_account_settings(&row).unwrap());
    let budget = account_budget_at(&db, "settings", row.updated_at).unwrap();
    assert_eq!((budget.spent_today_usd, budget.spent_month_usd), (0.0, 8.0));
    assert!(!budget.circuit_broken);
}

#[test]
fn bulk_budget_rollover_persists_all_batches_and_preserves_manual_freezes() {
    let db = test_db();
    for id in 0..165 {
        let mut row = account(&format!("budget-{id:03}"), 10.0, 100.0);
        row.updated_at = 1;
        row.spent_today_usd = 5.0;
        row.spent_month_usd = 12.0;
        if id == 164 {
            row.circuit_broken = true;
            row.circuit_reason = Some("manual: review".into());
        }
        db.insert_account(&row).unwrap();
    }
    let rows = account_budgets_at(&db, 86_400_000).unwrap();
    assert_eq!(rows.len(), 165);
    assert!(
        rows.iter()
            .all(|a| a.spent_today_usd == 0.0 && a.spent_month_usd == 12.0)
    );
    assert_eq!(
        rows.last().unwrap().circuit_reason.as_deref(),
        Some("manual: review")
    );
    assert_eq!(rows, db.list_accounts(None).unwrap());
}

#[test]
fn role_binding_and_playbook_publication_enforce_boundary_invariants() {
    let db = test_db();
    assert!(matches!(
        resolve_role_binding(
            &db,
            &RoleBindingRequest {
                role_id: "   ",
                ..Default::default()
            }
        ),
        Err(OsError::InvalidArgument(_))
    ));

    let mismatched = RoleOverride {
        profile_id: Some("writer:flagship".into()),
        tier: Some("budget".into()),
        ..Default::default()
    };
    assert!(matches!(
        resolve_role_binding(
            &db,
            &RoleBindingRequest {
                role_id: "writer",
                run_override: Some(&mismatched),
                ..Default::default()
            }
        ),
        Err(OsError::NotFound(_))
    ));

    let valid = definition("edge-sop", 1, vec![step("s1", "writer")]);
    assert!(matches!(
        publish_method_version(&db, &valid, "init", "   "),
        Err(OsError::InvalidArgument(_))
    ));

    let mut bad_steps = valid;
    bad_steps["steps"] = json!("not-an-array");
    assert!(matches!(
        publish_method_version(&db, &bad_steps, "init", "author"),
        Err(OsError::InvalidArgument(_))
    ));
}

use super::*;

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

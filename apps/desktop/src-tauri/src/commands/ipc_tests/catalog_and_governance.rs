use super::*;

#[test]
fn ipc_catalog_uses_seeded_and_legacy_methods_and_preserves_configured_profiles() {
    let state = AppState::in_memory().unwrap();
    let mut writer = state
        .app
        .db()
        .role_profile_for_tier("writer", "balanced")
        .unwrap()
        .unwrap();
    writer.model = Some("my-writer".into());
    state.app.db().save_role_profile(&writer).unwrap();
    state.app.db().migrate_idempotent().unwrap();
    state
        .app
        .db()
        .save_sop_method(&os_db::SopMethod {
            id: "legacy".into(),
            studio_id: "video".into(),
            title: "Old".into(),
            version: 7,
            method_json: r#"{"steps":["draft"],"template":"memo"}"#.into(),
            gates_json: r#"[{"phase":"draft","required_packs":["review"]}]"#.into(),
            updated_at_ms: 8,
        })
        .unwrap();
    let ipc = Ipc::new(state);
    let profiles = ipc.call("list_role_profiles", json!({})).unwrap();
    assert_eq!(profiles.as_array().unwrap().len(), 3);
    let tier = profiles
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "balanced")
        .unwrap();
    let role = tier["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["role_id"] == "writer")
        .unwrap();
    assert_eq!(role["model"], "my-writer");
    assert_eq!(role["fallback_pool_ids"], json!([]));
    let methods = ipc.call("list_unified_methods", json!({})).unwrap();
    assert_eq!(methods.as_array().unwrap().len(), 3);
    let builtin = methods
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == VIDEO)
        .unwrap();
    assert_eq!(builtin["active_version"], 1);
    assert_eq!(builtin["versions"][0]["steps"][1]["owner_role"], "writer");
    let old = methods
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "legacy")
        .unwrap();
    assert_eq!(old["versions"][0]["version"], 7);
    assert_eq!(
        old["versions"][0]["steps"][0]["expected_outputs"],
        json!([])
    );
    assert_eq!(
        old["versions"][0]["gates"][0]["programmatic_checks"],
        json!(["review"])
    );
}

#[test]
fn ipc_binding_uses_governance_scopes_and_the_requested_snapshot() {
    let state = AppState::in_memory().unwrap();
    account(&state);
    state
        .app
        .db()
        .save_scope_role_binding(&ScopeRoleBinding {
            binding_id: "account-scope".into(),
            scope_type: "account".into(),
            scope_id: "channel".into(),
            role_id: "writer".into(),
            profile_id: None,
            override_json: r#"{"daily_token_cap":12}"#.into(),
            priority: 1,
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
    let mut body: Value = serde_json::from_str(
        &state
            .app
            .db()
            .sop_method(VIDEO)
            .unwrap()
            .unwrap()
            .method_json,
    )
    .unwrap();
    body["version"] = json!(2);
    body["role_overrides"] = json!({"writer":{"tier":"flagship"}});
    os_governance::publish_method_version(state.app.db(), &body, "new writer", "owner").unwrap();
    body["version"] = json!(3);
    body["role_overrides"] = json!([]);
    os_governance::publish_method_version(state.app.db(), &body, "use account", "owner").unwrap();
    let ipc = Ipc::new(state);
    let resolve = |r| ipc.call("resolve_role_binding", json!({"request":r}));
    let scoped =
        resolve(json!({"roleId":"writer","accountId":"channel","methodId":VIDEO})).unwrap();
    assert_eq!(scoped["source"], "account");
    assert_eq!(scoped["daily_token_cap"], 12);
    let request = json!({"role_id":"writer", "scopes":[{"kind":"account","id":"channel"}],
        "method":{"id":VIDEO, "version":2,"role_overrides":[]}});
    let pinned = resolve(request.clone()).unwrap();
    assert_eq!(pinned["tier_id"], "flagship");
    assert_eq!(pinned["source"], "method");
    let mut run = request;
    run["runOverride"] = json!({"roleId":"writer", "dailyTokenCap":9, "reasoningEffort":"low"});
    let patched = resolve(run).unwrap();
    assert_eq!(patched["source"], "run");
    assert_eq!(patched["tier_id"], "flagship");
    assert_eq!(patched["daily_token_cap"], 9);
    assert_eq!(
        resolve(json!({"role_id":"missing"})).unwrap_err()["code"],
        "not_found"
    );
}

#[test]
fn ipc_qa_accepts_both_casings_persists_evidence_and_reads_it_without_resubmission() {
    let state = AppState::in_memory().unwrap();
    let ipc = Ipc::new(state.clone());
    let ids = json!({"projectId":"project","methodId":VIDEO,"version":1});
    let eval = |args| ipc.call("evaluate_qa_gate", args);
    let provisional = eval(ids.clone()).unwrap();
    assert_eq!(provisional["decision"], "needs_review");
    assert_eq!(provisional["score"], 0);
    assert!(
        state
            .app
            .db()
            .qa_reports_for_run("project")
            .unwrap()
            .is_empty()
    );
    let metrics = json!({"deliverableId":"cut","hookQualityScore":1.0,"integratedLufs":-15.0,
        "blackFrameRatio":0.0,"subtitleCoverage":1.0,"actualWidth":720,"actualHeight":1280,
        "expectedWidth":720,"expectedHeight":1280});
    let mut submit = json!({"project_id":"project","method_id":VIDEO,"version":1,"report_id":"report","metrics":metrics});
    let pass = eval(submit.clone()).unwrap();
    assert_eq!(pass["decision"], "await_publish_approval");
    assert_eq!(pass["rubric"].as_array().unwrap().len(), 6);
    assert_eq!(pass["score"], 100);
    assert_eq!(eval(ids.clone()).unwrap(), pass);
    assert_eq!(eval(submit.clone()).unwrap(), pass);
    assert_eq!(
        state.app.db().qa_reports_for_run("project").unwrap().len(),
        1
    );
    submit["metrics"]["integratedLufs"] = json!(-40);
    assert_eq!(eval(submit.clone()).unwrap_err()["code"], "conflict");
    submit["report_id"] = json!("rework");
    let fail = eval(submit).unwrap();
    assert_eq!(fail["decision"], "needs_review");
    assert_eq!(fail["rubric"][1]["passed"], false);
    assert_eq!(fail["verdict"], "escalate_ceo");
    assert_eq!(
        ipc.call("list_ceo_digest", json!({})).unwrap()[0]["qa_failures"],
        1
    );
    let mut wrong_version = ids;
    wrong_version["version"] = json!(2);
    assert_eq!(eval(wrong_version).unwrap_err()["code"], "not_found");
}

#[test]
fn ipc_lists_positional_array_gates_and_keeps_object_extensions() {
    let state = AppState::in_memory().unwrap();
    state
        .app
        .db()
        .save_sop_method(&os_db::SopMethod {
            id: "arrays".into(),
            studio_id: "video".into(),
            title: "Mixed gates".into(),
            version: 1,
            method_json: r#"{"steps":["cut","publish"]}"#.into(),
            gates_json: json!({"gates":[["cut",["media"],false],
            {"after_step":"publish","human_confirm":true,"notes":"CEO"}]})
            .to_string(),
            updated_at_ms: 1,
        })
        .unwrap();
    let methods = Ipc::new(state)
        .call("list_unified_methods", json!({}))
        .unwrap();
    let method = methods
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "arrays")
        .unwrap();
    assert_eq!(
        method["versions"][0]["gates"],
        json!([
            {"after_step":"cut","programmatic_checks":["media"],"human_confirm":false},
            {"after_step":"publish","programmatic_checks":[],"human_confirm":true,"notes":"CEO"}
        ])
    );
}

#[test]
fn ipc_method_change_queues_one_approval_for_the_requested_snapshot() {
    let state = AppState::in_memory().unwrap();
    studio_thread(&state, "video");
    let mut draft = state
        .app
        .db()
        .sop_method_version(VIDEO, 1)
        .unwrap()
        .unwrap();
    draft.version_num = 2;
    draft.version_id = "draft".into();
    draft.canary_state = "draft".into();
    let mut body: Value = serde_json::from_str(&draft.definition_json).unwrap();
    body["version"] = json!(2);
    body["steps"][0]["title"] = json!("Revised brief");
    draft.definition_json = body.to_string();
    state.app.db().insert_sop_method_version(&draft).unwrap();
    let ipc = Ipc::new(state.clone());
    let args = json!({"methodId":VIDEO, "action":"canary", "version":2});
    let item = ipc.call("request_method_change", args.clone()).unwrap();
    assert_eq!(item["thread_id"], "video-thread");
    assert_eq!(item["kind"], "approval");
    assert_eq!(item["status"], "pending");
    assert_eq!(item["payload_json"]["method_id"], VIDEO);
    assert_eq!(item["payload_json"]["version"], 2);
    assert_eq!(item["payload_json"]["action"], "canary");
    assert!(
        item["payload_json"]["diff"]
            .as_str()
            .unwrap()
            .contains("brief")
    );
    assert_eq!(
        ipc.call("request_method_change", args).unwrap_err()["code"],
        "conflict"
    );
    assert_eq!(state.app.db().pending_attention("video").unwrap().len(), 1);
    let methods = ipc.call("list_unified_methods", json!({})).unwrap();
    let method = methods
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == VIDEO)
        .unwrap();
    assert_eq!(
        method["pending_change"],
        json!({"action":"canary","version":2})
    );
    assert_eq!(method["active_version"], 1);
}

#[test]
fn ipc_qa_workspace_artifact_is_provisional_and_partial_probe_preserves_missing_evidence() {
    let state = AppState::in_memory().unwrap();
    studio_thread(&state, "video");
    state.app.db().with_conn(|conn| Ok(conn.execute("INSERT INTO telemetry_media_jobs
        (job_id,workspace_id,studio_id,deliverable_id,pack,operation,pool_id,endpoint_id,driver_id,status,output_rel_path,created_at_ms)
        VALUES ('j','video','video','cut','render','export','p','e','d','completed','exports/cut.mp4',1),
               ('audio','video','video','cut','sound','export','p','e','d','completed','audio/voice.wav',2)", [])?)).unwrap();
    let ipc = Ipc::new(state.clone());
    let ids = json!({"projectId":"cut","methodId":VIDEO,"version":1});
    let provisional = ipc.call("evaluate_qa_gate", ids.clone()).unwrap();
    assert_eq!(
        provisional["artifact"],
        json!({"workspace_id":"video","relative_path":"exports/cut.mp4"})
    );
    assert_eq!(provisional["score"], 0);
    assert_eq!(provisional["decision"], "needs_review");
    assert!(state.app.db().qa_reports_for_run("cut").unwrap().is_empty());
    let mut submit = ids.clone();
    submit["metrics"] = json!({"deliverable_id":"cut","hook_quality_score":null,"integrated_lufs":-15.0,
        "black_frame_ratio":null,"subtitle_coverage":0.94,"actual_width":1080,"actual_height":1920,
        "probe_resolution_ok":true,"metadata_unchecked":true});
    let report = ipc.call("evaluate_qa_gate", submit).unwrap();
    assert_eq!(report["decision"], "needs_review");
    assert_eq!(report["score"], 45);
    assert_eq!(report["rubric"][1]["passed"], true);
    assert_eq!(report["rubric"][2]["passed"], false);
    assert_eq!(report["rubric"][5]["passed"], false);
    assert_eq!(ipc.call("evaluate_qa_gate", ids).unwrap(), report);
}

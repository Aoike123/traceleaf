use os_db::{Account, ContentCalendarSlot, ScopeRoleBinding};
use os_scheduler::{Department, DeptTicket, TicketStore};
use serde_json::{Value, json};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;

use super::AppState;

const VIDEO: &str = "mcn-short-video-v1";

struct Ipc {
    _app: tauri::App<MockRuntime>,
    window: tauri::WebviewWindow<MockRuntime>,
}

impl Ipc {
    fn new(state: AppState) -> Self {
        let app = mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![
                super::get_bootstrap_state,
                super::list_attention_queue,
                super::resolve_attention_item,
                super::get_telemetry_overview,
                super::list_pool_endpoints,
                super::list_pool_strategies,
                super::set_pool_strategy,
                super::list_cli_driver_presets,
                super::upsert_pool_endpoint,
                super::toggle_pool_endpoint,
                super::list_role_routes,
                super::set_role_route,
                super::create_thread,
                super::fork_thread,
                super::send_turn,
                super::steer_turn,
                super::cancel_turn,
                super::list_thread_nodes,
                super::switch_branch,
                super::register_workspace,
                super::studio_call_tool,
                super::cancel_queued_render,
                super::list_role_profiles,
                super::list_unified_methods,
                super::resolve_role_binding,
                super::request_method_change,
                super::launch_playbook_run,
                super::set_run_tier,
                super::set_account_circuit_breaker,
                super::list_accounts,
                super::list_dept_tickets,
                super::evaluate_qa_gate,
                super::list_ceo_digest,
                super::list_global_assets,
                super::upsert_global_asset,
                super::trash_global_asset,
                super::restore_global_asset,
                super::apply_asset_to_project,
                super::upsert_unified_method,
                super::delete_unified_method,
                super::get_project_method_binding,
                super::bind_project_method,
                super::get_execution_guardrails,
                super::update_execution_guardrails,
                super::get_browser_session,
                super::browser_navigate,
                super::browser_takeover,
                super::browser_resume,
                super::browser_capture_to_thread,
                super::resolve_browser_approval,
                super::list_cleanup_candidates,
                super::execute_session_cleanup,
                super::get_quota_cycle_drill,
                super::switch_track,
                super::probe_pool_endpoint,
                super::delete_pool_endpoint,
                super::list_recent_media_jobs,
                super::list_departments,
                super::upsert_department,
                super::delete_department,
                super::list_employees,
                super::upsert_employee,
                super::delete_employee,
                super::set_employee_method_hub,
                super::list_combo_hubs,
                super::upsert_combo_hub,
                super::delete_combo_hub,
                super::link_method_combo_hub,
                super::switch_thread_combo_hub,
            ])
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { _app: app, window }
    }

    fn call(&self, name: &str, body: Value) -> Result<Value, Value> {
        let url = if cfg!(any(windows, target_os = "android")) {
            "http://tauri.localhost"
        } else {
            "tauri://localhost"
        };
        get_ipc_response(
            &self.window,
            InvokeRequest {
                cmd: name.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: url.parse().unwrap(),
                body: InvokeBody::Json(body),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            },
        )
        .map(|response| response.deserialize().unwrap())
    }
}

fn account(state: &AppState) {
    state
        .app
        .db()
        .insert_account(&Account {
            account_id: "channel".into(),
            name: "News".into(),
            platform: "video".into(),
            workspace_id: None,
            profile_tier: Some("Budget".into()),
            daily_budget_usd: 1.0,
            monthly_budget_usd: 20.0,
            spent_today_usd: 0.25,
            spent_month_usd: 2.5,
            circuit_broken: false,
            circuit_reason: None,
            status: "active".into(),
            created_at: 1,
            updated_at: os_core::time::now_ms(),
        })
        .unwrap();
}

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
fn ipc_lists_real_accounts_tickets_and_zero_token_department_totals() {
    let state = AppState::in_memory().unwrap();
    let ipc = Ipc::new(state.clone());
    for name in ["list_accounts", "list_dept_tickets", "list_ceo_digest"] {
        assert_eq!(ipc.call(name, json!({})).unwrap(), json!([]));
    }
    account(&state);
    os_governance::record_account_spend(state.app.db(), "channel", 1.0).unwrap_err();
    state
        .app
        .db()
        .save_content_slot(&ContentCalendarSlot {
            slot_id: "project".into(),
            account_id: "channel".into(),
            method_id: Some(VIDEO.into()),
            title: "Tomorrow".into(),
            scheduled_for: 1,
            status: "planned".into(),
            thread_id: None,
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
    let mut ticket = DeptTicket::new(
        "review",
        Department::Video,
        Department::Qa,
        "channel",
        "Check sound",
        i64::MAX,
        1,
    );
    ticket.block("missing track", 3).unwrap();
    state.app.scheduler().tickets().insert(ticket).unwrap();
    let accounts = ipc.call("list_accounts", json!({})).unwrap();
    assert_eq!(accounts[0]["daily_spend_usd"], 1.25);
    assert_eq!(accounts[0]["frozen"], true);
    assert_eq!(accounts[0]["tier_id"], "budget");
    assert_eq!(accounts[0]["calendar"][0]["project_id"], "project");
    let tickets = ipc.call("list_dept_tickets", json!({})).unwrap();
    assert_eq!(tickets[0]["from_dept"], "video");
    assert_eq!(tickets[0]["state"], "blocked");
    let digest = ipc.call("list_ceo_digest", json!({})).unwrap();
    let qa = digest
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["department"] == "qa")
        .unwrap();
    assert_eq!(qa["blocked"], 1);
    assert_eq!(qa["output_tokens"], 0);
    assert_eq!(qa["reasoning_tokens"], 0);
    assert_eq!(qa["attention_items"][0]["source_id"], "review");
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

fn studio_thread(state: &AppState, studio: &str) {
    state.app.db().with_conn(|conn| {
        conn.execute("INSERT INTO workspaces (id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
            VALUES (?1,?1,'/workspace','Workspace',1,1)", [studio])?;
        conn.execute("INSERT INTO threads (id,workspace_id,studio_id,role_id,title,track_json,status,created_at_ms,updated_at_ms)
            VALUES (?1,?2,?2,'director','Approval','{}','ready',1,1)", os_db::rusqlite::params![format!("{studio}-thread"), studio])?;
        Ok(())
    }).unwrap();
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
fn ipc_manual_account_freeze_survives_rollover_and_respects_caps_on_release() {
    let state = AppState::in_memory().unwrap();
    account(&state);
    let ipc = Ipc::new(state.clone());
    let freeze = |on| {
        ipc.call(
            "set_account_circuit_breaker",
            json!({"accountId":"channel", "frozen":on}),
        )
    };
    let view = freeze(true).unwrap();
    assert_eq!(view["id"], "channel");
    assert_eq!(view["frozen"], true);
    assert_eq!(view["calendar"], json!([]));
    state
        .app
        .db()
        .with_conn(|conn| {
            Ok(conn.execute(
                "UPDATE accounts SET updated_at=1 WHERE account_id='channel'",
                [],
            )?)
        })
        .unwrap();
    assert!(os_governance::record_account_spend(state.app.db(), "channel", 0.5).is_err());
    let view = ipc.call("list_accounts", json!({})).unwrap();
    assert_eq!(view[0]["daily_spend_usd"], 0.5);
    assert_eq!(view[0]["monthly_spend_usd"], 0.5);
    assert!(
        view[0]["circuit_reason"]
            .as_str()
            .unwrap()
            .starts_with("manual:")
    );
    assert_eq!(freeze(false).unwrap()["frozen"], false);
    os_governance::record_account_spend(state.app.db(), "channel", 0.5).unwrap_err();
    assert_eq!(freeze(false).unwrap_err()["code"], "conflict");
}

#[test]
fn ipc_launch_pins_worktree_runs_and_set_tier_is_durable_and_run_local() {
    const CODE: &str = "code-crud-feature-v1";
    let state = AppState::in_memory().unwrap();
    studio_thread(&state, "code");
    let ipc = Ipc::new(state.clone());
    let args = json!({"request":{"workspace_id":"code","worktree_id":"wt-1","method_id":CODE,
        "version":1,"instruction":"Implement pagination","scope":{"kind":"workspace","id":"code","tier_id":"balanced"}}});
    let first = ipc.call("launch_playbook_run", args.clone()).unwrap();
    let second = ipc.call("launch_playbook_run", args.clone()).unwrap();
    assert_ne!(first["id"], second["id"]);
    for (key, value) in args["request"].as_object().unwrap() {
        assert_eq!(&first[key], value);
    }
    assert_eq!(first["step_id"], "design");
    let mut stale = args;
    stale["request"]["version"] = json!(9);
    assert_eq!(
        ipc.call("launch_playbook_run", stale).unwrap_err()["code"],
        "conflict"
    );
    let tier =
        |run: &Value, tier: Value| json!({"runId":run["id"],"roleId":"director","tier":tier});
    let updated = ipc
        .call("set_run_tier", tier(&first, json!("budget")))
        .unwrap();
    assert_eq!(
        updated["run_override"],
        json!({"role_id":"director","tier_id":"budget"})
    );
    let path = std::env::temp_dir().join(format!("meridian-run-{}.db", uuid::Uuid::new_v4()));
    state
        .app
        .db()
        .with_conn(|conn| Ok(conn.execute("VACUUM INTO ?1", [path.to_str().unwrap()])?))
        .unwrap();
    let reopened = os_db::OsDb::open(&os_db::DbConfig::file(&path)).unwrap();
    reopened
        .with_conn(|conn| {
            let stored: String = conn.query_row(
                "SELECT run_override_json FROM playbook_runs WHERE id=?1",
                [first["id"].as_str().unwrap()],
                |r| r.get(0),
            )?;
            assert_eq!(
                serde_json::from_str::<Value>(&stored).unwrap(),
                updated["run_override"]
            );
            let other: Option<String> = conn.query_row(
                "SELECT run_override_json FROM playbook_runs WHERE id=?1",
                [second["id"].as_str().unwrap()],
                |r| r.get(0),
            )?;
            assert!(other.is_none());
            Ok(())
        })
        .unwrap();
    drop(reopened);
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        ipc.call("set_run_tier", tier(&second, Value::Null))
            .unwrap(),
        second
    );
    assert_eq!(
        ipc.call("set_run_tier", tier(&first, Value::Null)).unwrap(),
        first
    );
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

#[test]
fn ipc_set_run_tier_updates_an_existing_calendar_run_and_its_account_view() {
    let state = AppState::in_memory().unwrap();
    studio_thread(&state, "video");
    account(&state);
    state
        .app
        .db()
        .save_workflow(&os_db::Workflow {
            workspace_id: "video".into(),
            studio_id: "video".into(),
            method_id: Some(VIDEO.into()),
            method_version: Some(1),
            active_phase: Some("script".into()),
            high_water_phase: Some("script".into()),
            state_json: r#"{"version":1}"#.into(),
            updated_at_ms: 1,
        })
        .unwrap();
    state
        .app
        .db()
        .save_content_slot(&ContentCalendarSlot {
            slot_id: "episode".into(),
            account_id: "channel".into(),
            method_id: Some(VIDEO.into()),
            title: "One".into(),
            scheduled_for: 1,
            status: "in_progress".into(),
            thread_id: Some("video-thread".into()),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
    let ipc = Ipc::new(state);
    let view = ipc
        .call(
            "set_run_tier",
            json!({"runId":"video-thread","roleId":"writer","tier":"flagship"}),
        )
        .unwrap();
    assert_eq!(view["step_id"], "script");
    assert_eq!(
        view["run_override"],
        json!({"role_id":"writer","tier_id":"flagship"})
    );
    assert_eq!(
        ipc.call("list_accounts", json!({})).unwrap()[0]["calendar"][0]["run"],
        view
    );
}

#[test]
fn ipc_cli_driver_presets_upsert_toggle_and_role_route_round_trip() {
    let state = AppState::in_memory().unwrap();
    let ipc = Ipc::new(state.clone());

    let presets = ipc.call("list_cli_driver_presets", json!({})).unwrap();
    let preset_arr = presets.as_array().unwrap();
    let agy_preset = preset_arr
        .iter()
        .find(|p| p["driver_id"] == "agy")
        .expect("agy preset must be registered");
    assert_eq!(agy_preset["auth_mode"], "isolated_home");
    assert!(preset_arr.iter().any(|p| p["driver_id"] == "codex"));
    assert!(preset_arr.iter().any(|p| p["driver_id"] == "gemini"));
    assert!(preset_arr.iter().any(|p| p["driver_id"] == "dsh"));

    // Built-in `agy` preset must reject `host_auth` at upsert time.
    let host_auth_rejected = ipc.call(
        "upsert_pool_endpoint",
        json!({
            "request": {
                "id": "cli:agy-host-rejected",
                "pool_id": "pool_cli_agy",
                "endpoint_kind": {
                    "kind": "cli_driver",
                    "driver_id": "agy",
                    "protocol": "acp",
                    "command": "agy",
                    "args": ["acp", "--stdio"],
                    "auth_mode": "host_auth",
                    "sandbox_args": ["--sandbox"]
                },
                "credential_ref": "",
                "models": ["gemini-4-neon-high"],
                "weight": 100,
                "max_concurrency": 2,
                "enabled": true
            }
        }),
    );
    assert!(
        host_auth_rejected.is_err(),
        "agy with host_auth must be rejected"
    );

    let created = ipc
        .call(
            "upsert_pool_endpoint",
            json!({
                "request": {
                    "id": "cli:agy-isolated",
                    "pool_id": "pool_cli_agy",
                    "endpoint_kind": {
                        "kind": "cli_driver",
                        "driver_id": "agy",
                        "protocol": "acp",
                        "command": "agy",
                        "args": ["acp", "--stdio"],
                        "auth_mode": "isolated_home",
                        "sandbox_args": ["--sandbox"]
                    },
                    "credential_ref": "",
                    "models": ["gemini-4-neon-high"],
                    "weight": 100,
                    "max_concurrency": 2,
                    "enabled": true
                }
            }),
        )
        .unwrap();
    assert_eq!(created["id"], "cli:agy-isolated");
    assert_eq!(created["endpoint_kind"]["kind"], "cli_driver");
    assert_eq!(created["endpoint_kind"]["driver_id"], "agy");
    assert_eq!(created["endpoint_kind"]["auth_mode"], "isolated_home");

    let endpoints = ipc.call("list_pool_endpoints", json!({})).unwrap();
    assert!(
        endpoints
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == "cli:agy-isolated" && e["pool_id"] == "pool_cli_agy")
    );

    let track = json!({
        "track": "external_cli", "backend": "agy", "pool_id": "pool_cli_agy",
        "model": "gemini-4-neon-high", "reasoning_effort": "high",
    });
    let route = ipc
        .call(
            "set_role_route",
            json!({
                "route": {
                    "role_id": "orchestrator",
                    "studio_id": "code",
                    "primary_pool_id": "pool_cli_agy",
                    "primary_track": track,
                    "fallback_pool_ids": []
                }
            }),
        )
        .unwrap();
    assert_eq!(route["role_id"], "orchestrator");
    assert_eq!(route["primary_pool_id"], "pool_cli_agy");
    assert_eq!(route["primary_track"], track);
    let update_pool = |pool_id| {
        ipc.call(
            "set_role_route",
            json!({"route": {
                "role_id": "orchestrator", "studio_id": "code", "primary_pool_id": pool_id,
                "fallback_pool_ids": ["backup"], "primary_track": null,
            }}),
        )
        .unwrap()
    };
    let updated = update_pool("pool_cli_agy");
    assert_eq!(updated["primary_track"], track);
    assert_eq!(updated["fallback_pool_ids"], json!(["backup"]));
    assert!(
        ipc.call("list_role_routes", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .contains(&updated)
    );
    assert!(update_pool("different")["primary_track"].is_null());

    let disabled = ipc
        .call(
            "toggle_pool_endpoint",
            json!({ "id": "cli:agy-isolated", "enabled": false }),
        )
        .unwrap();
    assert_eq!(disabled["enabled"], false);

    let reenabled = ipc
        .call(
            "toggle_pool_endpoint",
            json!({ "id": "cli:agy-isolated", "enabled": true }),
        )
        .unwrap();
    assert_eq!(reenabled["enabled"], true);
}

#[test]
fn ipc_pool_strategies_round_trip_and_survive_reopen() {
    let state = AppState::in_memory().unwrap();
    let ipc = Ipc::new(state.clone());
    let initial = ipc.call("list_pool_strategies", json!({})).unwrap();
    assert!(initial.get("api").is_none());
    let set = |pool, strategy| {
        ipc.call(
            "set_pool_strategy",
            json!({"poolId": pool, "strategy": strategy}),
        )
        .unwrap()
    };
    assert_eq!(set("api", "most_remaining")["api"], "most_remaining");
    set("cli", "lowest_latency");
    let updated = set("api", "weighted_round_robin");
    assert_eq!(updated["cli"], "lowest_latency");
    assert_eq!(updated["api"], "weighted_round_robin");
    assert_eq!(
        ipc.call("list_pool_strategies", json!({})).unwrap(),
        updated
    );
    let dir =
        std::env::temp_dir().join(format!("meridian-ipc-strategies-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("meridian.db");
    state
        .app
        .db()
        .with_conn(|conn| Ok(conn.execute("VACUUM INTO ?1", [path.to_str().unwrap()])?))
        .unwrap();
    let reopened = AppState::open_at(path, dir.clone()).unwrap();
    assert_eq!(json!(reopened.app.list_pool_strategies().unwrap()), updated);
    drop(reopened);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ipc_register_workspace_list_thread_nodes_switch_branch_and_turn_control() {
    let ws_root =
        std::env::temp_dir().join(format!("meridian-ipc-b1-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws_root).unwrap();

    let state = AppState::in_memory().unwrap();
    let ipc = Ipc::new(state.clone());

    let ws = ipc
        .call(
            "register_workspace",
            json!({
                "studioId": "code",
                "rootPath": ws_root.to_str().unwrap(),
                "displayName": "IPC Repo"
            }),
        )
        .unwrap();
    assert_eq!(ws["studio_id"], "code");
    assert_eq!(ws["display_name"], "IPC Repo");
    let ws_id = ws["id"].as_str().unwrap().to_owned();

    // Re-registering the same root under the same studio reuses the existing workspace ID.
    let ws_again = ipc
        .call(
            "register_workspace",
            json!({
                "studioId": "code",
                "rootPath": ws_root.to_str().unwrap()
            }),
        )
        .unwrap();
    assert_eq!(ws_again["id"], ws_id);

    let thr = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "code",
                    "role_id": "rust_architect",
                    "title": "IPC Tree",
                    "track": {
                        "track": "native",
                        "pool_id": "pool_api_sticky",
                        "model": "gpt-5.4",
                        "reasoning_effort": null
                    },
                    "parent_thread_id": null
                }
            }),
        )
        .unwrap();
    let tid = thr["thread_id"].as_str().unwrap().to_owned();

    state
        .app
        .db()
        .insert_thread_node(&os_db::ThreadNode {
            id: "n1".into(),
            thread_id: tid.clone(),
            parent_node_id: None,
            turn_seq: 1,
            kind: "message".into(),
            payload_json: json!({"role":"user","text":"root"}).to_string(),
            created_at_ms: 10,
        })
        .unwrap();
    state
        .app
        .db()
        .insert_thread_node(&os_db::ThreadNode {
            id: "n2".into(),
            thread_id: tid.clone(),
            parent_node_id: Some("n1".into()),
            turn_seq: 1,
            kind: "message".into(),
            payload_json: json!({"role":"assistant","text":"branch-2"}).to_string(),
            created_at_ms: 20,
        })
        .unwrap();

    let history = ipc
        .call("list_thread_nodes", json!({ "threadId": tid }))
        .unwrap();
    assert_eq!(history["thread"]["active_leaf_id"], "n2");
    assert_eq!(history["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(history["branch_leaves"], json!(["n2"]));

    let switched = ipc
        .call(
            "switch_branch",
            json!({ "threadId": tid, "leafNodeId": "n1" }),
        )
        .unwrap();
    assert_eq!(switched["active_leaf_id"], "n1");

    // Idle thread steer fails cleanly, cancel succeeds as a safe no-op.
    assert_eq!(
        ipc.call(
            "steer_turn",
            json!({ "threadId": tid, "message": { "source": "ui", "text": "ping" } })
        )
        .unwrap_err()["code"],
        "runtime"
    );
    ipc.call("cancel_turn", json!({ "threadId": tid })).unwrap();

    let _ = std::fs::remove_dir_all(&ws_root);
}

struct IpcMockBrowserDriver;

#[async_trait::async_trait]
impl os_app::BrowserDriver for IpcMockBrowserDriver {
    async fn navigate(
        &self,
        _thread_id: &str,
        url: &str,
    ) -> Result<os_app::BrowserNavigationOutput, os_app::error::AppError> {
        const PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGMwdgkFAAF6AM0Ec3WuAAAAAElFTkSuQmCC";
        Ok(os_app::BrowserNavigationOutput {
            final_url: url.to_owned(),
            title: format!("IPC {url}"),
            frame_data_url: Some(format!("data:image/png;base64,{PIXEL_PNG}")),
            frame_width: 1,
            frame_height: 1,
        })
    }
}

#[test]
fn remaining_ipc_commands_cover_bootstrap_attention_assets_methods_guardrails_browser_cleanup_and_drill()
 {
    let root = std::env::temp_dir().join(format!("meridian-ipc-full-{}", uuid::Uuid::new_v4()));
    let ws_root = root.join("workspace");
    let data_dir = root.join("data");
    let worktree_root = root.join("worktrees");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&worktree_root).unwrap();

    let state = AppState::in_memory_with_options(
        studio_video_bridge::VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        os_app::AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(worktree_root),
            browser_driver: Some(std::sync::Arc::new(IpcMockBrowserDriver)),
            ..Default::default()
        },
    )
    .unwrap();
    let ipc = Ipc::new(state.clone());

    // Register workspace + thread + bootstrap + telemetry.
    let ws = ipc
        .call(
            "register_workspace",
            json!({
                "studioId": "video",
                "rootPath": ws_root.to_str().unwrap(),
                "displayName": "Full IPC WS"
            }),
        )
        .unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let thr = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "video",
                    "role_id": "director",
                    "title": "IPC Browser Thread",
                    "track": {
                        "track": "native",
                        "pool_id": "pool_api",
                        "model": "gpt-5.4",
                        "reasoning_effort": null
                    },
                    "parent_thread_id": null
                }
            }),
        )
        .unwrap();
    let tid = thr["thread_id"].as_str().unwrap().to_owned();

    let boot = ipc.call("get_bootstrap_state", json!({})).unwrap();
    assert!(boot["workspaces"].as_array().unwrap().len() == 1);
    let telemetry = ipc
        .call("get_telemetry_overview", json!({ "threadId": null }))
        .unwrap();
    assert!(telemetry["total_cost_usd"].is_number());

    // Attention queue list + resolve.
    state
        .app
        .db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO telemetry_media_jobs
                 (job_id, workspace_id, studio_id, thread_id, pack, operation, pool_id, endpoint_id, driver_id, status, created_at_ms)
                 VALUES ('job_ipc_1', ?1, 'video', ?2, 'render', 'export', 'media', 'ep', 'renderer', 'ambiguous', 100)",
                [&ws_id, &tid],
            )?;
            conn.execute(
                "INSERT INTO attention_queue
                 (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                 VALUES ('att_ipc_1', 'video', ?1, ?2, 'ambiguous_alert', 1, 'Check', '{\"job_id\":\"job_ipc_1\"}', 'pending', 100)",
                [&ws_id, &tid],
            )?;
            Ok(())
        })
        .unwrap();
    let queue = ipc
        .call("list_attention_queue", json!({ "includeResolved": false }))
        .unwrap();
    assert_eq!(queue.as_array().unwrap().len(), 1);
    let att_id = queue[0]["id"].as_str().unwrap().to_owned();
    let resolved = ipc
        .call(
            "resolve_attention_item",
            json!({ "id": att_id, "resolution": { "approved": true, "verified": true } }),
        )
        .unwrap();
    assert_eq!(resolved["status"], "resolved");

    // Global assets CRUD + trash + restore + apply to project.
    let asset = ipc
        .call(
            "upsert_global_asset",
            json!({
                "request": {
                    "id": null,
                    "category": "voice",
                    "pack": "voice",
                    "title": "IPC Voice",
                    "summary": "Asset summary",
                    "source_rel_path": null,
                    "preview_url": null,
                    "tags": ["calm"],
                    "duration_sec": 3.5,
                    "metadata_json": null
                }
            }),
        )
        .unwrap();
    let asset_id = asset["id"].as_str().unwrap().to_owned();
    let assets = ipc
        .call("list_global_assets", json!({ "query": null }))
        .unwrap();
    assert!(
        assets
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == asset_id)
    );
    ipc.call(
        "trash_global_asset",
        json!({ "assetId": asset_id, "permanent": false }),
    )
    .unwrap();
    let restored = ipc
        .call("restore_global_asset", json!({ "assetId": asset_id }))
        .unwrap();
    assert_eq!(restored["trashed"], false);
    let applied = ipc
        .call(
            "apply_asset_to_project",
            json!({ "assetId": asset_id, "workspaceId": ws_id }),
        )
        .unwrap();
    assert_eq!(applied["workspace_id"], ws_id);

    // Unified methods CRUD + project binding + guardrails.
    let method = ipc
        .call(
            "upsert_unified_method",
            json!({
                "request": {
                    "id": "ipc-method",
                    "scope": "general",
                    "title": "IPC Method",
                    "summary": "s",
                    "steps_json": [{ "step_id": "s1", "title": "Plan", "owner_role": "director" }],
                    "gates_json": null
                }
            }),
        )
        .unwrap();
    assert_eq!(method["id"], "ipc-method");
    let bound = ipc
        .call(
            "bind_project_method",
            json!({ "workspaceId": ws_id, "methodId": "ipc-method" }),
        )
        .unwrap();
    assert_eq!(bound["method_id"], "ipc-method");
    let fetched_binding = ipc
        .call(
            "get_project_method_binding",
            json!({ "workspaceId": ws_id }),
        )
        .unwrap();
    assert_eq!(fetched_binding["method_id"], "ipc-method");
    ipc.call(
        "bind_project_method",
        json!({ "workspaceId": ws_id, "methodId": null }),
    )
    .unwrap();
    ipc.call("delete_unified_method", json!({ "methodId": "ipc-method" }))
        .unwrap();

    let mut guardrails = ipc.call("get_execution_guardrails", json!({})).unwrap();
    guardrails["timeout_seconds"] = json!(180);
    let updated_guardrails = ipc
        .call(
            "update_execution_guardrails",
            json!({ "guardrails": guardrails }),
        )
        .unwrap();
    assert_eq!(updated_guardrails["timeout_seconds"], 180);

    // Browser session + navigation + takeover + resume + capture + approval.
    assert!(
        ipc.call("get_browser_session", json!({ "threadId": tid }))
            .unwrap()
            .is_null()
    );
    let nav = ipc
        .call(
            "browser_navigate",
            json!({ "threadId": tid, "url": "https://example.org/ipc" }),
        )
        .unwrap();
    assert_eq!(nav["url"], "https://example.org/ipc");
    let took = ipc
        .call(
            "browser_takeover",
            json!({ "threadId": tid, "reason": "review" }),
        )
        .unwrap();
    assert_eq!(took["interactive"], true);
    let cap = ipc
        .call("browser_capture_to_thread", json!({ "threadId": tid }))
        .unwrap();
    assert_eq!(cap["width"], 1);
    state
        .app
        .db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE browser_sessions SET pending_approval_json = ?1 WHERE thread_id = ?2",
                [
                    &json!({"approval_id":"apr_ipc","reason":"ok","target_url":"https://example.org/ipc","waited_ms":0,"created_at_ms":1}).to_string(),
                    &tid,
                ],
            )?;
            Ok(())
        })
        .unwrap();
    let approved = ipc
        .call(
            "resolve_browser_approval",
            json!({ "threadId": tid, "approvalId": "apr_ipc", "allow": true }),
        )
        .unwrap();
    assert!(approved["pending_approval"].is_null());
    let resumed = ipc
        .call("browser_resume", json!({ "threadId": tid }))
        .unwrap();
    assert_eq!(resumed["mode"], "agent");

    // Cleanup + quota cycle drill.
    let candidates = ipc.call("list_cleanup_candidates", json!({})).unwrap();
    assert_eq!(candidates.as_array().unwrap().len(), 1);
    let cleanup = ipc
        .call(
            "execute_session_cleanup",
            json!({ "request": { "thread_ids": [tid], "preserve_ledger": false } }),
        )
        .unwrap();
    assert_eq!(cleanup["deleted_threads"], 1);
    assert_eq!(cleanup["failed_cleanup_thread_ids"], json!([]));
    assert_eq!(cleanup["cleanup_errors"], json!([]));

    state
        .app
        .db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO quota_cycles (id, pool_id, endpoint_id, window_kind, cycle_start_ms, resets_at_ms, peak_used_fraction, external_used_fraction, implied_value_usd, frozen)
                 VALUES ('cyc_ipc', 'codex', 'ep_1', 'weekly', 1000, 9000, 0.5, 0.0, 20.0, 0)",
                [],
            )?;
            conn.execute(
                "INSERT INTO quota_observations (cycle_id, observed_at_ms, used_fraction, is_saturated)
                 VALUES ('cyc_ipc', 2000, 0.1, 0), ('cyc_ipc', 4000, 0.5, 0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let drill = ipc
        .call("get_quota_cycle_drill", json!({ "cycleId": "cyc_ipc" }))
        .unwrap();
    assert_eq!(drill["cycle_id"], "cyc_ipc");

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn ipc_54_through_69_org_combo_hub_track_and_media_jobs_roundtrip() {
    let state = AppState::in_memory().unwrap();
    let ipc = Ipc::new(state.clone());

    let boot = ipc.call("get_bootstrap_state", json!({})).unwrap();
    assert!(!boot["departments"].as_array().unwrap().is_empty());
    assert!(!boot["employees"].as_array().unwrap().is_empty());
    assert!(!boot["combo_hubs"].as_array().unwrap().is_empty());

    let dept = ipc
        .call(
            "upsert_department",
            json!({ "request": { "name": "IPC Dept", "description": "test" } }),
        )
        .unwrap();
    let dept_id = dept["id"].as_str().unwrap().to_string();

    let hub = ipc
        .call(
            "upsert_combo_hub",
            json!({
                "request": {
                    "name": "IPC Custom Hub",
                    "description": "adaptive hub",
                    "primary_track": {
                        "track": "adaptive",
                        "pool_chain": ["api"],
                        "model": "gpt-5.4"
                    },
                    "param_priority": "role"
                }
            }),
        )
        .unwrap();
    let hub_id = hub["id"].as_str().unwrap().to_string();

    let emp = ipc
        .call(
            "upsert_employee",
            json!({
                "request": {
                    "department_id": dept_id,
                    "name": "IPC Bot",
                    "role_id": "ipc_custom_role",
                    "combo_hub_id": hub_id,
                    "view_kind": "code"
                }
            }),
        )
        .unwrap();
    let emp_id = emp["id"].as_str().unwrap().to_string();

    let linked = ipc
        .call(
            "link_method_combo_hub",
            json!({
                "methodId": VIDEO,
                "comboHubId": hub_id,
                "isRecommended": true,
                "sortOrder": 1
            }),
        )
        .unwrap();
    assert!(
        linked
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["method_id"] == VIDEO && b["combo_hub_id"] == hub_id)
    );

    let updated_emp = ipc
        .call(
            "set_employee_method_hub",
            json!({
                "employeeId": emp_id,
                "methodId": VIDEO,
                "comboHubId": hub_id
            }),
        )
        .unwrap();
    assert_eq!(updated_emp["method_id"], VIDEO);

    let root = std::env::temp_dir().join(format!("meridian-ipc-54-69-{}", uuid::Uuid::new_v4()));
    let ws_root = root.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let ws_id = ipc
        .call(
            "register_workspace",
            json!({ "studioId": "code", "rootPath": ws_root.to_str().unwrap() }),
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let tid = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "code",
                    "role_id": "ipc_custom_role",
                    "title": "Hot switch",
                    "track": {
                        "track": "native",
                        "pool_id": "api",
                        "model": "gpt-5.4"
                    }
                }
            }),
        )
        .unwrap()["thread_id"]
        .as_str()
        .unwrap()
        .to_string();

    let switched = ipc
        .call(
            "switch_thread_combo_hub",
            json!({
                "threadId": tid,
                "comboHubId": hub_id,
                "persistForEmployeeId": emp_id,
                "usagePriority": { "mode": "pinned", "pool_id": "api" },
                "pinnedPoolId": "api"
            }),
        )
        .unwrap();
    assert_eq!(switched["combo_hub_id"], hub_id);
    // Pinned("api") strictly dominates hub.primary_track ("adaptive").
    assert_eq!(switched["track"]["track"], "native");
    assert_eq!(switched["track"]["pool_id"], "api");

    // Switching explicitly to Matrix resolves the hub's adaptive primary_track.
    let switched_matrix = ipc
        .call(
            "switch_thread_combo_hub",
            json!({
                "threadId": tid,
                "comboHubId": hub_id,
                "persistForEmployeeId": emp_id,
                "usagePriority": { "mode": "matrix" }
            }),
        )
        .unwrap();
    assert_eq!(switched_matrix["track"]["track"], "adaptive");

    let switched_track = ipc
        .call(
            "switch_track",
            json!({
                "threadId": tid,
                "track": { "track": "native", "pool_id": "api", "model": "gpt-5.4" }
            }),
        )
        .unwrap();
    assert_eq!(switched_track["track"]["track"], "native");

    // Verify CreateThreadSpec override fields and switch_track unpinPool IPC handling.
    let overridden_tid = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "code",
                    "role_id": "ipc_custom_role",
                    "title": "Pinned IPC override",
                    "track": {
                        "track": "native",
                        "pool_id": "api",
                        "model": "gpt-5.4"
                    },
                    "combo_hub_id": hub_id,
                    "usage_priority": { "mode": "pinned", "pool_id": "api" },
                    "usage_priority_explicit": true,
                    "pinned_pool_id": "api"
                }
            }),
        )
        .unwrap()["thread_id"]
        .as_str()
        .unwrap()
        .to_string();

    let conflict_err = ipc
        .call(
            "switch_track",
            json!({
                "threadId": overridden_tid,
                "track": {
                    "track": "adaptive",
                    "pool_chain": ["backup"],
                    "model": "gpt-5.4"
                }
            }),
        )
        .unwrap_err();
    assert_eq!(conflict_err["code"], "conflict");

    let unpinned_track = ipc
        .call(
            "switch_track",
            json!({
                "threadId": overridden_tid,
                "track": {
                    "track": "adaptive",
                    "pool_chain": ["backup"],
                    "model": "gpt-5.4"
                },
                "unpinPool": true
            }),
        )
        .unwrap();
    assert_eq!(unpinned_track["track"]["track"], "adaptive");
    assert!(unpinned_track["pinned_pool_id"].is_null());

    let jobs = ipc
        .call(
            "list_recent_media_jobs",
            json!({ "workspaceId": ws_id, "limit": 10 }),
        )
        .unwrap();
    assert!(jobs.as_array().unwrap().is_empty());

    let builtin_hub_id = boot["combo_hubs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["is_builtin"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        ipc.call("delete_combo_hub", json!({ "id": builtin_hub_id }))
            .unwrap_err()["code"],
        "invalid_argument"
    );

    ipc.call("delete_combo_hub", json!({ "id": hub_id }))
        .unwrap();
    ipc.call("delete_employee", json!({ "id": emp_id }))
        .unwrap();
    ipc.call("delete_department", json!({ "id": dept_id }))
        .unwrap();

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ipc_tests_register_every_tauri_command_from_lib_rs() {
    fn extract_commands(src: &str, prefix: &str) -> std::collections::BTreeSet<String> {
        let mut set = std::collections::BTreeSet::new();
        let mut in_handler = false;
        for line in src.lines() {
            let trimmed = line.trim();
            if trimmed.contains("tauri::generate_handler![") {
                in_handler = true;
                continue;
            }
            if in_handler {
                if trimmed.starts_with(']') {
                    break;
                }
                if let Some(rest) = trimmed.strip_prefix(prefix) {
                    let name = rest.trim_end_matches(',').trim();
                    if !name.is_empty() {
                        set.insert(name.to_owned());
                    }
                }
            }
        }
        set
    }

    let prod = extract_commands(include_str!("../lib.rs"), "commands::");
    let tested = extract_commands(include_str!("ipc_tests.rs"), "super::");
    assert_eq!(prod.len(), 69, "expected 69 production commands in lib.rs");
    assert_eq!(
        tested, prod,
        "ipc_tests.rs must register 69/69 commands from lib.rs"
    );
}

struct IpcMockTransport;

struct IpcOnceBody(Option<Vec<u8>>);

#[async_trait::async_trait]
impl os_runtime::wire::WireBody for IpcOnceBody {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, os_runtime::wire::WireError> {
        Ok(self.0.take())
    }
}

#[async_trait::async_trait]
impl os_runtime::wire::WireTransport for IpcMockTransport {
    async fn send(
        &self,
        _request: os_runtime::wire::WireRequest,
    ) -> Result<Box<dyn os_runtime::wire::WireBody>, os_runtime::wire::WireError> {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ipc ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );
        Ok(Box::new(IpcOnceBody(Some(sse.as_bytes().to_vec()))))
    }
}

struct IpcBlockingRenderRunner;

#[async_trait::async_trait]
impl studio_video_bridge::RenderRunner for IpcBlockingRenderRunner {
    async fn run(
        &self,
        _spec: &studio_video_bridge::RenderJobSpec,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<String, String> {
        cancel.cancelled().await;
        Err("cancelled".into())
    }
}

#[test]
fn ipc_parity_exercises_turn_fork_tool_render_and_secret_wire_contracts() {
    let root = std::env::temp_dir().join(format!(
        "meridian-ipc-parity-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_root = root.join("workspace");
    let data_dir = root.join("data");
    let worktree_root = root.join("worktrees");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&worktree_root).unwrap();

    let state = AppState::in_memory_with_options(
        studio_video_bridge::VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        os_app::AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(worktree_root),
            transport: Some(std::sync::Arc::new(IpcMockTransport)),
            render_runner: Some(std::sync::Arc::new(IpcBlockingRenderRunner)),
            ..Default::default()
        },
    )
    .unwrap();
    let ipc = Ipc::new(state.clone());

    // Error wire shape check (`{"code": "invalid_argument", "message": ...}`).
    let bad_ep = ipc
        .call(
            "upsert_pool_endpoint",
            json!({
                "request": {
                    "id": "",
                    "pool_id": "api",
                    "endpoint_kind": {
                        "kind": "llm_api",
                        "protocol": "openai_completions",
                        "base_url": "https://api.example.invalid/v1"
                    },
                    "credential_ref": "cred_bad",
                    "models": ["gpt-5"],
                    "secret": null
                }
            }),
        )
        .unwrap_err();
    assert_eq!(bad_ep["code"], "invalid_argument");

    // `UpsertPoolEndpointRequest.secret` accepted over IPC and never echoed back.
    let ep = ipc
        .call(
            "upsert_pool_endpoint",
            json!({
                "request": {
                    "id": "ep_secret_ipc",
                    "pool_id": "api",
                    "endpoint_kind": {
                        "kind": "llm_api",
                        "protocol": "openai_completions",
                        "base_url": "https://api.example.invalid/v1"
                    },
                    "credential_ref": "cred_ipc_secret",
                    "models": ["gpt-5"],
                    "weight": 100,
                    "max_concurrency": 1,
                    "enabled": true,
                    "secret": "sk-ipc-secret-42"
                }
            }),
        )
        .unwrap();
    assert_eq!(ep["id"], "ep_secret_ipc");
    assert!(ep.get("secret").is_none());

    let ws = ipc
        .call(
            "register_workspace",
            json!({
                "studioId": "video",
                "rootPath": ws_root.to_str().unwrap(),
                "displayName": "Parity WS"
            }),
        )
        .unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();

    let thr = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "video",
                    "role_id": "director",
                    "title": "Parity Thread",
                    "track": {
                        "track": "native",
                        "pool_id": "api",
                        "model": "gpt-5",
                        "reasoning_effort": null
                    },
                    "parent_thread_id": null
                }
            }),
        )
        .unwrap();
    let tid = thr["thread_id"].as_str().unwrap().to_owned();

    let turn = ipc
        .call(
            "send_turn",
            json!({
                "threadId": tid,
                "input": { "text": "hello ipc", "image_paths": [], "focus_json": null }
            }),
        )
        .unwrap();
    let user_node_id = turn["user_node_id"].as_str().unwrap().to_owned();
    assert_eq!(turn["turn_seq"], 1);

    let forked = ipc
        .call(
            "fork_thread",
            json!({
                "threadId": tid,
                "fromNodeId": user_node_id,
                "title": "Forked IPC"
            }),
        )
        .unwrap();
    assert_ne!(forked["thread_id"], tid);

    let tool_res = ipc
        .call(
            "studio_call_tool",
            json!({
                "studioId": "video",
                "ctx": {
                    "studio_id": "video",
                    "workspace_id": ws_id,
                    "root_path": ws_root.to_str().unwrap(),
                    "thread_id": tid,
                    "role_id": "director",
                    "focus_json": null
                },
                "call": {
                    "call_id": "call_ipc_1",
                    "name": "vw_drivers_list",
                    "arguments": {}
                }
            }),
        )
        .unwrap();
    assert_eq!(tool_res["ok"], true);

    // Enqueue a render job via `studio_call_tool` (`vw_export_render`) and cancel it via `cancel_queued_render`.
    let export_res = ipc
        .call(
            "studio_call_tool",
            json!({
                "studioId": "video",
                "ctx": {
                    "studio_id": "video",
                    "workspace_id": ws_id,
                    "root_path": ws_root.to_str().unwrap(),
                    "thread_id": tid,
                    "role_id": "director",
                    "focus_json": null
                },
                "call": {
                    "call_id": "call_ipc_export",
                    "name": "vw_export_render",
                    "arguments": {
                        "job_id": "job_ipc_cancel",
                        "deliverable_id": "deliv_ipc",
                        "output_rel_path": "exports/ipc_cancel.mp4",
                        "wait": false
                    }
                }
            }),
        )
        .unwrap();
    assert_eq!(export_res["ok"], true);
    let remaining = ipc
        .call("cancel_queued_render", json!({ "id": "job_ipc_cancel" }))
        .unwrap();
    assert_eq!(remaining.as_array().unwrap().len(), 1);
    assert_eq!(remaining[0]["id"], "job_ipc_cancel");
    assert_eq!(remaining[0]["state"], "cancelled");
    assert_eq!(
        ipc.call("cancel_queued_render", json!({ "id": "missing-job" }))
            .unwrap_err()["code"],
        "not_found"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ipc_probe_delete_pool_endpoint_and_org_list_commands_complete_69_command_coverage() {
    use std::io::{Read, Write};

    let base =
        std::env::temp_dir().join(format!("meridian-ipc-69-{}", uuid::Uuid::new_v4().simple()));
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let fail_401 = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fail_401_srv = fail_401.clone();
    let stop_srv = stop.clone();
    let server = std::thread::spawn(move || {
        while !stop_srv.load(std::sync::atomic::Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_srv.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let (status, reason, body) = if fail_401_srv.load(std::sync::atomic::Ordering::SeqCst) {
                (
                    401,
                    "Unauthorized",
                    r#"{"error":"bad key sk-ipc-probe-secret-777"}"#.to_string(),
                )
            } else {
                (200, "OK", r#"{"data":[{"id":"gpt-5.4"}]}"#.to_string())
            };
            let resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let state = AppState::open_at_with_options(
        data_dir.join("meridian.db"),
        data_dir.clone(),
        os_app::AppOptions {
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    let ipc = Ipc::new(state.clone());

    ipc.call(
        "upsert_pool_endpoint",
        json!({
            "request": {
                "id": "ep_ipc_probe",
                "pool_id": "pool_ipc_probe",
                "endpoint_kind": {
                    "kind": "llm_api",
                    "protocol": "openai_completions",
                    "base_url": format!("http://127.0.0.1:{port}/v1")
                },
                "credential_ref": "cred_ipc_probe",
                "models": [],
                "weight": 100,
                "max_concurrency": 2,
                "enabled": true,
                "secret": "sk-ipc-probe-secret-777"
            }
        }),
    )
    .unwrap();

    let probe_ok = ipc
        .call(
            "probe_pool_endpoint",
            json!({ "endpointId": "ep_ipc_probe" }),
        )
        .unwrap();
    assert_eq!(probe_ok["ok"], true);
    assert_eq!(probe_ok["status"], "ok");
    assert_eq!(probe_ok["detected_models"], json!(["gpt-5.4"]));

    fail_401.store(true, std::sync::atomic::Ordering::SeqCst);
    let probe_401 = ipc
        .call(
            "probe_pool_endpoint",
            json!({ "endpointId": "ep_ipc_probe" }),
        )
        .unwrap();
    assert_eq!(probe_401["ok"], false);
    assert_eq!(probe_401["status"], "auth_error");
    assert!(
        !probe_401["message"]
            .as_str()
            .unwrap()
            .contains("sk-ipc-probe-secret-777")
    );

    // Seed route, hub, department, and employee referencing `pool_ipc_probe`
    ipc.call(
        "set_role_route",
        json!({
            "route": {
                "role_id": "writer",
                "studio_id": "video",
                "primary_pool_id": "pool_ipc_probe",
                "fallback_pool_ids": []
            }
        }),
    )
    .unwrap();
    let dept = ipc
        .call(
            "upsert_department",
            json!({ "request": { "name": "Probe Dept", "description": "" } }),
        )
        .unwrap();
    let dept_id = dept["id"].as_str().unwrap().to_string();
    let hub = ipc
        .call(
            "upsert_combo_hub",
            json!({
                "request": {
                    "name": "Probe Hub",
                    "description": "",
                    "primary_track": {
                        "track": "native",
                        "pool_id": "pool_ipc_probe",
                        "model": "gpt-5.4"
                    },
                    "step_assignments": [{
                        "role_id": "writer",
                        "label": "Writer",
                        "primary_pool_id": "pool_ipc_probe",
                        "fallback_pool_ids": []
                    }]
                }
            }),
        )
        .unwrap();
    let hub_id = hub["id"].as_str().unwrap().to_string();
    let emp = ipc
        .call(
            "upsert_employee",
            json!({
                "request": {
                    "department_id": dept_id,
                    "name": "Probe Bot",
                    "role_id": "ipc_probe_role",
                    "combo_hub_id": hub_id,
                    "model_hub": {
                        "primary_track": {
                            "track": "native",
                            "pool_id": "pool_ipc_probe",
                            "model": "gpt-5.4"
                        },
                        "step_assignments": [],
                        "param_priority": "role",
                        "usage_priority": { "mode": "pinned", "pool_id": "pool_ipc_probe" }
                    },
                    "view_kind": "video"
                }
            }),
        )
        .unwrap();
    let emp_id = emp["id"].as_str().unwrap().to_string();

    assert!(
        ipc.call("list_departments", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == dept_id)
    );
    assert!(
        ipc.call("list_employees", json!({ "departmentId": dept_id }))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == emp_id)
    );
    assert!(
        ipc.call("list_combo_hubs", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["id"] == hub_id)
    );

    // Delete endpoint and verify orphan cleanup across role_routes, combo_hubs, and employees
    ipc.call("delete_pool_endpoint", json!({ "id": "ep_ipc_probe" }))
        .unwrap();

    assert!(
        !ipc.call("list_role_routes", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["role_id"] == "writer" && r["studio_id"] == "video")
    );
    let cleaned_hub = ipc
        .call("list_combo_hubs", json!({}))
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == hub_id)
        .unwrap()
        .clone();
    assert!(cleaned_hub["primary_track"].is_null());
    assert!(
        cleaned_hub["step_assignments"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let cleaned_emp = ipc
        .call("list_employees", json!({ "departmentId": dept_id }))
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == emp_id)
        .unwrap()
        .clone();
    assert!(cleaned_emp["model_hub"]["primary_track"].is_null());
    assert_eq!(cleaned_emp["model_hub"]["usage_priority"]["mode"], "matrix");

    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = std::net::TcpStream::connect(("127.0.0.1", port));
    let _ = server.join();
    let _ = tauri::async_runtime::block_on(state.app.shutdown());
    let _ = std::fs::remove_dir_all(&base);
}

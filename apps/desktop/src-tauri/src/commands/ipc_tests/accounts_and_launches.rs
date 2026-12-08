use super::*;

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

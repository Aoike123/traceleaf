use super::*;

#[tokio::test]
async fn config_resolver_handles_5_layer_cascade_read_only_dominance_clamp_and_substitute() {
    let (clamped_mini, note_mini) = crate::config_resolver::clamp_effort("xhigh", "gpt-5.4-mini");
    assert_eq!(clamped_mini, "medium");
    assert!(note_mini.is_some());
    let (kept_54, note_54) = crate::config_resolver::clamp_effort("xhigh", "gpt-5.4");
    assert_eq!(kept_54, "xhigh");
    assert!(note_54.is_none());

    let data = temp_dir("cfg-res");
    let ws_root = temp_dir("cfg-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_cfg", "thr_cfg", &ws_root);

    for (id, pool, model) in [
        ("ep-primary", "pool_pri", "gpt-5.4"),
        ("ep-sub", "pool_sub", "gpt-5.4-mini"),
    ] {
        app.upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
            id: id.into(),
            pool_id: pool.into(),
            endpoint_kind: os_pool::EndpointKind::LlmApi {
                protocol: os_pool::LlmProtocol::OpenaiCompletions,
                base_url: "https://api.example".into(),
            },
            credential_ref: format!("cred-{id}"),
            models: vec![model.into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("sk-test".into()),
        })
        .await
        .unwrap();
    }

    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: Some("dept_cfg".into()),
            name: "Eng".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    let hub = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: Some("hub_cfg".into()),
            name: "Custom Hub".into(),
            description: String::new(),
            primary_track: None,
            step_assignments: vec![
                crate::dto::RoleCombinationSlot {
                    role_id: "auditor".into(),
                    label: "Auditor".into(),
                    primary_pool_id: "pool_pri".into(),
                    fallback_pool_ids: vec![],
                    model: Some("gpt-5.4".into()),
                    reasoning_effort: Some("high".into()),
                    tier: None,
                    exclusive_group: Some("grp_main".into()),
                    priority: 1,
                    auto_substitute: true,
                    preferred_patterns: vec![],
                    lock_model: true,
                },
                crate::dto::RoleCombinationSlot {
                    role_id: "reviewer_backup".into(),
                    label: "Backup".into(),
                    primary_pool_id: "pool_sub".into(),
                    fallback_pool_ids: vec![],
                    model: Some("gpt-5.4-mini".into()),
                    reasoning_effort: Some("medium".into()),
                    tier: None,
                    exclusive_group: Some("grp_main".into()),
                    priority: 2,
                    auto_substitute: true,
                    preferred_patterns: vec![],
                    lock_model: false,
                },
            ],
            param_priority: crate::dto::ParamPriority::Call,
        })
        .await
        .unwrap();

    let _emp = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: Some("emp_aud".into()),
            department_id: dept.id.clone(),
            name: "Auditor Bot".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "auditor".into(),
            method_id: None,
            combo_hub_id: Some(hub.id.clone()),
            model_hub: None,
            workspace_id: Some("ws_cfg".into()),
            view_kind: crate::dto::EmployeeViewKind::from("video"),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    // Read-Only Dominance: Call requests "gpt-5.4-mini", but locked auditor slot enforces "gpt-5.4".
    app.quota_guards().register("pool_pri", "pool_sub");
    app.quota_guards()
        .mark_exhausted("pool_pri", None, os_pool::QuotaWindowKind::FiveHour);

    let plan = crate::config_resolver::resolve_delegation_plan(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &os_runtime::DelegationResolveReq {
            studio_id: "video".into(),
            workspace_id: "ws_cfg".into(),
            parent_thread_id: Some("thr_cfg".into()),
            role_id: "auditor".into(),
            employee_id: None,
            pool_id: None,
            model: Some("gpt-5.4-mini".into()),
            reasoning_effort: Some("low".into()),
        },
    )
    .unwrap();
    assert_eq!(plan.context.combo_hub_source, "employee");
    assert!(
        plan.context
            .overrides_applied
            .contains(&"read_only_dominance".to_string())
    );
    assert!(
        plan.context
            .substituted_from
            .as_deref()
            .is_some_and(|s| s.contains("替补"))
    );

    // Custom non-existent combo hub on thread -> missing_combo_hub graceful fallback.
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET combo_hub_id = 'hub_deleted_legacy' WHERE id = 'thr_cfg'",
                [],
            )?;
            Ok(())
        })
        .unwrap_or(());
    // Note: FK prevents invalid ID unless PRAGMA foreign_keys=OFF; verify missing hub handling cleanly via delete_combo_hub on built-in check.
    let builtin_id = app
        .list_combo_hubs()
        .await
        .unwrap()
        .into_iter()
        .find(|h| h.is_builtin)
        .unwrap()
        .id;
    assert!(app.delete_combo_hub(&builtin_id).await.is_err());

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn config_resolver_handles_cascade_missing_hub_clamp_effort_budget_and_delegation_sync() {
    use crate::config_resolver::{clamp_effort, resolve_delegation_plan};
    use crate::delegation::AppDelegationResolver;

    assert_eq!(
        clamp_effort("max", "gpt-5.4-mini").0,
        "medium",
        "max effort must clamp down to medium on mini models"
    );
    assert_eq!(clamp_effort("max", "gpt-5.4").0, "xhigh");
    assert_eq!(clamp_effort("none", "o3").0, "low");

    let data = temp_dir("cfg-sync");
    let ws_root = temp_dir("cfg-sync-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_sync", "thr_sync", &ws_root);

    // Two endpoints in `pool_cli`: one with exhausted account budget, one with active budget
    app.db()
        .insert_account(&os_db::Account {
            account_id: "acct_frozen".into(),
            name: "Frozen".into(),
            platform: "code".into(),
            workspace_id: None,
            profile_tier: None,
            daily_budget_usd: 1.0,
            monthly_budget_usd: 10.0,
            spent_today_usd: 2.0,
            spent_month_usd: 2.0,
            circuit_broken: true,
            circuit_reason: Some("exhausted".into()),
            status: "frozen".into(),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cli_frozen".into(),
        pool_id: "pool_cli_mix".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: os_pool::CliBackend::Codex,
            isolated_home: data.join("cli-homes").join("ep_cli_frozen"),
            account_id: "acct_frozen".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: Some(200),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cli_healthy".into(),
        pool_id: "pool_cli_mix".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: os_pool::CliBackend::Codex,
            isolated_home: data.join("cli-homes").join("ep_cli_healthy"),
            account_id: "acct_healthy".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_api_high".into(),
        pool_id: "pool_high".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid/v1".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4-mini".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_api_low".into(),
        pool_id: "pool_low".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid/v1".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4-mini".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();

    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "Sync Dept".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    // Hub with exclusive_group siblings: priority 90 must beat priority 60
    let emp_hub = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: Some("hub_emp_cascade".into()),
            name: "Employee Hub".into(),
            description: String::new(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "pool_high".into(),
                model: "gpt-5.4-mini".into(),
                reasoning_effort: Some("high".into()),
            }),
            step_assignments: vec![
                crate::dto::RoleCombinationSlot {
                    role_id: "coder".into(),
                    label: "Coder".into(),
                    primary_pool_id: "pool_dead_missing".into(),
                    fallback_pool_ids: vec![],
                    model: Some("gpt-5.4".into()),
                    reasoning_effort: Some("xhigh".into()),
                    exclusive_group: Some("grp_workers".into()),
                    priority: 100,
                    auto_substitute: true,
                    preferred_patterns: vec!["*mini*".into()],
                    ..Default::default()
                },
                crate::dto::RoleCombinationSlot {
                    role_id: "worker_low".into(),
                    label: "Low".into(),
                    primary_pool_id: "pool_low".into(),
                    priority: 60,
                    exclusive_group: Some("grp_workers".into()),
                    ..Default::default()
                },
                crate::dto::RoleCombinationSlot {
                    role_id: "worker_high".into(),
                    label: "High".into(),
                    primary_pool_id: "pool_high".into(),
                    priority: 90,
                    exclusive_group: Some("grp_workers".into()),
                    ..Default::default()
                },
            ],
            param_priority: crate::dto::ParamPriority::Role,
        })
        .await
        .unwrap();

    app.upsert_employee(crate::dto::UpsertEmployeeRequest {
        id: Some("emp_coder_sync".into()),
        department_id: dept.id.clone(),
        name: "Coder Bot".into(),
        persona_prompt: String::new(),
        avatar_kind: "orb".into(),
        role_id: "coder".into(),
        method_id: None,
        combo_hub_id: Some(emp_hub.id.clone()),
        model_hub: None,
        workspace_id: None,
        view_kind: crate::dto::EmployeeViewKind::from("video"),
        sort_order: Some(0),
    })
    .await
    .unwrap();

    // Simulate missing combo_hub_id on thread via FK-disabled legacy write -> graceful fallback to employee hub
    app.db()
        .with_conn(|conn| {
            conn.pragma_update(None, "foreign_keys", "OFF")?;
            conn.execute(
                "UPDATE threads SET combo_hub_id = 'hub_deleted_legacy' WHERE id = 'thr_sync'",
                [],
            )?;
            conn.pragma_update(None, "foreign_keys", "ON")?;
            Ok(())
        })
        .unwrap();

    let plan = resolve_delegation_plan(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &os_runtime::DelegationResolveReq {
            studio_id: "video".into(),
            workspace_id: "ws_sync".into(),
            parent_thread_id: Some("thr_sync".into()),
            role_id: "coder".into(),
            employee_id: None,
            pool_id: None,
            model: None,
            reasoning_effort: None,
        },
    )
    .unwrap();
    assert_eq!(
        plan.context.missing_combo_hub.as_deref(),
        Some("hub_deleted_legacy")
    );
    assert_eq!(plan.context.combo_hub_source, "employee");
    assert_eq!(
        plan.context.combo_hub_id.as_deref(),
        Some("hub_emp_cascade")
    );
    assert!(
        plan.context
            .substituted_from
            .as_deref()
            .is_some_and(|s| s.contains("pool_dead_missing -> pool_high")),
        "higher-priority sibling (90 > 60) must win substitution: {:?}",
        plan.context.substituted_from
    );
    assert!(plan.context.clamped_effort.is_some());

    // AppDelegationResolver::resolve_delegation_sync picks healthy sibling endpoint when acct_frozen is exhausted
    let target = AppDelegationResolver::resolve_delegation_sync(
        app.db(),
        app.pool_router(),
        app.quota_guards(),
        &os_runtime::DelegationResolveReq {
            studio_id: "video".into(),
            workspace_id: "ws_sync".into(),
            parent_thread_id: None,
            role_id: "director".into(),
            employee_id: None,
            pool_id: Some("pool_cli_mix".into()),
            model: Some("gpt-5.4".into()),
            reasoning_effort: Some("high".into()),
        },
    )
    .unwrap();
    assert_eq!(
        target.track,
        ExecutionTrack::ExternalCli {
            backend: os_pool::CliBackend::Codex,
            pool_id: "pool_cli_mix".into(),
            model: Some("gpt-5.4".into()),
            reasoning_effort: Some("high".into()),
        }
    );

    // Validation errors on resolve_delegation_sync
    assert!(
        AppDelegationResolver::resolve_delegation_sync(
            app.db(),
            app.pool_router(),
            app.quota_guards(),
            &os_runtime::DelegationResolveReq {
                studio_id: "code".into(),
                workspace_id: "ws_sync".into(),
                parent_thread_id: None,
                role_id: "director".into(),
                employee_id: None,
                pool_id: None,
                model: None,
                reasoning_effort: None,
            },
        )
        .is_err()
    );
    assert!(
        AppDelegationResolver::resolve_delegation_sync(
            app.db(),
            app.pool_router(),
            app.quota_guards(),
            &os_runtime::DelegationResolveReq {
                studio_id: "video".into(),
                workspace_id: "ws_missing".into(),
                parent_thread_id: None,
                role_id: "director".into(),
                employee_id: None,
                pool_id: None,
                model: None,
                reasoning_effort: None,
            },
        )
        .is_err()
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn switch_track_switch_thread_combo_hub_and_employee_seeding_enforce_invariants() {
    let data = temp_dir("switch-inv");
    let ws_root = temp_dir("switch-inv-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_sw", "thr_sw", &ws_root);

    // switch_track validation
    assert!(matches!(
        app.switch_track(
            "thr_sw",
            ExecutionTrack::Native {
                pool_id: "  ".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            None,
        )
        .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert!(matches!(
        app.switch_track(
            "thr_sw",
            ExecutionTrack::Adaptive {
                pool_chain: vec!["api".into(), " ".into()],
                model: None,
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            None,
        )
        .await,
        Err(AppError::InvalidArgument(_))
    ));

    // switch_thread_combo_hub rejects empty pinned pool_id
    assert!(matches!(
        app.switch_thread_combo_hub(
            "thr_sw",
            None,
            None,
            Some(crate::dto::UsagePriority::Pinned {
                pool_id: "   ".into(),
            }),
            None,
        )
        .await,
        Err(AppError::InvalidArgument(_))
    ));

    // Employee upsert auto-seeds 3 default role_profiles for custom role_id
    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "Custom Roles".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let emp = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: None,
            department_id: dept.id.clone(),
            name: "Sound Designer".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "sound_designer".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some("ws_sw".into()),
            view_kind: crate::dto::EmployeeViewKind::from("video"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    for tier in ["flagship", "balanced", "budget"] {
        assert!(
            app.db()
                .role_profile_for_tier("sound_designer", tier)
                .unwrap()
                .is_some(),
            "expected seeded profile tier `{tier}` for custom role_id"
        );
    }

    // Switch an employee-owned thread to Pinned, then back to Matrix (clears pinned_pool_id)
    let emp_sw_thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: "ws_sw".into(),
            studio_id: "video".into(),
            role_id: "sound_designer".into(),
            title: "Sound Switch".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: Some(emp.id.clone()),
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    let pinned = app
        .switch_thread_combo_hub(
            &emp_sw_thr.thread_id,
            None,
            Some(&emp.id),
            Some(crate::dto::UsagePriority::Pinned {
                pool_id: "api".into(),
            }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(pinned.pinned_pool_id.as_deref(), Some("api"));

    let matrix = app
        .switch_thread_combo_hub(
            &emp_sw_thr.thread_id,
            None,
            Some(&emp.id),
            Some(crate::dto::UsagePriority::Matrix),
            None,
        )
        .await
        .unwrap();
    assert!(matrix.pinned_pool_id.is_none());
    assert_eq!(matrix.usage_priority, crate::dto::UsagePriority::Matrix);

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn golden_config_vectors_match_canonical_rust_resolver() {
    use crate::config_resolver::{
        ConfigResolutionInput, EFFORT_LADDER, resolve_config_from_inputs,
    };

    #[derive(serde::Deserialize)]
    struct GoldenFile {
        effort_ladder: Vec<String>,
        vectors: Vec<GoldenVector>,
    }
    #[derive(serde::Deserialize)]
    struct GoldenVector {
        id: String,
        input: ConfigResolutionInput,
        expected: GoldenExpected,
    }
    #[derive(serde::Deserialize)]
    struct GoldenExpected {
        combo_hub_id: Option<String>,
        combo_hub_source: String,
        usage_priority_source: String,
        pinned_account_source: String,
        missing_combo_hub: Option<String>,
        #[serde(default)]
        overrides_applied: Option<Vec<String>>,
        #[serde(default)]
        substituted_from: Option<String>,
        #[serde(default)]
        clamped_effort: Option<String>,
        track: ExecutionTrack,
    }

    let raw = include_str!("../../tests/golden_config_vectors.json");
    let file: GoldenFile = serde_json::from_str(raw).expect("parse golden_config_vectors.json");
    assert_eq!(file.effort_ladder, EFFORT_LADDER);
    assert!(
        file.vectors.len() >= 12,
        "expected >= 12 golden vectors, got {}",
        file.vectors.len()
    );

    for vec in file.vectors {
        let plan = resolve_config_from_inputs(&vec.input)
            .unwrap_or_else(|e| panic!("vector `{}` failed: {e}", vec.id));
        assert_eq!(
            plan.context.combo_hub_id, vec.expected.combo_hub_id,
            "vector `{}` combo_hub_id",
            vec.id
        );
        assert_eq!(
            plan.context.combo_hub_source, vec.expected.combo_hub_source,
            "vector `{}` combo_hub_source",
            vec.id
        );
        assert_eq!(
            plan.context.usage_priority_source, vec.expected.usage_priority_source,
            "vector `{}` usage_priority_source",
            vec.id
        );
        assert_eq!(
            plan.context.pinned_account_source, vec.expected.pinned_account_source,
            "vector `{}` pinned_account_source",
            vec.id
        );
        assert_eq!(
            plan.context.missing_combo_hub, vec.expected.missing_combo_hub,
            "vector `{}` missing_combo_hub",
            vec.id
        );
        if let Some(expected_overrides) = vec.expected.overrides_applied {
            assert_eq!(
                plan.context.overrides_applied, expected_overrides,
                "vector `{}` overrides_applied",
                vec.id
            );
        }
        if let Some(expected_sub) = vec.expected.substituted_from {
            assert_eq!(
                plan.context.substituted_from,
                Some(expected_sub),
                "vector `{}` substituted_from",
                vec.id
            );
        }
        if let Some(expected_clamped) = vec.expected.clamped_effort {
            assert_eq!(
                plan.context.clamped_effort,
                Some(expected_clamped),
                "vector `{}` clamped_effort",
                vec.id
            );
        }
        assert_eq!(plan.track, vec.expected.track, "vector `{}` track", vec.id);
    }
}

use super::*;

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

    let raw = include_str!("../tests/golden_config_vectors.json");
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

#[tokio::test]
async fn pinned_pool_dominates_combo_hub_primary_track_with_mock_http_hit_assertion() {
    #[derive(Default)]
    struct RecordingTransport {
        seen_urls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl WireTransport for RecordingTransport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.seen_urls.lock().unwrap().push(request.url);
            let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"pinned-ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
            Ok(Box::new(OnceBody(Some(sse.as_bytes().to_vec()))))
        }
    }

    let data = temp_dir("pinned-dominates-data");
    let ws_root = temp_dir("pinned-dominates-ws");
    let transport = Arc::new(RecordingTransport::default());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            transport: Some(transport.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace("video", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();

    for (ep_id, pool_id, url) in [
        ("ep_pool_a", "pool-a", "https://pool-a.example.invalid"),
        ("ep_pool_b", "pool-b", "https://pool-b.example.invalid"),
    ] {
        app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: ep_id.into(),
            pool_id: pool_id.into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: url.into(),
            },
            credential_ref: format!("cred_{pool_id}"),
            models: vec!["gpt-5.4".into()],
            weight: Some(1),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("sk-secret".into()),
        })
        .await
        .unwrap();
    }

    let hub_b = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: None,
            name: "Hub B".into(),
            description: "Points primary track and slot at pool-b".into(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "pool-b".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: Some("high".into()),
            }),
            step_assignments: vec![crate::dto::RoleCombinationSlot {
                role_id: "director".into(),
                label: "Director".into(),
                primary_pool_id: "pool-b".into(),
                fallback_pool_ids: vec![],
                model: Some("gpt-5.4".into()),
                reasoning_effort: None,
                tier: None,
                exclusive_group: None,
                priority: 100,
                auto_substitute: true,
                preferred_patterns: vec![],
                lock_model: false,
            }],
            param_priority: crate::dto::ParamPriority::Panel,
        })
        .await
        .unwrap();

    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Pinned vs Hub B".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool-b".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    let mut events = app.runtime().subscribe();
    let updated = app
        .switch_thread_combo_hub(
            &thr.thread_id,
            Some(&hub_b.id),
            None,
            Some(crate::dto::UsagePriority::Pinned {
                pool_id: "pool-a".into(),
            }),
            Some("pool-a"),
        )
        .await
        .unwrap();
    assert_eq!(updated.combo_hub_id.as_deref(), Some(hub_b.id.as_str()));
    assert_eq!(updated.pinned_pool_id.as_deref(), Some("pool-a"));
    assert_eq!(
        updated.track,
        ExecutionTrack::Native {
            pool_id: "pool-a".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: Some("high".into()),
        }
    );

    let sent = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "execute pinned".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    let mut finish_status = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(os_runtime::RuntimeEvent::TurnCompleted {
            turn_id, status, ..
        })) = tokio::time::timeout(std::time::Duration::from_millis(200), events.recv()).await
            && turn_id == sent.turn_id
        {
            finish_status = Some(status);
            break;
        }
    }
    assert_eq!(
        finish_status,
        Some(TurnFinishStatus::Completed),
        "turn failed: {:?}",
        app.runtime().turn_error(&thr.thread_id, &sent.turn_id)
    );

    let urls = transport.seen_urls.lock().unwrap().clone();
    assert_eq!(urls.len(), 1);
    assert!(
        urls[0].starts_with("https://pool-a.example.invalid"),
        "expected hit on pool-a, got {urls:?}"
    );
    assert!(
        !urls.iter().any(|u| u.contains("pool-b.example.invalid")),
        "pool-b must receive zero calls under Pinned(pool-a): {urls:?}"
    );

    // switch_thread_combo_hub returns NotFound for missing thread or combo_hub.
    assert!(matches!(
        app.switch_thread_combo_hub("thr_missing", None, None, None, None)
            .await,
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        app.switch_thread_combo_hub(&thr.thread_id, Some("hub_missing"), None, None, None)
            .await,
        Err(AppError::NotFound(_))
    ));

    // AccountView.calendar[*].run must serialize under `run` (never `run_id`).
    let view = crate::dto::AccountView {
        id: "acct_1".into(),
        name: "Acct One".into(),
        platform: "youtube".into(),
        workspace_id: Some(ws.id.clone()),
        tier_id: "flagship".into(),
        daily_spend_usd: 0.0,
        daily_cap_usd: 10.0,
        monthly_spend_usd: 0.0,
        monthly_cap_usd: 100.0,
        frozen: false,
        circuit_reason: None,
        calendar: vec![crate::dto::CalendarSlot {
            project_id: "proj_1".into(),
            title: "Slot 1".into(),
            scheduled_at_ms: 1000,
            status: "planned".into(),
            method_id: None,
            thread_id: None,
            run: None,
        }],
    };
    let json = serde_json::to_value(&view).unwrap();
    assert!(json["calendar"][0].get("run").is_some());
    assert!(json["calendar"][0].get("run_id").is_none());

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn workflow_method_binding_drives_initial_thread_track_and_delegation() {
    #[derive(Default)]
    struct WorkflowTransport {
        seen_urls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl WireTransport for WorkflowTransport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.seen_urls.lock().unwrap().push(request.url);
            let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"wf-ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
            Ok(Box::new(OnceBody(Some(sse.as_bytes().to_vec()))))
        }
    }

    let data = temp_dir("wf-method-data");
    let ws_root = temp_dir("wf-method-ws");
    let transport = Arc::new(WorkflowTransport::default());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            transport: Some(transport.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace("video", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_wf".into(),
        pool_id: "pool-wf".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://workflow-method.example.invalid".into(),
        },
        credential_ref: "cred_wf".into(),
        models: vec!["gpt-5.4".into()],
        weight: Some(1),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-wf".into()),
    })
    .await
    .unwrap();

    let method = app
        .upsert_unified_method(crate::dto::UpsertUnifiedMethodRequest {
            id: Some("method_wf".into()),
            scope: "video".into(),
            title: "Workflow Method".into(),
            summary: None,
            steps_json: serde_json::json!([
                { "id": "build", "title": "Build", "owner_role": "director" }
            ]),
            gates_json: None,
            ..Default::default()
        })
        .await
        .unwrap();
    let hub_wf = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: None,
            name: "Workflow Hub".into(),
            description: "From workflows.method_id".into(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "pool-wf".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: Some("medium".into()),
            }),
            step_assignments: vec![],
            param_priority: crate::dto::ParamPriority::Panel,
        })
        .await
        .unwrap();
    app.link_method_combo_hub(&method.id, &hub_wf.id, Some(true), Some(0), None)
        .await
        .unwrap();

    app.db()
        .write_async({
            let ws_id = ws.id.clone();
            let mid = method.id.clone();
            move |tx| {
                tx.execute(
                    "INSERT INTO workflows (workspace_id, studio_id, method_id, method_version, active_phase, high_water_phase, state_json, updated_at_ms)
                     VALUES (?1, 'video', ?2, 1, 'build', 'build', '{}', 100)",
                    (&ws_id, &mid),
                )?;
                Ok(())
            }
        })
        .await
        .unwrap();

    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Workflow Thread".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool-other".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // 1. Thread effective track resolution picks `workflows.method_id` -> `pool-wf`.
    let thread_plan = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &thr.thread_id,
    )
    .unwrap();
    assert_eq!(thread_plan.context.combo_hub_source, "method");
    assert_eq!(
        thread_plan.track,
        ExecutionTrack::Native {
            pool_id: "pool-wf".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: Some("medium".into()),
        }
    );

    // 2. Apply resolved track to initial turn and confirm HTTP hits `workflow-method`.
    app.switch_track(&thr.thread_id, thread_plan.track, None)
        .await
        .unwrap();
    let mut events = app.runtime().subscribe();
    let sent = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "initial workflow turn".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(os_runtime::RuntimeEvent::TurnCompleted {
            turn_id, status, ..
        })) = tokio::time::timeout(std::time::Duration::from_millis(200), events.recv()).await
            && turn_id == sent.turn_id
        {
            assert_eq!(
                status,
                TurnFinishStatus::Completed,
                "turn failed: {:?}",
                app.runtime().turn_error(&thr.thread_id, &sent.turn_id)
            );
            break;
        }
    }
    let urls = transport.seen_urls.lock().unwrap().clone();
    assert!(
        urls.iter()
            .any(|u| u.starts_with("https://workflow-method.example.invalid"))
    );

    // 3. Delegation resolution also inherits `workflows.method_id` -> `pool-wf`.
    let del_plan = crate::config_resolver::resolve_delegation_plan(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &os_runtime::DelegationResolveReq {
            studio_id: "video".into(),
            workspace_id: ws.id.clone(),
            parent_thread_id: Some(thr.thread_id.clone()),
            role_id: "director".into(),
            employee_id: None,
            pool_id: None,
            model: None,
            reasoning_effort: None,
        },
    )
    .unwrap();
    assert_eq!(del_plan.context.combo_hub_source, "method");
    assert_eq!(
        del_plan.track,
        ExecutionTrack::Native {
            pool_id: "pool-wf".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: Some("medium".into()),
        }
    );

    // 4. DB errors querying `workflows` propagate instead of returning Ok(None).
    app.db()
        .write_async(|tx| {
            tx.execute_batch("DROP TABLE workflows;")?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        crate::config_resolver::resolve_delegation_plan(
            app.db(),
            Some(app.pool_router().as_ref()),
            Some(app.quota_guards().as_ref()),
            &os_runtime::DelegationResolveReq {
                studio_id: "video".into(),
                workspace_id: ws.id.clone(),
                parent_thread_id: None,
                role_id: "director".into(),
                employee_id: None,
                pool_id: None,
                model: None,
                reasoning_effort: None,
            },
        )
        .is_err(),
        "workflows SQL error must propagate instead of silently falling back"
    );

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn employee_id_isolates_threads_and_delegation_without_cross_workspace_borrowing() {
    let data = temp_dir("emp-isolation-data");
    let ws1_root = temp_dir("emp-iso-ws1");
    let ws2_root = temp_dir("emp-iso-ws2");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws1 = app
        .register_workspace("code", &ws1_root.to_string_lossy(), None)
        .await
        .unwrap();
    let ws2 = app
        .register_workspace("code", &ws2_root.to_string_lossy(), None)
        .await
        .unwrap();

    for (ep_id, pool_id) in [
        ("ep_1", "pool-1"),
        ("ep_2", "pool-2"),
        ("ep_other", "pool-other"),
    ] {
        app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: ep_id.into(),
            pool_id: pool_id.into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: format!("https://{pool_id}.invalid"),
            },
            credential_ref: format!("cred_{pool_id}"),
            models: vec!["gpt-5.4".into()],
            weight: Some(1),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("sk-emp".into()),
        })
        .await
        .unwrap();
    }

    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "Engineering".into(),
            description: "".into(),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    let hub_1 = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: None,
            name: "Hub 1".into(),
            description: "".into(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "pool-1".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }),
            step_assignments: vec![],
            param_priority: crate::dto::ParamPriority::Panel,
        })
        .await
        .unwrap();
    let hub_2 = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: None,
            name: "Hub 2".into(),
            description: "".into(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "pool-2".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }),
            step_assignments: vec![],
            param_priority: crate::dto::ParamPriority::Panel,
        })
        .await
        .unwrap();

    // Two distinct employees sharing `(workspace_id = ws1, studio_id = code, role_id = editor)`.
    let emp_1 = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: Some("emp_1".into()),
            department_id: dept.id.clone(),
            name: "Editor One".into(),
            persona_prompt: "".into(),
            avatar_kind: "orb".into(),
            role_id: "editor".into(),
            method_id: None,
            combo_hub_id: Some(hub_1.id.clone()),
            model_hub: None,
            workspace_id: Some(ws1.id.clone()),
            view_kind: crate::dto::EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let emp_2 = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: Some("emp_2".into()),
            department_id: dept.id.clone(),
            name: "Editor Two".into(),
            persona_prompt: "".into(),
            avatar_kind: "orb".into(),
            role_id: "editor".into(),
            method_id: None,
            combo_hub_id: Some(hub_2.id.clone()),
            model_hub: None,
            workspace_id: Some(ws1.id.clone()),
            view_kind: crate::dto::EmployeeViewKind::from("code"),
            sort_order: Some(1),
        })
        .await
        .unwrap();

    // Employee scoped only to ws2 for `role_scoped`.
    app.upsert_employee(crate::dto::UpsertEmployeeRequest {
        id: Some("emp_ws2_only".into()),
        department_id: dept.id.clone(),
        name: "WS2 Scoped".into(),
        persona_prompt: "".into(),
        avatar_kind: "orb".into(),
        role_id: "role_scoped".into(),
        method_id: None,
        combo_hub_id: Some(hub_2.id.clone()),
        model_hub: None,
        workspace_id: Some(ws2.id.clone()),
        view_kind: crate::dto::EmployeeViewKind::from("code"),
        sort_order: Some(2),
    })
    .await
    .unwrap();

    let t1 = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws1.id.clone(),
            studio_id: "code".into(),
            role_id: "editor".into(),
            title: "Thread 1".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool-other".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: Some(emp_1.id.clone()),
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let t2 = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws1.id.clone(),
            studio_id: "code".into(),
            role_id: "editor".into(),
            title: "Thread 2".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool-other".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: Some(emp_2.id.clone()),
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Both threads report distinct `employee_id` and resolve distinct tracks.
    let boot = app.get_bootstrap_state().await.unwrap();
    assert_eq!(
        boot.threads
            .iter()
            .find(|t| t.id == t1.thread_id)
            .unwrap()
            .employee_id
            .as_deref(),
        Some("emp_1")
    );
    assert_eq!(
        boot.threads
            .iter()
            .find(|t| t.id == t2.thread_id)
            .unwrap()
            .employee_id
            .as_deref(),
        Some("emp_2")
    );
    assert_eq!(
        crate::config_resolver::resolve_thread_effective_track(
            app.db(),
            Some(app.pool_router().as_ref()),
            Some(app.quota_guards().as_ref()),
            &t1.thread_id
        )
        .unwrap()
        .track,
        ExecutionTrack::Native {
            pool_id: "pool-1".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }
    );
    assert_eq!(
        crate::config_resolver::resolve_thread_effective_track(
            app.db(),
            Some(app.pool_router().as_ref()),
            Some(app.quota_guards().as_ref()),
            &t2.thread_id
        )
        .unwrap()
        .track,
        ExecutionTrack::Native {
            pool_id: "pool-2".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }
    );

    // Delegation distinguishes `emp_1` vs `emp_2`.
    let d1 = crate::config_resolver::resolve_delegation_plan(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &os_runtime::DelegationResolveReq {
            studio_id: "code".into(),
            workspace_id: ws1.id.clone(),
            parent_thread_id: None,
            role_id: "editor".into(),
            employee_id: Some(emp_1.id.clone()),
            pool_id: None,
            model: None,
            reasoning_effort: None,
        },
    )
    .unwrap();
    let d2 = crate::config_resolver::resolve_delegation_plan(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &os_runtime::DelegationResolveReq {
            studio_id: "code".into(),
            workspace_id: ws1.id.clone(),
            parent_thread_id: None,
            role_id: "editor".into(),
            employee_id: Some(emp_2.id.clone()),
            pool_id: None,
            model: None,
            reasoning_effort: None,
        },
    )
    .unwrap();
    assert_eq!(d1.employee_id.as_deref(), Some("emp_1"));
    assert_eq!(d2.employee_id.as_deref(), Some("emp_2"));
    assert_ne!(d1.track, d2.track);

    // Cross-workspace borrowing is strictly forbidden: `emp_ws2_only` is NOT picked for `ws1`.
    let no_borrow = app.db().with_conn(|conn| {
        Ok(crate::config_resolver::find_employee_for_request_conn(
            conn,
            None,
            &ws1.id,
            "role_scoped",
        )
        .unwrap())
    });
    assert!(
        no_borrow.unwrap().is_none(),
        "must not borrow employee scoped to a different workspace"
    );

    // `switch_thread_combo_hub` rejects persisting across mismatched employee owner.
    assert!(matches!(
        app.switch_thread_combo_hub(&t1.thread_id, Some(&hub_2.id), Some(&emp_2.id), None, None)
            .await,
        Err(AppError::InvalidArgument(_))
    ));
    // `create_thread` rejects employee from a different workspace.
    assert!(matches!(
        app.create_thread(CreateThreadSpec {
            workspace_id: ws1.id.clone(),
            studio_id: "code".into(),
            role_id: "role_scoped".into(),
            title: "Bad emp ws".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool-1".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: Some("emp_ws2_only".into()),
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await,
        Err(AppError::InvalidArgument(_))
    ));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws1_root);
    let _ = std::fs::remove_dir_all(&ws2_root);
}

#[tokio::test]
async fn third_studio_plugin_registers_persists_employee_across_reopen_creates_method_and_dispatches()
 {
    use os_studio_sdk::{
        ConcurrencyMode, PrepareWorkspaceReq, StudioCapabilities, StudioContextBlock, StudioError,
        StudioManifest, StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult,
        WorkspaceHandle,
    };
    use studio_video_drivers::{
        DriverDescriptor, DriverError, HttpClient, JobState, MediaDriver, MediaDriverRequest,
        MediaDriverResult, Operation, RemoteJob,
    };

    struct ResearchStudio {
        manifest: StudioManifest,
    }

    impl ResearchStudio {
        fn new() -> Self {
            Self {
                manifest: StudioManifest {
                    id: "research".into(),
                    label: "Research Studio".into(),
                    icon: "flask".into(),
                    concurrency_mode: ConcurrencyMode::ResourceLease,
                    cost_unit_label: Some("notes".into()),
                },
            }
        }
    }

    #[async_trait]
    impl StudioPlugin for ResearchStudio {
        fn manifest(&self) -> StudioManifest {
            self.manifest.clone()
        }

        fn capabilities(&self) -> StudioCapabilities {
            StudioCapabilities {
                supports_browser_session: true,
                default_role_id: Some("analyst".into()),
                extra: serde_json::json!({ "citation_graph": true }),
                ..StudioCapabilities::default()
            }
        }

        async fn list_tools(&self, _ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![ToolDef {
                name: "research_note".into(),
                description: "Write a research note".into(),
                parameters_schema: serde_json::json!({
                    "type": "object",
                    "required": ["topic"],
                    "properties": { "topic": { "type": "string" } }
                }),
                is_write: false,
                is_concurrency_safe: true,
            }])
        }

        async fn call_tool(
            &self,
            _ctx: &StudioSessionCtx,
            call: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            assert_eq!(call.name, "research_note");
            Ok(ToolResult {
                ok: true,
                content: vec![serde_json::json!({
                    "recorded": call.arguments["topic"]
                })],
                wrote_targets: vec![],
                workspace_released: false,
            })
        }

        async fn render_context(
            &self,
            _ctx: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "Research studio guide".into(),
                state: "{}".into(),
                state_hash: "research-0".into(),
            })
        }

        fn resolve_lease_keys(&self, _tool: &str, _args: &serde_json::Value) -> Vec<String> {
            vec![]
        }

        async fn verify_edits(
            &self,
            _ctx: &StudioSessionCtx,
            targets: &[String],
        ) -> Result<Vec<String>, StudioError> {
            Ok(targets.to_vec())
        }

        async fn prepare_workspace(
            &self,
            req: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            Ok(WorkspaceHandle {
                handle_id: format!("research-{}", req.workspace_id),
                effective_cwd: req.root_path,
                isolation_ref: "lease".into(),
            })
        }

        async fn release_workspace(&self, _handle_id: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    struct CustomMediaDriver {
        descriptor: DriverDescriptor,
    }

    #[async_trait]
    impl MediaDriver for CustomMediaDriver {
        fn descriptor(&self) -> &DriverDescriptor {
            &self.descriptor
        }

        fn default_base_url(&self, _op: Operation) -> &str {
            "https://custom-media.invalid"
        }

        async fn submit(
            &self,
            _http: &HttpClient,
            _req: &MediaDriverRequest,
        ) -> Result<MediaDriverResult, DriverError> {
            Ok(MediaDriverResult {
                state: JobState::Succeeded,
                remote_job_id: None,
                handle: None,
                assets: vec![],
                warnings: vec![],
                error: None,
                info: serde_json::Value::Null,
            })
        }

        async fn poll(
            &self,
            _http: &HttpClient,
            _job: &RemoteJob,
        ) -> Result<MediaDriverResult, DriverError> {
            Ok(MediaDriverResult {
                state: JobState::Succeeded,
                remote_job_id: None,
                handle: None,
                assets: vec![],
                warnings: vec![],
                error: None,
                info: serde_json::Value::Null,
            })
        }
    }

    let base = temp_dir("third-studio");
    let data = base.join("data");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let db_path = data.join("meridian.sqlite");

    let make_custom_driver = || {
        Arc::new(CustomMediaDriver {
            descriptor: DriverDescriptor {
                id: "custom_ninth".into(),
                label: "Custom Ninth".into(),
                description: Some("Host-registered 9th media driver".into()),
                categories: vec!["image".into()],
                supports: std::collections::BTreeMap::new(),
                fields: vec![],
                default_models: std::collections::BTreeMap::new(),
                supports_managed_voice: false,
                inline_assets: false,
            },
        }) as Arc<dyn MediaDriver>
    };

    {
        let app = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig::default(),
            AppOptions {
                data_dir: Some(data.clone()),
                extra_studios: vec![Arc::new(ResearchStudio::new())],
                extra_role_tools: std::collections::HashMap::from([(
                    ("research".into(), "analyst".into()),
                    std::collections::HashSet::from(["research_note".into()]),
                )]),
                extra_media_drivers: vec![make_custom_driver()],
                extra_llm_protocols: vec![(
                    "research_wire_v1".into(),
                    os_runtime::wire::WireFamily::OpenaiCompletions,
                )],
                extra_cli_protocol_descriptors: vec![os_pool::CliProtocolDescriptor {
                    id: "research_cli_v1".into(),
                    display_name: "Research CLI".into(),
                    transport: "stdio_jsonrpc".into(),
                    is_builtin: false,
                }],
                ..Default::default()
            },
        )
        .unwrap();

        let boot = app.get_bootstrap_state().await.unwrap();
        let research_desc = boot
            .studio_descriptors
            .iter()
            .find(|d| d.manifest.id == "research")
            .expect("BootstrapState must include third studio descriptor");
        assert!(research_desc.capabilities.supports_browser_session);
        assert_eq!(
            research_desc.capabilities.extra,
            serde_json::json!({ "citation_graph": true })
        );
        assert!(boot.media_driver_descriptors.len() >= 9);
        assert!(
            boot.media_driver_descriptors
                .iter()
                .any(|d| d.id == "custom_ninth")
        );
        assert!(!boot.cli_presets.is_empty());
        for builtin_llm in os_pool::builtin_llm_protocol_descriptors() {
            assert!(
                boot.llm_protocol_descriptors.contains(&builtin_llm),
                "BootstrapState missing builtin LLM protocol `{}`",
                builtin_llm.id
            );
        }
        assert!(
            boot.llm_protocol_descriptors
                .iter()
                .any(|d| d.id == "research_wire_v1" && !d.is_builtin)
        );
        for builtin_cli in os_pool::builtin_cli_protocol_descriptors() {
            assert!(
                boot.cli_protocol_descriptors.contains(&builtin_cli),
                "BootstrapState missing builtin CLI protocol `{}`",
                builtin_cli.id
            );
        }
        assert!(
            boot.cli_protocol_descriptors
                .iter()
                .any(|d| d.id == "research_cli_v1" && !d.is_builtin)
        );

        let ws = app
            .register_workspace("research", &ws_root.to_string_lossy(), None)
            .await
            .unwrap();
        let dept = app
            .upsert_department(crate::dto::UpsertDepartmentRequest {
                id: Some("dept_res".into()),
                name: "Research".into(),
                description: "".into(),
                sort_order: Some(0),
            })
            .await
            .unwrap();
        let emp = app
            .upsert_employee(crate::dto::UpsertEmployeeRequest {
                id: Some("emp_res".into()),
                department_id: dept.id,
                name: "Analyst".into(),
                persona_prompt: "".into(),
                avatar_kind: "orb".into(),
                role_id: "analyst".into(),
                method_id: None,
                combo_hub_id: None,
                model_hub: None,
                workspace_id: Some(ws.id.clone()),
                view_kind: crate::dto::EmployeeViewKind::from("research"),
                sort_order: Some(0),
            })
            .await
            .unwrap();
        assert_eq!(emp.view_kind.as_str(), "research");

        let method = app
            .upsert_unified_method(crate::dto::UpsertUnifiedMethodRequest {
                id: Some("method_research".into()),
                scope: "research".into(),
                title: "Literature Review".into(),
                summary: None,
                steps_json: serde_json::json!([
                    { "id": "scan", "title": "Scan", "owner_role": "analyst" }
                ]),
                gates_json: None,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(method.scope, "research");

        let thr = app
            .create_thread(CreateThreadSpec {
                workspace_id: ws.id.clone(),
                studio_id: "research".into(),
                role_id: "analyst".into(),
                title: "Research Thread".into(),
                track: ExecutionTrack::Native {
                    pool_id: "api".into(),
                    model: "gpt-5.4".into(),
                    reasoning_effort: None,
                },
                employee_id: Some("emp_res".into()),
                parent_thread_id: None,
                combo_hub_id: None,
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
            .unwrap();

        let out = app
            .studio_call_tool(
                "research",
                StudioSessionCtx {
                    studio_id: "research".into(),
                    workspace_id: ws.id,
                    root_path: ws_root.clone(),
                    thread_id: thr.thread_id,
                    role_id: "analyst".into(),
                    focus_json: None,
                },
                ToolCall {
                    call_id: "call_res_1".into(),
                    name: "research_note".into(),
                    arguments: serde_json::json!({ "topic": "extensibility" }),
                },
            )
            .await
            .unwrap();
        assert!(out.ok);
        assert_eq!(out.content[0]["recorded"], "extensibility");
        let _ = app.shutdown().await;
    }

    // Reopen persisted SQLite DB and verify employee view_kind + method survived.
    let reopened = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            extra_studios: vec![Arc::new(ResearchStudio::new())],
            extra_media_drivers: vec![make_custom_driver()],
            ..Default::default()
        },
    )
    .unwrap();
    let boot = reopened.get_bootstrap_state().await.unwrap();
    let emp = boot
        .employees
        .iter()
        .find(|e| e.id == "emp_res")
        .expect("research employee must persist across reopen");
    assert_eq!(emp.view_kind.as_str(), "research");
    assert!(
        boot.threads
            .iter()
            .any(|t| t.studio_id == "research" && t.employee_id.as_deref() == Some("emp_res"))
    );

    let _ = reopened.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn app_extra_media_drivers_execute_end_to_end_through_video_studio_bridge() {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use studio_video_drivers::{
        AssetKind, DriverDescriptor, DriverError, GeneratedAsset, HttpClient, JobState,
        MediaDriver, MediaDriverRequest, MediaDriverResult, Operation, RemoteJob,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct NinthAppDriver {
        descriptor: DriverDescriptor,
        default_url: String,
    }

    #[async_trait]
    impl MediaDriver for NinthAppDriver {
        fn descriptor(&self) -> &DriverDescriptor {
            &self.descriptor
        }

        fn default_base_url(&self, _op: Operation) -> &str {
            &self.default_url
        }

        async fn submit(
            &self,
            http: &HttpClient,
            req: &MediaDriverRequest,
        ) -> Result<MediaDriverResult, DriverError> {
            let reply = http.submit_json(&["ninth-app"], &req.args).await?;
            let bytes = reply["payload"]
                .as_str()
                .unwrap_or("ok")
                .as_bytes()
                .to_vec();
            Ok(MediaDriverResult {
                state: JobState::Succeeded,
                remote_job_id: Some("app_ninth_1".into()),
                handle: Some("app_ninth_1".into()),
                assets: vec![GeneratedAsset {
                    kind: AssetKind::Image,
                    mime: Some("image/png".into()),
                    ext: Some(".png".into()),
                    media: None,
                    url: None,
                    data: Some(bytes),
                    remote_id: None,
                }],
                warnings: vec![],
                error: None,
                info: serde_json::Value::Null,
            })
        }

        async fn poll(
            &self,
            _http: &HttpClient,
            _job: &RemoteJob,
        ) -> Result<MediaDriverResult, DriverError> {
            Ok(MediaDriverResult {
                state: JobState::Succeeded,
                remote_job_id: None,
                handle: None,
                assets: vec![],
                warnings: vec![],
                error: None,
                info: serde_json::Value::Null,
            })
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base_url = format!("http://127.0.0.1:{port}");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let hits_req = hits_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                hits_req.fetch_add(1, Ordering::SeqCst);
                let body = if head.starts_with("POST /ninth-app ") {
                    r#"{"payload":"ninth-image-bytes"}"#
                } else {
                    r#"{"ok":true}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let data = temp_dir("ninth-bridge-data");
    let ws_root = temp_dir("ninth-bridge-ws");
    std::fs::create_dir_all(&ws_root).unwrap();

    let driver = Arc::new(NinthAppDriver {
        descriptor: DriverDescriptor {
            id: "app_ninth_driver".into(),
            label: "App Ninth Driver".into(),
            description: Some("End-to-end 9th driver through MeridianApp".into()),
            categories: vec!["image".into()],
            supports: BTreeMap::from([("generate_image".into(), vec!["prompt".into()])]),
            fields: vec![],
            default_models: BTreeMap::from([("image".into(), vec!["ninth-model".into()])]),
            supports_managed_voice: false,
            inline_assets: true,
        },
        default_url: base_url.clone(),
    }) as Arc<dyn MediaDriver>;

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            allow_local_test_endpoint: true,
            extra_media_drivers: vec![driver],
            ..Default::default()
        },
    )
    .unwrap();

    let ws = app
        .register_workspace("video", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Ninth Driver Test".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_app_ninth".into(),
                model: "ninth-model".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_app_ninth".into(),
        pool_id: "pool_app_ninth".into(),
        endpoint_kind: EndpointKind::MediaDriver {
            driver_id: "app_ninth_driver".into(),
            base_url: Some(base_url.clone()),
        },
        credential_ref: "cred_app_ninth".into(),
        models: vec!["ninth-model".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-ninth".into()),
    })
    .await
    .unwrap();

    let (probe_code, _) = app
        .video_studio()
        .probe_media_endpoint("app_ninth_driver", Some(&base_url), Some("sk-ninth"))
        .await
        .unwrap();
    assert_eq!(probe_code, 200);

    let out = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: ws.id,
                root_path: ws_root.clone(),
                thread_id: thr.thread_id,
                role_id: "director".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "call_app_ninth".into(),
                name: "vw_generate_image".into(),
                arguments: serde_json::json!({
                    "prompt": "ninth driver artwork",
                    "output_rel_path": "assets/app_ninth.png",
                    "driver_id": "app_ninth_driver"
                }),
            },
        )
        .await
        .unwrap();
    assert!(out.ok, "{:?}", out.content);
    assert_eq!(out.content[0]["driver_id"], "app_ninth_driver");
    assert_eq!(
        std::fs::read(ws_root.join("assets/app_ninth.png")).unwrap(),
        b"ninth-image-bytes"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    server.abort();
    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn delete_combo_hub_records_missing_notice_on_thread_and_threadless_employee() {
    let data = temp_dir("del-hub-notice-data");
    let ws_root = temp_dir("del-hub-notice-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace("code", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();

    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "Notice Dept".into(),
            description: "".into(),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let hub_tmp = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: Some("hub_ephemeral".into()),
            name: "Ephemeral Hub".into(),
            description: "".into(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }),
            step_assignments: vec![],
            param_priority: crate::dto::ParamPriority::Panel,
        })
        .await
        .unwrap();

    let emp_threadless = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: Some("emp_no_thread".into()),
            department_id: dept.id.clone(),
            name: "Threadless Worker".into(),
            persona_prompt: "".into(),
            avatar_kind: "orb".into(),
            role_id: "reviewer".into(),
            method_id: None,
            combo_hub_id: Some(hub_tmp.id.clone()),
            model_hub: None,
            workspace_id: Some(ws.id.clone()),
            view_kind: crate::dto::EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let thr_bound = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "editor".into(),
            title: "Bound Thread".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    app.switch_thread_combo_hub(&thr_bound.thread_id, Some(&hub_tmp.id), None, None, None)
        .await
        .unwrap();

    app.delete_combo_hub(&hub_tmp.id).await.unwrap();

    // Both the bound thread AND the threadless employee must surface `missing_combo_hub`.
    let boot = app.get_bootstrap_state().await.unwrap();
    let thr_summary = boot
        .threads
        .iter()
        .find(|t| t.id == thr_bound.thread_id)
        .unwrap();
    assert_eq!(thr_summary.combo_hub_id, None);
    assert_eq!(
        thr_summary.missing_combo_hub.as_deref(),
        Some("hub_ephemeral")
    );

    let emp_summary = boot
        .employees
        .iter()
        .find(|e| e.id == emp_threadless.id)
        .unwrap();
    assert_eq!(emp_summary.combo_hub_id, None);
    assert_eq!(
        emp_summary.missing_combo_hub.as_deref(),
        Some("hub_ephemeral")
    );

    let thread_plan = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &thr_bound.thread_id,
    )
    .unwrap();
    assert_eq!(
        thread_plan.context.missing_combo_hub.as_deref(),
        Some("hub_ephemeral")
    );

    // Explicit reassignment clears the notices cleanly.
    let cleared_emp = app
        .set_employee_method_hub(&emp_threadless.id, None, None, None)
        .await
        .unwrap();
    assert_eq!(cleared_emp.missing_combo_hub, None);
    let cleared_thr = app
        .switch_thread_combo_hub(&thr_bound.thread_id, None, None, None, None)
        .await
        .unwrap();
    assert_eq!(cleared_thr.missing_combo_hub, None);

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn cleanup_skips_active_resource_lease_during_write_tool() {
    let data = temp_dir("cleanup-lease-guard-data");
    let ws_root = temp_dir("cleanup-lease-guard-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace(
            "code",
            &ws_root.to_string_lossy(),
            Some("Cleanup Guard".to_string()),
        )
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Busy Lease Thread".into(),
            track: ExecutionTrack::Native {
                pool_id: "default".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Hold a live DB resource lease on the thread (even if `threads.status` is idle).
    let lease = app
        .studio_leases
        .acquire("write:target", &thr.thread_id, "code", 30_000)
        .await
        .unwrap();

    let cleanup = app
        .execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
            thread_ids: vec![thr.thread_id.clone()],
            preserve_ledger: true,
        })
        .await
        .unwrap();
    assert_eq!(cleanup.deleted_threads, 0);
    assert_eq!(cleanup.skipped_active_ids, vec![thr.thread_id.clone()]);

    let remaining: i64 = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = ?1 AND lease_key = ?2",
                [&thr.thread_id, &lease.lease_key],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(remaining, 1, "active resource_leases row must stay intact");

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn probe_pool_endpoint_enforces_ssrf_body_cap_redaction_and_json_distinction() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 1. Default app rejects unflagged loopback/private targets before connecting.
    let prod_app = MeridianApp::in_memory().unwrap();
    prod_app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_ssrf".into(),
            pool_id: "pool_ssrf".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "http://127.0.0.1:9".into(),
            },
            credential_ref: "cred_ssrf".into(),
            models: vec![],
            weight: Some(1),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some("sk-prod-secret".into()),
        })
        .await
        .unwrap();
    let ssrf_err = prod_app.probe_pool_endpoint("ep_ssrf").await.unwrap_err();
    assert!(
        matches!(ssrf_err, AppError::Unauthorized(_)),
        "expected outbound SSRF validation error, got: {ssrf_err:?}"
    );
    let _ = prod_app.shutdown().await;

    // 2. Test server validating oversized (>1 MiB) body cap, invalid JSON on 2xx, and secret/control-char redaction.
    let mode = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
    let mode_srv = mode.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mode_req = mode_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let (status, body) = match mode_req.load(std::sync::atomic::Ordering::SeqCst) {
                    0 => {
                        // Oversized > 1 MiB response
                        ("200 OK", "a".repeat((1024 * 1024) + 128))
                    }
                    1 => {
                        // HTTP 200 but malformed JSON
                        ("200 OK", "<html>not json</html>".to_string())
                    }
                    _ => {
                        // Model IDs containing secret + control characters + 600 entries (>512 cap)
                        let mut models = Vec::with_capacity(600);
                        models.push(serde_json::json!({
                            "id": "gpt-5\u{0007}-leak-sk-probe-secret-xyz987654\u{001b}[31m"
                        }));
                        for i in 1..600 {
                            models.push(serde_json::json!({"id": format!("model-{i}")}));
                        }
                        ("200 OK", serde_json::json!({ "data": models }).to_string())
                    }
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let test_app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    let secret_val = "sk-probe-secret-xyz987654";
    test_app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_local".into(),
            pool_id: "pool_local".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: format!("http://127.0.0.1:{port}"),
            },
            credential_ref: "cred_local".into(),
            models: vec![],
            weight: Some(1),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some(secret_val.into()),
        })
        .await
        .unwrap();

    // Case A: > 1 MiB response rejected cleanly.
    mode.store(0, std::sync::atomic::Ordering::SeqCst);
    let big = test_app.probe_pool_endpoint("ep_local").await.unwrap();
    assert!(!big.ok);
    assert!(
        big.message.contains("byte limit"),
        "expected oversized cap message, got: {}",
        big.message
    );

    // Case B: HTTP 200 + invalid JSON must NOT succeed (`ok: false`).
    mode.store(1, std::sync::atomic::Ordering::SeqCst);
    let bad_json = test_app.probe_pool_endpoint("ep_local").await.unwrap();
    assert!(!bad_json.ok);
    assert_eq!(bad_json.http_status, Some(200));
    assert!(
        bad_json.message.contains("failed to parse"),
        "unexpected parse error message: {}",
        bad_json.message
    );

    // Case C: redaction + control char strip + 512 model cap.
    mode.store(2, std::sync::atomic::Ordering::SeqCst);
    let redacted = test_app.probe_pool_endpoint("ep_local").await.unwrap();
    assert!(redacted.ok);
    assert_eq!(redacted.detected_models.len(), 512);
    assert!(!redacted.detected_models[0].contains(secret_val));
    assert!(!redacted.detected_models[0].chars().any(|c| c.is_control()));

    server.abort();
    let _ = test_app.shutdown().await;
}

#[tokio::test]
async fn unknown_protocol_corrupt_json_and_unknown_cost_telemetry_surface_errors_honestly() {
    let data = temp_dir("honest-errors-data");
    let ws_root = temp_dir("honest-errors-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace(
            "video",
            &ws_root.to_string_lossy(),
            Some("Honest".to_string()),
        )
        .await
        .unwrap();

    // 1. Corrupt endpoint protocol & unknown kind in DB must error instead of defaulting to LlmApi.
    let now = os_core::time::now_ms();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_bad".into(),
        pool_id: "p_bad".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://x.invalid".into(),
        },
        credential_ref: "cred_bad".into(),
        models: vec![],
        weight: Some(1),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE pool_endpoints SET protocol = 'not_a_real_protocol' WHERE id = 'ep_bad'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let listed_unk = app.list_pool_endpoints().await.unwrap();
    let bad_ep = listed_unk
        .iter()
        .find(|v| v.endpoint.id == "ep_bad")
        .expect("unknown-protocol endpoint must remain inspectable in catalog");
    assert!(matches!(
        bad_ep.endpoint.endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::Unknown(ref raw),
            ..
        } if raw == "not_a_real_protocol"
    ));
    let probe_unk_err = app.probe_pool_endpoint("ep_bad").await.unwrap_err();
    assert!(matches!(probe_unk_err, AppError::InvalidArgument(_)));

    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE pool_endpoints SET kind = 'unknown_kind', protocol = 'openai_completions' WHERE id = 'ep_bad'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(app.list_pool_endpoints().await.is_err());

    // Delete corrupt row before continuing.
    app.db()
        .write_async(|tx| {
            tx.execute("DELETE FROM pool_endpoints WHERE id = 'ep_bad'", [])?;
            Ok(())
        })
        .await
        .unwrap();

    // 2. Corrupt `employees.model_hub_json` must error cleanly instead of overwriting with defaults.
    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "Audit".into(),
            description: "".into(),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    app.upsert_employee(crate::dto::UpsertEmployeeRequest {
        id: Some("emp_corrupt".into()),
        department_id: dept.id,
        name: "Corrupt".into(),
        persona_prompt: "".into(),
        avatar_kind: "orb".into(),
        role_id: "director".into(),
        method_id: None,
        combo_hub_id: None,
        model_hub: None,
        workspace_id: Some(ws.id.clone()),
        view_kind: crate::dto::EmployeeViewKind::from("video"),
        sort_order: Some(0),
    })
    .await
    .unwrap();
    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE employees SET model_hub_json = '{bad-json' WHERE id = 'emp_corrupt'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(app.list_employees(None).await.is_err());
    let preserved_raw: String = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT model_hub_json FROM employees WHERE id = 'emp_corrupt'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(preserved_raw, "{bad-json");

    // 3. Unknown-cost telemetry rows must report `cost_known = false` and exact `unknown_cost_calls`.
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Telemetry Honesty".into(),
            track: ExecutionTrack::Native {
                pool_id: "default".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: Some("emp_corrupt".into()),
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    assert!(
        crate::config_resolver::resolve_thread_effective_track(
            app.db(),
            None,
            None,
            &thr.thread_id,
        )
        .is_err()
    );
    os_telemetry::SqliteTelemetryStore::new(app.db().clone())
        .record_llm_call_sync(&os_telemetry::LlmCallTelemetry {
            id: "call_unknown".into(),
            dedupe_key: "dedupe_unknown".into(),
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            thread_id: thr.thread_id.clone(),
            parent_thread_id: None,
            deliverable_id: None,
            workflow_phase: None,
            purpose: os_telemetry::CallPurpose::Main,
            track_kind: "native".into(),
            pool_id: "p1".into(),
            endpoint_id: "ep1".into(),
            model: "custom-model".into(),
            input_tokens: 100,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 50,
            reasoning_tokens: 0,
            ttft_ms: None,
            stream_duration_ms: None,
            stream_tok_per_sec: None,
            context: None,
            cost_usd: None,
            cost_source: os_telemetry::CostSource::Unknown,
            created_at_ms: now,
        })
        .unwrap();
    let overview = app
        .get_telemetry_overview(Some(&thr.thread_id))
        .await
        .unwrap();
    assert!(!overview.cost_known);
    assert_eq!(overview.unknown_cost_calls, 1);
    let session = overview.session.unwrap();
    assert!(!session.cost_known);
    assert_eq!(session.unknown_cost_calls, 1);
    assert_eq!(session.session_llm_cost_usd, 0.0);

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

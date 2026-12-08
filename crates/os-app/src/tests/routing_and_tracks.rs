use super::*;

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

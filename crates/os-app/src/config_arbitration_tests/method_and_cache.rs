use super::*;

#[tokio::test]
async fn thread_cache_rejects_contradictory_pin_on_add_and_reloads_on_config_version_bump() {
    use std::collections::VecDeque;

    #[derive(Default)]
    struct ToolCaptureTransport {
        requests: Mutex<Vec<serde_json::Value>>,
    }

    struct DoneBody(VecDeque<Vec<u8>>);

    #[async_trait]
    impl WireBody for DoneBody {
        async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
            Ok(self.0.pop_front())
        }
    }

    #[async_trait]
    impl WireTransport for ToolCaptureTransport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.requests.lock().unwrap().push(request.body.clone());
            Ok(Box::new(DoneBody(VecDeque::from(vec![
                b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                    .to_vec(),
            ]))))
        }
    }

    let data = temp_dir("pin-and-cfg-ver-data");
    let ws_root = temp_dir("pin-and-cfg-ver-ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "test@example.com"][..],
        &["config", "user.name", "Test"][..],
        &["commit", "--allow-empty", "-q", "-m", "init"][..],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&ws_root)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }
    let transport = Arc::new(ToolCaptureTransport::default());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            transport: Some(transport.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    app.upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
        id: "ep_a".into(),
        pool_id: "pool_a".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://pool-a.example.invalid".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    let ws = app
        .register_workspace("code", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();

    // Direct runtime.create_thread() must reject contradictory pinned_pool_id vs track.
    let err = app
        .runtime()
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Contradictory Pin".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_a".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: Some("pool_b".into()),
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("pinned_pool_id"));

    let created = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Versioned Thread".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_a".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    let mut rx = app.runtime().subscribe();
    let t1 = app
        .send_turn(
            &created.thread_id,
            TurnInput {
                text: "warm coder".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let os_runtime::RuntimeEvent::TurnCompleted {
                turn_id, status, ..
            } = rx.recv().await.unwrap()
                && turn_id == t1.turn_id
            {
                assert_eq!(
                    status,
                    TurnFinishStatus::Completed,
                    "t1 failed: {:?}",
                    app.runtime().turn_error(&created.thread_id, &t1.turn_id)
                );
                break;
            }
        }
    })
    .await
    .unwrap();

    // Mutate thread role directly in SQLite and bump runtime_meta.config_version without evicting cache.
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET role_id = 'reviewer' WHERE id = ?1",
                os_db::rusqlite::params![created.thread_id],
            )?;
            os_db::OsDb::bump_config_version_conn(conn)?;
            Ok(())
        })
        .unwrap();

    let t2 = app
        .send_turn(
            &created.thread_id,
            TurnInput {
                text: "after version bump".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let os_runtime::RuntimeEvent::TurnCompleted {
                turn_id, status, ..
            } = rx.recv().await.unwrap()
                && turn_id == t2.turn_id
            {
                assert_eq!(status, TurnFinishStatus::Completed);
                break;
            }
        }
    })
    .await
    .unwrap();

    {
        let reqs = transport.requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        let second_tools: Vec<&str> = reqs[1]
            .get("tools")
            .and_then(|v| v.as_array())
            .unwrap()
            .iter()
            .filter_map(|item| item.pointer("/function/name").and_then(|n| n.as_str()))
            .collect();
        assert!(
            !second_tools.contains(&"code_write"),
            "config_version bump must reload thread spec to reviewer without write tools: {second_tools:?}"
        );
        assert!(second_tools.contains(&"code_read"));
    }

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn set_employee_method_hub_is_surgical_and_atomic() {
    let data = temp_dir("surgical-method-hub-data");
    let ws_root = temp_dir("surgical-method-hub-ws");
    std::fs::create_dir_all(&ws_root).unwrap();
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
        .upsert_department(UpsertDepartmentRequest {
            id: None,
            name: "Eng".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: None,
            name: "Surgical Hub".into(),
            description: String::new(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }),
            step_assignments: vec![RoleCombinationSlot {
                role_id: "coder".into(),
                label: "Coder".into(),
                primary_pool_id: "api".into(),
                fallback_pool_ids: vec![],
                model: Some("gpt-5.4".into()),
                ..Default::default()
            }],
            param_priority: ParamPriority::Role,
        })
        .await
        .unwrap();
    let emp = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some("emp_surg".into()),
            department_id: dept.id.clone(),
            name: "Alice".into(),
            persona_prompt: "Keep my persona untouched".into(),
            avatar_kind: "spark".into(),
            role_id: "coder".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws.id.clone()),
            view_kind: EmployeeViewKind::from("code"),
            sort_order: Some(7),
        })
        .await
        .unwrap();
    let thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Bound".into(),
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

    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO sop_methods (id, studio_id, title, version, method_json, gates_json, updated_at_ms)
                 VALUES ('method_alpha', 'code', 'Alpha', 1, '{}', '[]', 100)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    // Update method/hub surgically; existing persona_prompt, name, avatar_kind, sort_order must stay intact.
    let updated = app
        .set_employee_method_hub(&emp.id, Some("method_alpha"), Some(&hub.id), None)
        .await
        .unwrap();
    assert_eq!(updated.name, "Alice");
    assert_eq!(updated.persona_prompt, "Keep my persona untouched");
    assert_eq!(updated.avatar_kind, "spark");
    assert_eq!(updated.sort_order, 7);
    assert_eq!(updated.method_id.as_deref(), Some("method_alpha"));
    assert_eq!(updated.combo_hub_id.as_deref(), Some(hub.id.as_str()));

    let resolved = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &thread.thread_id,
    )
    .unwrap();
    assert_eq!(
        resolved.context.combo_hub_id.as_deref(),
        Some(hub.id.as_str())
    );

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn method_usage_priority_and_pinned_pool_cascade_via_sop_methods() {
    let data = temp_dir("method-cascade-data");
    let ws_root = temp_dir("method-cascade-ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    app.upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
        id: "ep_method".into(),
        pool_id: "pool_method".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://method-pool.example.invalid".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    let ws = app
        .register_workspace("code", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    let dept = app
        .upsert_department(UpsertDepartmentRequest {
            id: None,
            name: "Eng".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    // Create unified method with initial role_overrides and gates, then partially update without dropping them.
    let steps = json!([{ "id": "step_1", "title": "Execute", "owner_role": "coder" }]);
    let method = app
        .upsert_unified_method(crate::dto::UpsertUnifiedMethodRequest {
            id: Some("method_cascade".into()),
            scope: "code".into(),
            title: "Cascade Method".into(),
            summary: Some("Initial summary".into()),
            steps_json: steps.clone(),
            gates_json: Some(json!([])),
            role_overrides: Some(json!([{ "role_id": "coder", "pool_endpoint_id": "ep_method" }])),
            clear_role_overrides: None,
        })
        .await
        .unwrap();
    assert_eq!(method.id, "method_cascade");

    // Partial update omits role_overrides and gates_json -> both must be preserved!
    app.upsert_unified_method(crate::dto::UpsertUnifiedMethodRequest {
        id: Some("method_cascade".into()),
        scope: "code".into(),
        title: "Cascade Method Updated".into(),
        steps_json: steps,
        ..Default::default()
    })
    .await
    .unwrap();
    let def_json: serde_json::Value = app
        .db()
        .with_conn(|conn| {
            let raw: String = conn.query_row(
                "SELECT method_json FROM sop_methods WHERE id = 'method_cascade'",
                [],
                |r| r.get(0),
            )?;
            Ok(serde_json::from_str(&raw).unwrap())
        })
        .unwrap();
    assert_eq!(def_json["summary"], json!("Initial summary"));
    assert_eq!(
        def_json["role_overrides"][0]["pool_endpoint_id"],
        json!("ep_method")
    );

    // Seed a sop_methods row with method-layer usagePriority/pinnedPoolId so config_resolver
    // reads the Method layer directly without mutating an existing immutable version row.
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO sop_methods (id, studio_id, title, version, method_json, gates_json, updated_at_ms)
                 VALUES ('method_cascade_policy', 'code', 'Policy Method', 1, ?1, '[]', 100)",
                os_db::rusqlite::params![
                    json!({
                        "usagePriority": { "mode": "pinned", "pool_id": "pool_method" },
                        "pinnedPoolId": "pool_method"
                    })
                    .to_string()
                ],
            )?;
            Ok(())
        })
        .unwrap();

    let emp = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some("emp_method".into()),
            department_id: dept.id,
            name: "Method Emp".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "coder".into(),
            method_id: Some("method_cascade_policy".into()),
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws.id.clone()),
            view_kind: EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    // Thread without explicit usage_priority/pin inherits Method layer.
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Method Inherit".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_method".into(),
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

    let resolved = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &thr.thread_id,
    )
    .unwrap();
    assert_eq!(resolved.context.usage_priority_source, "method");
    assert_eq!(resolved.context.pinned_account_source, "method");
    match &resolved.track {
        ExecutionTrack::Native { pool_id, .. } => assert_eq!(pool_id, "pool_method"),
        other => panic!("expected Native track pinned to pool_method, got {other:?}"),
    }

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

use super::*;

#[tokio::test]
async fn create_thread_derives_role_from_employee_and_rejects_mismatch() {
    let data = temp_dir("emp-role-bind-data");
    let ws_root = temp_dir("emp-role-bind-ws");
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
    let emp = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some("emp_reviewer".into()),
            department_id: dept.id,
            name: "Reviewer".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "reviewer".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws.id.clone()),
            view_kind: EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    // Conflicting non-empty caller role_id is rejected with Unauthorized.
    let err = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Mismatch".into(),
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
        .unwrap_err();
    assert!(matches!(err, AppError::Unauthorized(_)));

    // Empty caller role_id derives the persisted employee role_id and persists initial overrides.
    let created = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: String::new(),
            title: "Derived".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: Some(emp.id.clone()),
            combo_hub_id: None,
            usage_priority: Some(UsagePriority::Pinned {
                pool_id: "api".into(),
            }),
            usage_priority_explicit: Some(true),
            pinned_pool_id: Some("api".into()),
        })
        .await
        .unwrap();
    let row = app.db().thread(&created.thread_id).unwrap().unwrap();
    assert_eq!(row.role_id, "reviewer");
    assert_eq!(row.pinned_pool_id.as_deref(), Some("api"));
    assert!(row.usage_priority_explicit);

    // Unallowlisted write tool on reviewer fails closed cleanly.
    let call_err = app
        .studio_call_tool(
            "code",
            StudioSessionCtx {
                studio_id: "code".into(),
                workspace_id: ws.id,
                root_path: ws_root.clone(),
                thread_id: created.thread_id,
                role_id: "reviewer".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "c_write".into(),
                name: "code_write".into(),
                arguments: json!({ "path": "a.txt", "content": "hi" }),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(call_err, AppError::Unauthorized(_)));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn studio_call_tool_fails_closed_for_unknown_role_even_on_read_tools() {
    let data = temp_dir("unknown-role-data");
    let ws_root = temp_dir("unknown-role-ws");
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
        .register_workspace("video", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "unregistered_custom_role".into(),
            title: "Fail closed".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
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

    let err = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: ws.id,
                root_path: ws_root.clone(),
                thread_id: thr.thread_id,
                role_id: "unregistered_custom_role".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "c_read".into(),
                name: "vw_drivers_list".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Unauthorized(_)));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn upsert_employee_role_change_rejects_active_and_updates_idle_threads() {
    let data = temp_dir("emp-role-change-data");
    let ws_root = temp_dir("emp-role-change-ws");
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
        .register_workspace("video", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    let dept = app
        .upsert_department(UpsertDepartmentRequest {
            id: None,
            name: "Video".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let emp = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some("emp_mutable".into()),
            department_id: dept.id.clone(),
            name: "Mutable Bot".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "director".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws.id.clone()),
            view_kind: EmployeeViewKind::from("video"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Role Sync".into(),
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

    // Active running thread blocks role change with Conflict.
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET status = 'running' WHERE id = ?1",
                [&thr.thread_id],
            )?;
            Ok(())
        })
        .unwrap();
    let conflict = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some(emp.id.clone()),
            department_id: dept.id.clone(),
            name: "Mutable Bot".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "reviewer".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws.id.clone()),
            view_kind: EmployeeViewKind::from("video"),
            sort_order: Some(0),
        })
        .await
        .unwrap_err();
    assert!(matches!(conflict, AppError::Conflict(_)));

    // Returning thread to idle allows role change and updates threads.role_id + tool permissions.
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET status = 'idle' WHERE id = ?1",
                [&thr.thread_id],
            )?;
            Ok(())
        })
        .unwrap();
    let updated_emp = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some(emp.id.clone()),
            department_id: dept.id,
            name: "Mutable Bot".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "reviewer".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws.id.clone()),
            view_kind: EmployeeViewKind::from("video"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    assert_eq!(updated_emp.role_id, "reviewer");
    let row = app.db().thread(&thr.thread_id).unwrap().unwrap();
    assert_eq!(row.role_id, "reviewer");

    let denied = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: ws.id,
                root_path: ws_root.clone(),
                thread_id: thr.thread_id,
                role_id: "reviewer".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "w1".into(),
                name: "vw_node_write".into(),
                arguments: json!({ "path": "x.json", "text": "{}" }),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(denied, AppError::Unauthorized(_)));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn upsert_employee_holds_thread_lock_across_commit_and_cache_sync() {
    use std::collections::VecDeque;

    #[derive(Default)]
    struct CaptureTransport {
        requests: Mutex<Vec<(String, serde_json::Value)>>,
    }

    struct OkBody(VecDeque<Vec<u8>>);

    #[async_trait]
    impl WireBody for OkBody {
        async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
            Ok(self.0.pop_front())
        }
    }

    #[async_trait]
    impl WireTransport for CaptureTransport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.requests
                .lock()
                .unwrap()
                .push((request.url, request.body));
            Ok(Box::new(OkBody(VecDeque::from(vec![
                b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                    .to_vec(),
            ]))))
        }
    }

    let data = temp_dir("upsert-lock-race-data");
    let ws_root = temp_dir("upsert-lock-race-ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let transport = Arc::new(CaptureTransport::default());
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
        id: "ep_1".into(),
        pool_id: "pool_1".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://p1.example.invalid".into(),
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
    let emp = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some("emp_lock_race".into()),
            department_id: dept.id.clone(),
            name: "Coder".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "coder".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws.id.clone()),
            view_kind: EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id,
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Lock Order".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_1".into(),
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

    // Warm the runtime cache with the old `coder` role.
    app.runtime().cancel(&thr.thread_id).await.unwrap();
    assert!(app.runtime().is_thread_cached(&thr.thread_id));

    let (gate, mut ctrl) = crate::TestPauseGate::pair();
    *app.post_commit_pause.lock().unwrap() = Some(gate);

    let app_upsert = app.clone();
    let emp_id = emp.id.clone();
    let dept_id = dept.id.clone();
    let ws_id = app
        .db()
        .thread(&thr.thread_id)
        .unwrap()
        .unwrap()
        .workspace_id;
    let upsert_handle = tokio::spawn(async move {
        app_upsert
            .upsert_employee(UpsertEmployeeRequest {
                id: Some(emp_id),
                department_id: dept_id,
                name: "Coder".into(),
                persona_prompt: String::new(),
                avatar_kind: "orb".into(),
                role_id: "reviewer".into(),
                method_id: None,
                combo_hub_id: None,
                model_hub: None,
                workspace_id: Some(ws_id),
                view_kind: EmployeeViewKind::from("code"),
                sort_order: Some(0),
            })
            .await
    });

    ctrl.wait_entered().await;
    // DB commit already happened, but cache sync has not run yet and the thread lock is still held.
    assert_eq!(
        app.db().thread(&thr.thread_id).unwrap().unwrap().role_id,
        "reviewer"
    );

    let mut rx = app.runtime().subscribe();
    let app_send = app.clone();
    let tid_send = thr.thread_id.clone();
    let send_ready = Arc::new(tokio::sync::Barrier::new(2));
    let send_ready_bg = send_ready.clone();
    let mut send_handle = tokio::spawn(async move {
        send_ready_bg.wait().await;
        app_send
            .send_turn(
                &tid_send,
                TurnInput {
                    text: "check tools".into(),
                    image_paths: vec![],
                    focus_json: None,
                },
            )
            .await
    });

    send_ready.wait().await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), &mut send_handle)
            .await
            .is_err(),
        "send_turn must block on thread_config_lock until cache sync completes"
    );
    assert!(
        transport.requests.lock().unwrap().is_empty(),
        "send_turn must not dispatch with stale cached role between DB commit and cache sync"
    );

    ctrl.release();
    upsert_handle.await.unwrap().unwrap();
    let sent = send_handle.await.unwrap().unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let os_runtime::RuntimeEvent::TurnCompleted {
                turn_id, status, ..
            } = rx.recv().await.unwrap()
                && turn_id == sent.turn_id
            {
                assert_eq!(
                    status,
                    TurnFinishStatus::Completed,
                    "turn failed: {:?}, db_track: {:?}",
                    app.runtime().turn_error(&thr.thread_id, &sent.turn_id),
                    app.db().thread(&thr.thread_id).unwrap().unwrap().track_json
                );
                break;
            }
        }
    })
    .await
    .unwrap();

    {
        let reqs = transport.requests.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        let tool_names: Vec<&str> = reqs[0]
            .1
            .get("tools")
            .and_then(|v| v.as_array())
            .unwrap()
            .iter()
            .filter_map(|item| item.pointer("/function/name").and_then(|n| n.as_str()))
            .collect();
        assert!(
            !tool_names.contains(&"code_write"),
            "synced reviewer role must not expose coder write tool: {tool_names:?}"
        );
        assert!(tool_names.contains(&"code_read"));
    }

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

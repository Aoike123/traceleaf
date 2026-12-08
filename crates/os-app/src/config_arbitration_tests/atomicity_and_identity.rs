use super::*;

#[tokio::test]
async fn create_thread_atomically_rejects_concurrent_employee_or_hub_mutation_before_insert() {
    let data = temp_dir("create-thread-atomic-data");
    let ws_root = temp_dir("create-thread-atomic-ws");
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
            id: Some("emp_toctou".into()),
            department_id: dept.id.clone(),
            name: "Worker".into(),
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
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: Some("hub_toctou".into()),
            name: "Transient Hub".into(),
            description: String::new(),
            primary_track: None,
            step_assignments: vec![],
            param_priority: ParamPriority::Role,
        })
        .await
        .unwrap();

    // Case 1: employee role changes between preflight and INSERT INTO threads.
    let (gate_role, mut ctrl_role) = crate::TestPauseGate::pair();
    *app.pre_create_thread_pause.lock().unwrap() = Some(gate_role);
    let app_create = app.clone();
    let ws_id = ws.id.clone();
    let emp_id = emp.id.clone();
    let create_handle = tokio::spawn(async move {
        app_create
            .create_thread(CreateThreadSpec {
                workspace_id: ws_id,
                studio_id: "code".into(),
                role_id: String::new(),
                title: "Race Role".into(),
                track: ExecutionTrack::Native {
                    pool_id: "api".into(),
                    model: "gpt-5.4".into(),
                    reasoning_effort: None,
                },
                parent_thread_id: None,
                employee_id: Some(emp_id),
                combo_hub_id: None,
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
    });
    ctrl_role.wait_entered().await;
    app.upsert_employee(UpsertEmployeeRequest {
        id: Some(emp.id.clone()),
        department_id: dept.id.clone(),
        name: "Worker".into(),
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
    ctrl_role.release();
    let role_err = create_handle.await.unwrap().unwrap_err();
    assert!(
        role_err.is_conflict(),
        "expected Conflict when employee role changed before INSERT, got: {role_err:?}"
    );

    // Case 2: combo_hub is deleted between preflight and INSERT INTO threads.
    let (gate_hub, mut ctrl_hub) = crate::TestPauseGate::pair();
    *app.pre_create_thread_pause.lock().unwrap() = Some(gate_hub);
    let app_create_hub = app.clone();
    let ws_id = ws.id.clone();
    let emp_id = emp.id.clone();
    let hub_id = hub.id.clone();
    let create_hub_handle = tokio::spawn(async move {
        app_create_hub
            .create_thread(CreateThreadSpec {
                workspace_id: ws_id,
                studio_id: "code".into(),
                role_id: "reviewer".into(),
                title: "Race Hub".into(),
                track: ExecutionTrack::Native {
                    pool_id: "api".into(),
                    model: "gpt-5.4".into(),
                    reasoning_effort: None,
                },
                parent_thread_id: None,
                employee_id: Some(emp_id),
                combo_hub_id: Some(hub_id),
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
    });
    ctrl_hub.wait_entered().await;
    app.delete_combo_hub(&hub.id).await.unwrap();
    ctrl_hub.release();
    let hub_err = create_hub_handle.await.unwrap().unwrap_err();
    assert!(
        hub_err.is_conflict(),
        "expected Conflict when combo_hub was deleted before INSERT, got: {hub_err:?}"
    );

    let count: i64 = app
        .db()
        .with_conn(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(count, 0, "no threads may be committed on atomic rejection");

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn employee_identity_change_rejects_active_thread_and_migrates_idle_atomically() {
    let data = temp_dir("emp-identity-lock-data");
    let ws_a_root = temp_dir("emp-identity-ws-a");
    let ws_b_root = temp_dir("emp-identity-ws-b");
    std::fs::create_dir_all(&ws_a_root).unwrap();
    std::fs::create_dir_all(&ws_b_root).unwrap();
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws_a = app
        .register_workspace("code", &ws_a_root.to_string_lossy(), None)
        .await
        .unwrap();
    let ws_b = app
        .register_workspace("code", &ws_b_root.to_string_lossy(), None)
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
            id: Some("emp_id".into()),
            department_id: dept.id.clone(),
            name: "Ident".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "coder".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws_a.id.clone()),
            view_kind: EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws_a.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Employee Thread".into(),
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

    // Mark the thread busy via status='running': workspace_id/role_id change must fail with Conflict.
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET status = 'running' WHERE id = ?1",
                os_db::rusqlite::params![thread.thread_id],
            )?;
            Ok(())
        })
        .unwrap();

    let conflict_err = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some(emp.id.clone()),
            department_id: dept.id.clone(),
            name: "Ident".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "reviewer".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws_b.id.clone()),
            view_kind: EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap_err();
    assert!(matches!(conflict_err, AppError::Conflict(_)));

    // Reset thread to idle -> migration of role_id + workspace_id succeeds atomically on employee & thread.
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET status = 'idle' WHERE id = ?1",
                os_db::rusqlite::params![thread.thread_id],
            )?;
            Ok(())
        })
        .unwrap();

    let migrated = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some(emp.id.clone()),
            department_id: dept.id.clone(),
            name: "Ident".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "reviewer".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws_b.id.clone()),
            view_kind: EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    assert_eq!(migrated.role_id, "reviewer");
    assert_eq!(migrated.workspace_id.as_deref(), Some(ws_b.id.as_str()));

    let row = app.db().thread(&thread.thread_id).unwrap().unwrap();
    assert_eq!(row.role_id, "reviewer");
    assert_eq!(row.workspace_id, ws_b.id);

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_a_root);
    let _ = std::fs::remove_dir_all(&ws_b_root);
}

use super::*;

#[tokio::test]
async fn org_service_supports_custom_employee_role_and_thread_combo_hub_hot_switch() {
    let data = temp_dir("org-svc");
    let ws_root = temp_dir("org-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_org", "thr_org", &ws_root);

    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "QA Ops".into(),
            description: "Verification".into(),
            sort_order: Some(5),
        })
        .await
        .unwrap();

    let emp = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: None,
            department_id: dept.id.clone(),
            name: "QA Specialist".into(),
            persona_prompt: "Check builds".into(),
            avatar_kind: "orb".into(),
            role_id: "qa_specialist".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some("ws_org".into()),
            view_kind: crate::dto::EmployeeViewKind::from("video"),
            sort_order: Some(1),
        })
        .await
        .unwrap();

    // Custom employee role resolves without NotFound.
    let resolved = app
        .resolve_role_binding(crate::dto::ResolveRoleRequest {
            role_id: "qa_specialist".into(),
            workspace_id: Some("ws_org".into()),
            account_id: None,
            method_id: None,
            method: None,
            scopes: vec![],
            run_override: None,
        })
        .await
        .unwrap();
    assert_eq!(resolved.binding.profile.role_id, "qa_specialist");

    // Hub with `primary_track: None` preserves thread's existing track while persisting combo_hub_id + usage_priority.
    let custom_hub = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: None,
            name: "No Track Hub".into(),
            description: "Slot-only".into(),
            primary_track: None,
            step_assignments: vec![],
            param_priority: crate::dto::ParamPriority::Role,
        })
        .await
        .unwrap();

    // Unowned thread from a mismatched role cannot persist defaults onto an unrelated employee;
    // a thread owned by the QA specialist persists combo_hub_id + usage_priority cleanly.
    assert!(matches!(
        app.switch_thread_combo_hub(
            "thr_org",
            Some(&custom_hub.id),
            Some(&emp.id),
            Some(crate::dto::UsagePriority::Pinned {
                pool_id: "api".into(),
            }),
            Some("api"),
        )
        .await,
        Err(AppError::InvalidArgument(_))
    ));
    let emp_thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: "ws_org".into(),
            studio_id: "video".into(),
            role_id: "qa_specialist".into(),
            title: "QA Thread".into(),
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

    let updated = app
        .switch_thread_combo_hub(
            &emp_thr.thread_id,
            Some(&custom_hub.id),
            Some(&emp.id),
            Some(crate::dto::UsagePriority::Pinned {
                pool_id: "api".into(),
            }),
            Some("api"),
        )
        .await
        .unwrap();
    assert_eq!(
        updated.combo_hub_id.as_deref(),
        Some(custom_hub.id.as_str())
    );
    assert_eq!(updated.pinned_pool_id.as_deref(), Some("api"));
    assert_eq!(
        updated.track,
        ExecutionTrack::Native {
            pool_id: "api".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }
    );

    let reloaded_emp = app
        .list_employees(Some(&dept.id))
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.id == emp.id)
        .unwrap();
    assert_eq!(
        reloaded_emp.combo_hub_id.as_deref(),
        Some(custom_hub.id.as_str())
    );
    assert_eq!(
        reloaded_emp.model_hub.usage_priority,
        crate::dto::UsagePriority::Pinned {
            pool_id: "api".into()
        }
    );

    app.delete_combo_hub(&custom_hub.id).await.unwrap();
    app.delete_employee(&emp.id).await.unwrap();
    app.delete_department(&dept.id).await.unwrap();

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

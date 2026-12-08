use super::*;

#[tokio::test]
async fn studio_call_tool_validates_schema_and_isolates_leases_per_workspace() {
    let data = temp_dir("leases");
    let ws1_root = temp_dir("ws1");
    let ws2_root = temp_dir("ws2");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_1", "thr_1", &ws1_root);
    register_workspace_and_thread(&app, "ws_1", "thr_1b", &ws1_root);
    register_workspace_and_thread(&app, "ws_2", "thr_2", &ws2_root);

    // Invalid schema arguments must fail with InvalidArgument before execution.
    let bad_call = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: "ws_1".into(),
                root_path: ws1_root.clone(),
                thread_id: "thr_1".into(),
                role_id: "director".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "c1".into(),
                name: "vw_node_write".into(),
                arguments: json!({
                    "path": "scene.json",
                    "text": "{}",
                    "unexpected_extra": true
                }),
            },
        )
        .await;
    assert!(matches!(bad_call, Err(AppError::InvalidArgument(_))));

    // Lease on ws_1 does not block the same relative path on ws_2, but blocks another thread in ws_1.
    app.studio_leases
        .acquire("video:file:notes.txt", "thr_1", "video", 30_000)
        .await
        .unwrap();
    assert!(
        app.studio_leases
            .acquire("video:file:notes.txt", "thr_2", "video", 30_000)
            .await
            .is_ok()
    );
    assert!(
        app.studio_leases
            .acquire("video:file:./notes.txt", "thr_1b", "video", 30_000)
            .await
            .is_err()
    );
    let shared = app
        .studio_leases
        .acquire("video:legacy-imports", "thr_1", "video", 30_000)
        .await
        .unwrap();
    assert_eq!(shared.lease_key, "video:legacy-imports");
    assert!(matches!(
        app.studio_leases
            .acquire("video:legacy-imports", "thr_2", "video", 30_000)
            .await,
        Err(os_core::OsError::Conflict(_))
    ));

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws1_root);
    let _ = std::fs::remove_dir_all(&ws2_root);
}

#[tokio::test]
async fn resolve_attention_item_activates_sop_and_wakes_outbox() {
    let app = MeridianApp::in_memory().unwrap();
    let ws_root = temp_dir("sop-ws");
    register_workspace_and_thread(&app, "ws_sop", "thr_sop", &ws_root);

    // Seed SOP method v1 and canary v2 directly so approve can publish v2.
    let def_v1 = json!({
        "id": "sop_test",
        "scope": "video",
        "title": "Test SOP",
        "version": 1,
        "steps": [{ "id": "s1", "title": "Step 1", "owner_role": "director", "expected_outputs": [] }],
        "gates": []
    });
    os_governance::publish_method_version(app.db(), &def_v1, "v1", "test").unwrap();

    let def_v2 = json!({
        "id": "sop_test",
        "scope": "video",
        "title": "Test SOP v2",
        "version": 2,
        "steps": [{ "id": "s1", "title": "Step 1", "owner_role": "director", "expected_outputs": [] }],
        "gates": []
    });
    os_governance::publish_method_version(app.db(), &def_v2, "v2", "test").unwrap();
    let _ = app.take_attention_updates().await.unwrap();

    let wakeup = app.db().subscribe_attention_wakeup();
    let notified = wakeup.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    app.attention_queue()
        .enqueue(AttentionItem {
            id: "att_sop".into(),
            studio_id: "video".into(),
            workspace_id: "ws_sop".into(),
            thread_id: Some("thr_sop".into()),
            kind: AttentionKind::Approval,
            priority: 10,
            summary: "Rollback SOP to v1".into(),
            payload_json: json!({
                "gate": "sop",
                "action": "rollback",
                "method_id": "sop_test",
                "version": 1
            }),
            status: "pending".into(),
            created_at_ms: 10,
        })
        .await
        .unwrap();

    let resolved = app
        .resolve_attention_item("att_sop", json!({"approved": true}))
        .await
        .unwrap();
    assert_eq!(resolved.status, "resolved");
    notified.await;

    let head = app.db().sop_method("sop_test").unwrap().unwrap();
    assert_eq!(head.version, 3);
    assert_eq!(head.title, "Test SOP");
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn canary_approval_and_atomic_trial_quota_enforce_limits() {
    let ws_root = temp_dir("canary-ws");
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws_canary", "thr_canary", &ws_root);

    let def_v1 = json!({
        "id": "sop_canary",
        "scope": "video",
        "title": "Canary SOP",
        "version": 1,
        "steps": [{ "id": "s1", "title": "Step 1", "owner_role": "director", "expected_outputs": [] }],
        "gates": []
    });
    os_governance::publish_method_version(app.db(), &def_v1, "v1", "test").unwrap();

    let mut def_v2 = def_v1.clone();
    def_v2["version"] = json!(2);
    def_v2["title"] = json!("Canary SOP v2");
    app.db()
        .insert_sop_method_version(&os_db::SopMethodVersion {
            version_id: "sop_canary:v2".into(),
            method_id: "sop_canary".into(),
            version_num: 2,
            definition_json: def_v2.to_string(),
            changelog: "candidate v2".into(),
            canary_state: "draft".into(),
            created_by: "test".into(),
            created_at: 2,
        })
        .unwrap();

    let req_item = app
        .request_method_change("sop_canary", RolloutAction::Canary, 2)
        .await
        .unwrap();
    let approved = app
        .resolve_attention_item(&req_item.id, json!({ "approved": true }))
        .await
        .unwrap();
    assert_eq!(approved.status, "resolved");

    let head = app.db().sop_method("sop_canary").unwrap().unwrap();
    assert_eq!(head.version, 1);
    let draft_snap = app
        .db()
        .sop_method_version("sop_canary", 2)
        .unwrap()
        .unwrap();
    assert_eq!(draft_snap.canary_state, "draft");
    let snap = app
        .db()
        .sop_method_version("sop_canary", 3)
        .unwrap()
        .unwrap();
    assert_eq!(snap.canary_state, "canary");

    let limit = os_scheduler::CanaryPolicy::default().min_trial_runs as usize;
    let mut handles = Vec::new();
    for i in 0..=limit {
        let app_clone = app.clone();
        handles.push(tokio::spawn(async move {
            app_clone
                .launch_playbook_run(PlaybookLaunchRequest {
                    workspace_id: "ws_canary".into(),
                    worktree_id: format!("wt_{i}"),
                    method_id: "sop_canary".into(),
                    version: 3,
                    instruction: format!("trial {i}"),
                    scope: None,
                })
                .await
        }));
    }
    let mut successes = 0usize;
    let mut conflicts = 0usize;
    for handle in handles {
        match handle.await.unwrap() {
            Ok(_) => successes += 1,
            Err(AppError::Conflict(_)) => conflicts += 1,
            Err(other) => panic!("unexpected launch error: {other}"),
        }
    }
    assert_eq!(successes, limit);
    assert_eq!(conflicts, 1);
    assert_eq!(
        app.db().count_playbook_trial_runs("sop_canary", 3).unwrap(),
        i64::try_from(limit).unwrap()
    );

    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn vw_probe_qa_metrics_rejects_root_override_and_cancel_requires_registered_thread() {
    let data = temp_dir("probe-data");
    let ws_root = temp_dir("probe-ws");
    let other_root = temp_dir("probe-other");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_probe", "thr_probe", &ws_root);

    let probe = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: "ws_probe".into(),
                root_path: ws_root.clone(),
                thread_id: "thr_probe".into(),
                role_id: "director".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "p1".into(),
                name: "vw_probe_qa_metrics".into(),
                arguments: json!({
                    "media_path": "clip.mp4",
                    "root_path": other_root.to_string_lossy()
                }),
            },
        )
        .await
        .unwrap();
    assert!(!probe.ok);

    let unreg_cancel = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: "ws_probe".into(),
                root_path: ws_root.clone(),
                thread_id: "unregistered-thread".into(),
                role_id: "reader".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "c_unreg".into(),
                name: "vw_export_cancel".into(),
                arguments: json!({ "job_id": "missing" }),
            },
        )
        .await;
    assert!(matches!(unreg_cancel, Err(AppError::NotFound(_))));

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
    let _ = std::fs::remove_dir_all(&other_root);
}

#[tokio::test]
async fn phase2_binding_respects_scope_and_legacy_step_names() {
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    app.db()
        .save_sop_method(&os_db::SopMethod {
            id: "legacy".into(),
            studio_id: "general".into(),
            title: "Legacy".into(),
            version: 7,
            method_json: json!({"steps": ["outline", "produce"]}).to_string(),
            gates_json: "[]".into(),
            updated_at_ms: 1,
        })
        .unwrap();
    let bound = app
        .bind_project_method("ws", Some("legacy".into()))
        .await
        .unwrap();
    assert_eq!(bound.active_phase.as_deref(), Some("outline"));
    assert!(matches!(
        app.bind_project_method("ws", Some("code-crud-feature-v1".into()))
            .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert_eq!(
        app.get_project_method_binding("ws")
            .await
            .unwrap()
            .method_version,
        Some(7)
    );
    let saved = app
        .upsert_unified_method(crate::dto::UpsertUnifiedMethodRequest {
            id: Some("legacy".into()),
            title: "Edited".into(),
            scope: "general".into(),
            summary: None,
            steps_json: json!([{"id":"start","title":"Start","owner_role":"director"}]),
            gates_json: None,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(saved.active_version, 8);
    assert_eq!(saved.versions[0]["steps"][0]["id"], "outline");
}

#[tokio::test]
async fn playbooks_seed_run_propagates_non_conflict_database_errors() {
    let app = MeridianApp::in_memory().unwrap();
    let root = temp_dir("playbook-db-err");
    app.register_workspace("video", root.to_str().unwrap(), None)
        .await
        .unwrap();
    let ws_id = app.get_bootstrap_state().await.unwrap().workspaces[0]
        .id
        .clone();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws_id.clone(),
            studio_id: "video".into(),
            role_id: "pb_test_role".into(),
            title: "Calendar seed".into(),
            employee_id: None,
            parent_thread_id: None,
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    app.db()
        .save_role_profile(&os_db::RoleProfile {
            profile_id: "pb_test_role_budget".into(),
            role_id: "pb_test_role".into(),
            tier: "budget".into(),
            name: "PB Test Budget".into(),
            pool_endpoint_id: None,
            model: None,
            reasoning_effort: None,
            daily_token_cap: None,
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();

    app.db()
        .insert_account(&os_db::Account {
            account_id: "acct_pb".into(),
            name: "Acct".into(),
            platform: "video".into(),
            workspace_id: Some(ws_id.clone()),
            profile_tier: Some("budget".into()),
            daily_budget_usd: 10.0,
            monthly_budget_usd: 100.0,
            spent_today_usd: 0.0,
            spent_month_usd: 0.0,
            circuit_broken: false,
            circuit_reason: None,
            status: "active".into(),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();

    let tid = thr.thread_id.clone();
    let ws_for_db = ws_id.clone();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO sop_methods (id, studio_id, title, version, method_json, gates_json, updated_at_ms)
                 VALUES ('sop_pb', 'video', 'SOP', 1, '{\"steps\":[{\"id\":\"s1\",\"title\":\"S1\",\"owner_role\":\"pb_test_role\"}]}', '[]', 1)",
                [],
            )?;
            tx.execute(
                "INSERT INTO workflows (workspace_id, studio_id, method_id, method_version, active_phase, high_water_phase, state_json, updated_at_ms)
                 VALUES (?1, 'video', 'sop_pb', 1, 's1', 's1', '{\"version\":1}', 1)",
                [&ws_for_db],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    app.db()
        .save_content_slot(&os_db::ContentCalendarSlot {
            slot_id: "slot_pb".into(),
            account_id: "acct_pb".into(),
            method_id: Some("sop_pb".into()),
            title: "Slot".into(),
            scheduled_for: 1000,
            status: "scheduled".into(),
            thread_id: Some(tid),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
    app.db()
        .write_async(|tx| {
            tx.execute_batch(
                "CREATE TRIGGER fail_playbook_insert BEFORE INSERT ON playbook_runs
                 BEGIN
                     SELECT RAISE(ABORT, 'injected playbook insert failure');
                 END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let err = app
        .set_run_tier(&thr.thread_id, "pb_test_role", Some("budget".into()))
        .await
        .expect_err("non-conflict DB failure during calendar run seeding must propagate");
    assert!(
        err.is_database() && err.to_string().contains("injected playbook insert failure"),
        "expected database error with injected message, got {err:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

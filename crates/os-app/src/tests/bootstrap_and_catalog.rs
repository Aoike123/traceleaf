use super::*;

#[tokio::test]
async fn bootstrap_reports_corrupt_thread_track() {
    let root = temp_dir("corrupt-track");
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "thread", &root);
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET track_json = '{}' WHERE id = 'thread'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        app.get_bootstrap_state().await,
        Err(AppError::Runtime(message)) if message.contains("corrupt thread track_json")
    ));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn phase2_workshop_method_crud_project_binding_and_guardrails_are_isolated() {
    use crate::dto::{BrowserPolicy, SubagentPolicy, UpsertUnifiedMethodRequest};

    let ws_root = temp_dir("phase2-workshop-ws");
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws_workshop", "thr_workshop", &ws_root);

    let initial_binding = app.get_project_method_binding("ws_workshop").await.unwrap();
    assert!(initial_binding.method_id.is_none());

    let created = app
        .upsert_unified_method(UpsertUnifiedMethodRequest {
            id: Some("custom-docu-v1".into()),
            scope: "video".into(),
            title: "知识口播标准流程".into(),
            summary: Some("面向口播短片的四阶段生产法".into()),
            steps_json: json!([
                { "id": "brief", "title": "选题提纲", "owner_role": "researcher", "expected_outputs": ["brief"] },
                { "id": "cut", "title": "精剪成片", "owner_role": "director", "expected_outputs": ["video"] }
            ]),
            gates_json: Some(json!([
                { "after_step": "cut", "programmatic_checks": ["audio_sync"], "human_confirm": true }
            ])),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(created.id, "custom-docu-v1");
    assert_eq!(created.active_version, 1);

    let bound = app
        .bind_project_method("ws_workshop", Some(created.id.clone()))
        .await
        .unwrap();
    assert_eq!(bound.method_id.as_deref(), Some("custom-docu-v1"));
    assert_eq!(bound.active_phase.as_deref(), Some("brief"));

    let unbound = app.bind_project_method("ws_workshop", None).await.unwrap();
    assert!(unbound.method_id.is_none());

    app.delete_unified_method(&created.id).await.unwrap();
    let remaining = app.list_unified_methods().await.unwrap();
    assert!(!remaining.iter().any(|m| m.id == created.id));

    let mut guardrails = app.get_execution_guardrails().await.unwrap();
    assert_eq!(guardrails.browser_policy, BrowserPolicy::OnDemand);
    assert_eq!(guardrails.subagent_policy, SubagentPolicy::Auto);
    guardrails.browser_policy = BrowserPolicy::Always;
    guardrails.timeout_seconds = 900;
    guardrails.codex_network_access = false;
    let updated = app.update_execution_guardrails(guardrails).await.unwrap();
    assert_eq!(updated.browser_policy, BrowserPolicy::Always);
    assert_eq!(updated.timeout_seconds, 900);
    assert!(!updated.codex_network_access);

    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn phase2_workshop_publish_serializes_versions_and_rolls_back_a_failed_restore() {
    let app = MeridianApp::in_memory().unwrap();
    let id = "workshop-history";
    let save = |title: &str| crate::dto::UpsertUnifiedMethodRequest {
        id: Some(id.into()),
        title: title.into(),
        scope: "general".into(),
        summary: None,
        steps_json: json!([{"step_id":"plan","title":"Plan","owner_role":"director"}]),
        gates_json: None,
        ..Default::default()
    };
    let original = app.upsert_unified_method(save("first")).await.unwrap();
    let mut candidate = original.versions[0].clone();
    candidate["version"] = json!(2);
    app.db()
        .insert_sop_method_version(&os_db::SopMethodVersion {
            version_id: format!("{id}:v2"),
            method_id: id.into(),
            version_num: 2,
            definition_json: candidate.to_string(),
            changelog: "candidate".into(),
            canary_state: "draft".into(),
            created_by: "test".into(),
            created_at: 1,
        })
        .unwrap();
    app.delete_unified_method(id).await.unwrap();
    app.db()
        .with_conn(|conn| {
            conn.execute_batch(
                "CREATE TEMP TRIGGER fail_workshop_snapshot BEFORE INSERT ON sop_method_versions
                            BEGIN SELECT RAISE(ABORT, 'snapshot write failure'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    assert!(app.upsert_unified_method(save("failed")).await.is_err());
    assert!(
        !app.list_unified_methods()
            .await
            .unwrap()
            .iter()
            .any(|m| m.id == id)
    );
    assert_eq!(app.db().sop_method(id).unwrap().unwrap().version, 1);
    app.db()
        .with_conn(|conn| Ok(conn.execute_batch("DROP TRIGGER fail_workshop_snapshot")?))
        .unwrap();

    let (left, right) = tokio::join!(
        app.upsert_unified_method(save("left")),
        app.upsert_unified_method(save("right"))
    );
    let (left, right) = (left.unwrap(), right.unwrap());
    assert_eq!((&*left.title, &*right.title), ("left", "right"));
    let mut versions = [left.active_version, right.active_version];
    versions.sort();
    assert_eq!(versions, [3, 4]);
    for saved in [left, right] {
        assert_eq!(saved.versions.last().unwrap()["title"], saved.title);
        assert_eq!(
            saved.versions.last().unwrap()["version"],
            saved.active_version
        );
    }
    assert_eq!(app.db().list_sop_method_versions(id).unwrap().len(), 4);
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    let bound = app
        .bind_project_method("ws", Some(id.into()))
        .await
        .unwrap();
    assert_eq!(bound.active_phase.as_deref(), Some("plan"));
    assert_eq!(bound.method_version, Some(4));
    let run = || PlaybookLaunchRequest {
        workspace_id: "ws".into(),
        worktree_id: "worktree".into(),
        method_id: id.into(),
        version: 4,
        instruction: "review".into(),
        scope: None,
    };
    assert_eq!(
        app.launch_playbook_run(run()).await.unwrap().step_id,
        "plan"
    );
    app.delete_unified_method(id).await.unwrap();
    assert!(app.launch_playbook_run(run()).await.is_err());
    assert!(
        app.request_method_change(id, RolloutAction::Rollback, 1)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn meridian_app_shutdown_and_media_inbox_thread_bootstrap_integration() {
    use os_pool::EndpointOutcome;

    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws_int", "thr_int", std::path::Path::new("."));

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_media_int".into(),
        pool_id: "pool_media_drivers".into(),
        endpoint_kind: EndpointKind::MediaDriver {
            driver_id: "remotion".into(),
            base_url: None,
        },
        credential_ref: String::new(),
        models: vec![],
        weight: Some(1),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();

    // Trigger an untracked ambiguous media job alert: os-pool records thread_id = NULL without synthesizing a 'ceo' thread.
    app.pool_router().report(
        "ep_media_int",
        EndpointOutcome::Ambiguous {
            job_id: "media_untracked_1".into(),
            detail: "timeout".into(),
        },
    );

    let boot = app.get_bootstrap_state().await.unwrap();
    assert!(
        !boot
            .threads
            .iter()
            .any(|t| t.id.starts_with("os-pool:media-inbox:") || t.role_id == "ceo"),
        "threadless media alert must not synthesize any media-inbox or ceo thread"
    );
    let pending = app.list_attention_queue(Some(false)).await.unwrap();
    let media_alert = pending
        .iter()
        .find(|item| item.kind == AttentionKind::AmbiguousAlert)
        .expect("threadless ambiguous_alert must appear in attention queue");
    assert_eq!(media_alert.thread_id, None);

    let errors = app.shutdown().await;
    assert!(
        errors.is_empty(),
        "expected clean studio shutdown: {errors:?}"
    );

    let post_shutdown = app
        .send_turn(
            "thr_int",
            TurnInput {
                text: "after shutdown".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await;
    assert!(
        post_shutdown.is_err(),
        "sending turns after MeridianApp::shutdown must be rejected"
    );
}

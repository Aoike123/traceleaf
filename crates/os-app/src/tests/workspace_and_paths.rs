use super::*;

#[tokio::test]
async fn register_workspace_list_thread_nodes_and_switch_branch_roundtrip() {
    let data = temp_dir("b1-data");
    let ws_root = temp_dir("b1-ws");
    let transport = Arc::new(ScriptedTransport::default());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            transport: Some(transport),
            ..Default::default()
        },
    )
    .unwrap();

    // Non-existent path and unknown studio must fail cleanly.
    let missing_path = ws_root.join("does-not-exist");
    assert!(matches!(
        app.register_workspace("video", missing_path.to_str().unwrap(), None)
            .await,
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        app.register_workspace("unknown", ws_root.to_str().unwrap(), None)
            .await,
        Err(AppError::NotFound(_))
    ));

    let ws1 = app
        .register_workspace(
            "video",
            ws_root.to_str().unwrap(),
            Some("My Project".into()),
        )
        .await
        .unwrap();
    assert_eq!(ws1.studio_id, "video");
    assert_eq!(ws1.display_name, "My Project");

    // Re-registering the same canonical root under the same studio reuses the workspace.
    let ws1_again = app
        .register_workspace("video", ws_root.to_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(ws1_again.id, ws1.id);

    // Registering the same canonical root under a different studio returns Conflict.
    assert!(matches!(
        app.register_workspace("code", ws_root.to_str().unwrap(), None)
            .await,
        Err(AppError::Conflict(_))
    ));

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_b1".into(),
        pool_id: "api".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid".into(),
        },
        credential_ref: "cred_b1".into(),
        models: vec!["local".into()],
        weight: Some(1),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: Some("sk-b1".into()),
    })
    .await
    .unwrap();

    let mut events = app.runtime().subscribe();
    let thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws1.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Tree".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "local".into(),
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

    let t1 = app
        .send_turn(
            &thread.thread_id,
            TurnInput {
                text: "first".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    let leaf1 = loop {
        if let os_runtime::RuntimeEvent::TurnCompleted {
            turn_id, node_id, ..
        } = tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap()
            && turn_id == t1.turn_id
        {
            break node_id;
        }
    };

    // Insert a sibling branch under t1.user_node_id so there are two leaves.
    app.db()
        .insert_thread_node(&os_db::ThreadNode {
            id: "alt_leaf".into(),
            thread_id: thread.thread_id.clone(),
            parent_node_id: Some(t1.user_node_id.clone()),
            turn_seq: 1,
            kind: "message".into(),
            payload_json: json!({"role":"assistant","text":"alt branch"}).to_string(),
            created_at_ms: 99999,
        })
        .unwrap();

    let history = app.list_thread_nodes(&thread.thread_id).await.unwrap();
    assert_eq!(history.thread.id, thread.thread_id);
    assert_eq!(history.thread.active_leaf_id.as_deref(), Some("alt_leaf"));
    assert_eq!(history.nodes.len(), 3);
    assert_eq!(history.branch_leaves.len(), 2);
    assert!(history.branch_leaves.contains(&leaf1));
    assert!(history.branch_leaves.contains(&"alt_leaf".to_string()));

    let switched = app.switch_branch(&thread.thread_id, &leaf1).await.unwrap();
    assert_eq!(switched.active_leaf_id.as_deref(), Some(leaf1.as_str()));

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn workspace_data_worktree_and_cli_home_enforce_mutual_non_containment() {
    let base = temp_dir("non-containment");
    let data_dir = base.join("data");
    let worktree_root = base.join("worktrees");
    let separate_ws = base.join("project");
    let nested_ws = data_dir.join("inside-data");
    let parent_of_data = base.clone();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&worktree_root).unwrap();
    std::fs::create_dir_all(&separate_ws).unwrap();
    std::fs::create_dir_all(&nested_ws).unwrap();

    let db_path = data_dir.join("meridian.db");
    let app = MeridianApp::open_at(
        db_path.clone(),
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(worktree_root.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(matches!(
        app.register_workspace("code", nested_ws.to_str().unwrap(), None)
            .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert!(matches!(
        app.register_workspace("code", parent_of_data.to_str().unwrap(), None)
            .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert!(matches!(
        app.register_workspace("code", worktree_root.to_str().unwrap(), None)
            .await,
        Err(AppError::InvalidArgument(_))
    ));

    app.register_workspace("code", separate_ws.to_str().unwrap(), None)
        .await
        .unwrap();

    // Unexpanded tilde & overlapping isolated_home must fail closed.
    for bad_home in [
        PathBuf::from("~/.meridian/homes/bad"),
        PathBuf::from("relative/home"),
        separate_ws.join("cli-home"),
        separate_ws.parent().unwrap().to_path_buf(),
    ] {
        let err = app
            .upsert_pool_endpoint(UpsertPoolEndpointRequest {
                id: "ep_bad_home".into(),
                pool_id: "cli".into(),
                endpoint_kind: EndpointKind::CliOAuth {
                    backend: os_pool::CliBackend::Codex,
                    isolated_home: bad_home,
                    account_id: "acct".into(),
                },
                credential_ref: String::new(),
                models: vec![],
                weight: Some(10),
                max_concurrency: Some(1),
                enabled: Some(true),
                secret: None,
            })
            .await;
        assert!(
            matches!(err, Err(AppError::InvalidArgument(_))),
            "expected InvalidArgument, got {err:?}"
        );
    }

    // Default parsed cli_oauth without explicit isolated_home resolves under data_dir/cli-homes.
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO pool_endpoints (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                 VALUES ('ep_default_cli', 'cli', 'cli_oauth', 'codex', NULL, '', '{}', 100, 1, 1, 1, 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let views = app.list_pool_endpoints().await.unwrap();
    let default_cli = views
        .iter()
        .find(|v| v.endpoint.id == "ep_default_cli")
        .unwrap();
    match &default_cli.endpoint.endpoint_kind {
        EndpointKind::CliOAuth { isolated_home, .. } => {
            assert_eq!(
                isolated_home,
                &data_dir.join("cli-homes").join("ep_default_cli")
            );
        }
        other => panic!("unexpected endpoint kind: {other:?}"),
    }

    let _ = app.shutdown().await;

    // Reopening the database with data_dir or worktree_root overlapping the registered workspace must fail.
    let reopen_overlap_data = MeridianApp::open_at(
        db_path.clone(),
        VideoWorkerConfig {
            data_dir: separate_ws.join("data"),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(separate_ws.join("data")),
            worktree_root: Some(worktree_root.clone()),
            ..Default::default()
        },
    );
    assert!(matches!(
        reopen_overlap_data,
        Err(AppError::InvalidArgument(_))
    ));

    let reopen_overlap_wt = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(separate_ws.join("wt")),
            ..Default::default()
        },
    );
    assert!(matches!(
        reopen_overlap_wt,
        Err(AppError::InvalidArgument(_))
    ));

    let _ = std::fs::remove_dir_all(&base);
}

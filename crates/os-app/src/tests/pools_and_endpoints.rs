use super::*;

#[tokio::test]
async fn upsert_pool_endpoint_rejects_unsafe_isolated_home() {
    let data = temp_dir("cli-home-data");
    let ws_root = temp_dir("cli-home-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_guard", "thr_guard", &ws_root);

    let inside_ws = ws_root.join(".meridian").join("evil-home");
    let err1 = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_evil_inside".into(),
            pool_id: "cli".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: os_pool::CliBackend::Codex,
                isolated_home: inside_ws.clone(),
                account_id: "acc_evil_1".into(),
            },
            credential_ref: String::new(),
            models: vec![],
            weight: Some(10),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: None,
        })
        .await;
    assert!(matches!(err1, Err(AppError::InvalidArgument(_))));
    assert!(!inside_ws.exists());

    let traversal = data.join("homes").join("..").join("escape");
    let err2 = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_evil_dotdot".into(),
            pool_id: "cli".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: os_pool::CliBackend::Codex,
                isolated_home: traversal,
                account_id: "acc_evil_2".into(),
            },
            credential_ref: String::new(),
            models: vec![],
            weight: Some(10),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: None,
        })
        .await;
    assert!(matches!(err2, Err(AppError::InvalidArgument(_))));

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn phase2_cycle_drill_uses_endpoint_calls_and_model_weights_in_each_interval() {
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    app.db().with_conn(|conn| {
        conn.execute_batch(
            r#"INSERT INTO quota_cycles (id,pool_id,endpoint_id,window_kind,cycle_start_ms,resets_at_ms,implied_value_usd,calibration_json)
               VALUES ('cycle','pool','ep','weekly',0,100,20,'{"weights_json":{"models":{"model.a":{"multiplier":2}}}}');
               INSERT INTO quota_observations (cycle_id,observed_at_ms,used_fraction)
               VALUES ('cycle',10,0),('cycle',20,0.25),('cycle',30,0.5),('cycle',40,0.75);
               WITH calls(id,ts,pool,ep,model,cost) AS (VALUES
                 ('baseline',10,'pool','ep','model.a',99), ('weighted',15,'pool','ep','model.a',2),
                 ('boundary',20,'pool','ep','model.b',1), ('uncosted',21,'pool','ep','model.a',NULL),
                 ('wrong-pool',22,'other','ep','model.a',50), ('wrong-ep',33,'pool','other','model.a',40))
               INSERT INTO telemetry_llm_calls (id,dedupe_key,workspace_id,studio_id,thread_id,purpose,track_kind,
                       pool_id,endpoint_id,model,input_tokens,output_tokens,cost_usd,cost_source,created_at_ms)
               SELECT id,id,'ws','video','thread','main','native',pool,ep,model,1,2,cost,'list_price',ts FROM calls;"#
        )?;
        Ok(())
    }).unwrap();
    let drill = app.get_quota_cycle_drill("cycle").await.unwrap();
    assert_eq!(drill.segments.len(), 3);
    assert_eq!(drill.spent_usd, 3.0);
    assert_eq!(drill.segments[0].cost_usd, 3.0);
    assert_eq!(drill.segments[0].burn_ratio, Some(1.0)); // (2 × 2 + 1) / 0.25 = $20
    assert_eq!(drill.segments[1].kind, "unvalued");
    assert_eq!(drill.segments[2].kind, "external");
}

#[tokio::test]
async fn toggle_pool_endpoint_fails_explicitly_when_router_is_missing_endpoint() {
    let app = MeridianApp::in_memory().unwrap();
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO pool_endpoints
                 (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                 VALUES ('ep_orphan', 'api', 'llm_api', 'openai_completions', 'https://x.invalid', '', '{}', 10, 1, 1, 1, 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let err = app
        .toggle_pool_endpoint("ep_orphan", false)
        .await
        .expect_err("missing in-memory router endpoint must surface AppError::Runtime");
    assert!(matches!(err, AppError::Runtime(_)));
}

#[tokio::test]
async fn probe_pool_endpoint_avoids_double_v1beta_redacts_secrets_and_delete_cleans_orphans() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen_paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_paths_srv = seen_paths.clone();
    let fail_401 = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fail_401_srv = fail_401.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let seen_paths_srv = seen_paths_srv.clone();
            let fail_401_srv = fail_401_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                seen_paths_srv.lock().unwrap().push(path.clone());
                let (status, reason, body) =
                    if fail_401_srv.load(std::sync::atomic::Ordering::SeqCst) {
                        (
                            401,
                            "Unauthorized",
                            r#"{"error":"bad key sk-secret1234567890abcdef"}"#.to_string(),
                        )
                    } else if path == "/v1beta/models" {
                        (
                            200,
                            "OK",
                            r#"{"models":[{"name":"models/gemini-2.5-pro"}]}"#.to_string(),
                        )
                    } else {
                        (404, "Not Found", "bad path".to_string())
                    };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    let secret_val = "sk-secret1234567890abcdef";
    let ep = app
        .upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
            id: "ep-gem".into(),
            pool_id: "pool_gem".into(),
            endpoint_kind: os_pool::EndpointKind::LlmApi {
                protocol: os_pool::LlmProtocol::GoogleGenerativeAi,
                base_url: format!("http://127.0.0.1:{port}/v1beta"),
            },
            credential_ref: "cred-gem".into(),
            models: vec![],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some(secret_val.into()),
        })
        .await
        .unwrap();
    assert!(ep.credential_bound);

    let probe_ok = app.probe_pool_endpoint("ep-gem").await.unwrap();
    assert!(probe_ok.ok);
    assert_eq!(probe_ok.status, "ok");
    assert_eq!(probe_ok.detected_models, vec!["gemini-2.5-pro"]);
    assert!(!probe_ok.message.contains(secret_val));

    let refreshed = app
        .list_pool_endpoints()
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.endpoint.id == "ep-gem")
        .unwrap();
    assert_eq!(refreshed.supported_models, vec!["gemini-2.5-pro"]);
    assert_eq!(refreshed.preferred_track.as_deref(), Some("native"));

    fail_401.store(true, std::sync::atomic::Ordering::SeqCst);
    let probe_401 = app.probe_pool_endpoint("ep-gem").await.unwrap();
    assert!(!probe_401.ok);
    assert_eq!(probe_401.status, "auth_error");
    assert!(!probe_401.message.contains(secret_val));

    assert_eq!(
        *seen_paths.lock().unwrap(),
        vec!["/v1beta/models".to_string(), "/v1beta/models".to_string()]
    );

    // Wire route referencing `pool_gem` and verify delete cleans orphaned route & vault secret.
    app.set_role_route(crate::dto::SetRoleRouteRequest {
        role_id: "director".into(),
        studio_id: "video".into(),
        primary_pool_id: "pool_gem".into(),
        fallback_pool_ids: vec![],
        primary_track: Some(ExecutionTrack::Native {
            pool_id: "pool_gem".into(),
            model: "gemini-2.5-pro".into(),
            reasoning_effort: None,
        }),
    })
    .await
    .unwrap();
    app.delete_pool_endpoint("ep-gem").await.unwrap();
    assert!(
        !app.list_role_routes()
            .await
            .unwrap()
            .iter()
            .any(|r| r.route.role_id == "director" && r.route.studio_id == "video")
    );
    assert!(app.vault.resolve("cred-gem").await.unwrap().is_none());

    server.abort();
}

#[tokio::test]
async fn delete_pool_endpoint_cleans_role_routes_combo_hubs_and_employees_without_empty_primary() {
    let base = temp_dir("delete-orphans");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let app = MeridianApp::open_at(
        data_dir.join("meridian.db"),
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(base.join("worktrees")),
            ..Default::default()
        },
    )
    .unwrap();

    for (id, pool, cred, secret) in [
        ("ep_dead", "pool_dead", "cred_dead", "sk-dead-1"),
        ("ep_bak", "pool_backup", "cred_shared", "sk-shared-1"),
        ("ep_shared_2", "pool_other", "cred_shared", "sk-shared-1"),
    ] {
        app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: id.into(),
            pool_id: pool.into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://api.example.invalid/v1".into(),
            },
            credential_ref: cred.into(),
            models: vec!["gpt-5.4".into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some(secret.into()),
        })
        .await
        .unwrap();
    }

    // RoleRoute 1: Native dead + fallback -> promotes pool_backup
    app.set_role_route(crate::dto::SetRoleRouteRequest {
        role_id: "writer".into(),
        studio_id: "video".into(),
        primary_pool_id: "pool_dead".into(),
        fallback_pool_ids: vec!["pool_backup".into()],
        primary_track: Some(ExecutionTrack::Native {
            pool_id: "pool_dead".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }),
    })
    .await
    .unwrap();
    // RoleRoute 2: Adaptive ["pool_dead", "pool_backup"] -> strips pool_dead, persists ["pool_backup"]
    app.set_role_route(crate::dto::SetRoleRouteRequest {
        role_id: "coder".into(),
        studio_id: "code".into(),
        primary_pool_id: "pool_dead".into(),
        fallback_pool_ids: vec![],
        primary_track: Some(ExecutionTrack::Adaptive {
            pool_chain: vec!["pool_dead".into(), "pool_backup".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        }),
    })
    .await
    .unwrap();
    // RoleRoute 3: Native dead with no fallback -> deleted
    app.set_role_route(crate::dto::SetRoleRouteRequest {
        role_id: "director".into(),
        studio_id: "video".into(),
        primary_pool_id: "pool_dead".into(),
        fallback_pool_ids: vec![],
        primary_track: Some(ExecutionTrack::Native {
            pool_id: "pool_dead".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }),
    })
    .await
    .unwrap();

    // ComboHub with Adaptive primary_track + 2 slots (one with fallback, one without)
    let hub = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: Some("hub_orphan".into()),
            name: "Orphan Cleanup Hub".into(),
            description: String::new(),
            primary_track: Some(ExecutionTrack::Adaptive {
                pool_chain: vec!["pool_dead".into(), "pool_backup".into()],
                model: Some("gpt-5.4".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            }),
            step_assignments: vec![
                crate::dto::RoleCombinationSlot {
                    role_id: "writer".into(),
                    label: "Writer".into(),
                    primary_pool_id: "pool_dead".into(),
                    fallback_pool_ids: vec!["pool_backup".into()],
                    ..Default::default()
                },
                crate::dto::RoleCombinationSlot {
                    role_id: "dead_only".into(),
                    label: "Dead Only".into(),
                    primary_pool_id: "pool_dead".into(),
                    fallback_pool_ids: vec![],
                    ..Default::default()
                },
            ],
            param_priority: crate::dto::ParamPriority::Role,
        })
        .await
        .unwrap();

    // Employee with model_hub referencing pool_dead in primary_track, step_assignments, and Pinned usage_priority
    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: Some("dept_orphan".into()),
            name: "Cleanup Dept".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let emp = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: Some("emp_orphan".into()),
            department_id: dept.id.clone(),
            name: "Orphan Bot".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "orphan_role".into(),
            method_id: None,
            combo_hub_id: Some(hub.id.clone()),
            model_hub: Some(crate::dto::ModelCombinationHub {
                primary_track: Some(ExecutionTrack::Native {
                    pool_id: "pool_dead".into(),
                    model: "gpt-5.4".into(),
                    reasoning_effort: None,
                }),
                step_assignments: vec![
                    crate::dto::RoleCombinationSlot {
                        role_id: "orphan_role".into(),
                        label: "Orphan".into(),
                        primary_pool_id: "pool_dead".into(),
                        fallback_pool_ids: vec!["pool_backup".into()],
                        ..Default::default()
                    },
                    crate::dto::RoleCombinationSlot {
                        role_id: "orphan_no_fb".into(),
                        label: "No Fallback".into(),
                        primary_pool_id: "pool_dead".into(),
                        fallback_pool_ids: vec![],
                        ..Default::default()
                    },
                ],
                param_priority: crate::dto::ParamPriority::Role,
                usage_priority: crate::dto::UsagePriority::Pinned {
                    pool_id: "pool_dead".into(),
                },
            }),
            workspace_id: None,
            view_kind: crate::dto::EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    app.delete_pool_endpoint("ep_dead").await.unwrap();

    // Role routes verified
    let routes = app.list_role_routes().await.unwrap();
    let writer_route = routes
        .iter()
        .find(|r| r.route.role_id == "writer")
        .expect("writer route promoted");
    assert_eq!(writer_route.route.primary_pool_id, "pool_backup");
    assert!(writer_route.route.fallback_pool_ids.is_empty());

    let coder_route = routes
        .iter()
        .find(|r| r.route.role_id == "coder")
        .expect("coder adaptive route stripped");
    assert_eq!(coder_route.route.primary_pool_id, "pool_backup");
    assert_eq!(
        coder_route.primary_track,
        Some(ExecutionTrack::Adaptive {
            pool_chain: vec!["pool_backup".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        })
    );
    assert!(!routes.iter().any(|r| r.route.role_id == "director"));

    // ComboHub verified: zero empty primary_pool_id
    let reloaded_hub = app
        .list_combo_hubs()
        .await
        .unwrap()
        .into_iter()
        .find(|h| h.id == hub.id)
        .unwrap();
    assert_eq!(
        reloaded_hub.primary_track,
        Some(ExecutionTrack::Adaptive {
            pool_chain: vec!["pool_backup".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        })
    );
    assert_eq!(reloaded_hub.step_assignments.len(), 1);
    assert_eq!(
        reloaded_hub.step_assignments[0].primary_pool_id,
        "pool_backup"
    );
    assert!(
        reloaded_hub
            .step_assignments
            .iter()
            .all(|s| !s.primary_pool_id.is_empty())
    );

    // Employee verified: primary_track nulled, pinned reset to matrix, zero empty primary_pool_id
    let reloaded_emp = app
        .list_employees(Some(&dept.id))
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.id == emp.id)
        .unwrap();
    assert!(reloaded_emp.model_hub.primary_track.is_none());
    assert_eq!(
        reloaded_emp.model_hub.usage_priority,
        crate::dto::UsagePriority::Matrix
    );
    assert_eq!(reloaded_emp.model_hub.step_assignments.len(), 1);
    assert_eq!(
        reloaded_emp.model_hub.step_assignments[0].primary_pool_id,
        "pool_backup"
    );

    // Vault cleanup: unreferenced cred_dead removed; shared cred_shared preserved
    assert!(app.vault.resolve("cred_dead").await.unwrap().is_none());
    assert!(app.vault.resolve("cred_shared").await.unwrap().is_some());

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

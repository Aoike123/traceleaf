use super::*;

#[tokio::test]
async fn delete_combo_hub_evicts_cached_thread_track() {
    let data = temp_dir("del-hub-cache-data");
    let ws_root = temp_dir("del-hub-cache-ws");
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
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: Some("hub_ephemeral_cache".into()),
            name: "Ephemeral".into(),
            description: String::new(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "pool_1".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }),
            step_assignments: vec![],
            param_priority: ParamPriority::Role,
        })
        .await
        .unwrap();
    let ws = app
        .register_workspace("code", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id,
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Cache Evict".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_1".into(),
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
    app.switch_thread_combo_hub(&thr.thread_id, Some(&hub.id), None, None, None)
        .await
        .unwrap();
    // Warm runtime cache cleanly via runtime thread load.
    app.runtime().cancel(&thr.thread_id).await.unwrap();
    assert!(app.runtime().is_thread_cached(&thr.thread_id));

    app.delete_combo_hub(&hub.id).await.unwrap();
    assert!(
        !app.runtime().is_thread_cached(&thr.thread_id),
        "deleting referenced combo_hub must evict stale cached runtime thread"
    );

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn delete_combo_hub_holds_thread_lock_across_commit_and_cache_sync() {
    use std::collections::VecDeque;

    #[derive(Default)]
    struct UrlTransport {
        seen_urls: Mutex<Vec<String>>,
    }

    struct OkBody(VecDeque<Vec<u8>>);

    #[async_trait]
    impl WireBody for OkBody {
        async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
            Ok(self.0.pop_front())
        }
    }

    #[async_trait]
    impl WireTransport for UrlTransport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.seen_urls.lock().unwrap().push(request.url);
            Ok(Box::new(OkBody(VecDeque::from(vec![
                b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                    .to_vec(),
            ]))))
        }
    }

    let data = temp_dir("del-hub-lock-race-data");
    let ws_root = temp_dir("del-hub-lock-race-ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let transport = Arc::new(UrlTransport::default());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            transport: Some(transport.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    for (id, pool, url) in [
        ("ep_hub", "pool_hub", "https://hub-pool.example.invalid"),
        (
            "ep_fallback",
            "pool_fallback",
            "https://fallback-pool.example.invalid",
        ),
    ] {
        app.upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
            id: id.into(),
            pool_id: pool.into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: url.into(),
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
    }
    app.set_role_route(crate::dto::SetRoleRouteRequest {
        role_id: "director".into(),
        studio_id: "video".into(),
        primary_pool_id: "pool_fallback".into(),
        fallback_pool_ids: vec![],
        primary_track: Some(ExecutionTrack::Native {
            pool_id: "pool_fallback".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }),
    })
    .await
    .unwrap();
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: Some("hub_lock_race".into()),
            name: "Lock Race".into(),
            description: String::new(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "pool_hub".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }),
            step_assignments: vec![],
            param_priority: ParamPriority::Role,
        })
        .await
        .unwrap();
    let ws = app
        .register_workspace("video", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id,
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Hub Lock Race".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_hub".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: Some(hub.id.clone()),
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Warm runtime cache with the hub's track (`pool_hub`).
    app.runtime().cancel(&thr.thread_id).await.unwrap();
    assert!(app.runtime().is_thread_cached(&thr.thread_id));

    let (gate, mut ctrl) = crate::TestPauseGate::pair();
    *app.post_commit_pause.lock().unwrap() = Some(gate);

    let app_del = app.clone();
    let hub_id = hub.id.clone();
    let del_handle = tokio::spawn(async move { app_del.delete_combo_hub(&hub_id).await });

    ctrl.wait_entered().await;
    assert!(app.db().combo_hub(&hub.id).unwrap().is_none());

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
                    text: "after hub delete".into(),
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
        "send_turn must block on thread_config_lock until hub cache sync/eviction completes"
    );
    assert!(transport.seen_urls.lock().unwrap().is_empty());

    ctrl.release();
    del_handle.await.unwrap().unwrap();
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
        let urls = transport.seen_urls.lock().unwrap();
        assert_eq!(urls.len(), 1);
        assert!(
            urls[0].starts_with("https://fallback-pool.example.invalid"),
            "send_turn must use recomputed fallback track, got: {:?}",
            urls[0]
        );
    }

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn delete_combo_hub_transitive_closure_and_missing_hub_resolution() {
    let data = temp_dir("del-hub-closure-data");
    let ws_root = temp_dir("del-hub-closure-ws");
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
        id: "ep_closure".into(),
        pool_id: "pool_closure".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://closure.example.invalid".into(),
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
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: None,
            name: "Closure Hub".into(),
            description: String::new(),
            primary_track: None,
            step_assignments: vec![RoleCombinationSlot {
                role_id: "coder".into(),
                label: "Coder".into(),
                primary_pool_id: "pool_closure".into(),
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
            id: Some("emp_closure".into()),
            department_id: dept.id,
            name: "Closure Emp".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "coder".into(),
            method_id: None,
            combo_hub_id: Some(hub.id.clone()),
            model_hub: None,
            workspace_id: Some(ws.id.clone()),
            view_kind: EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    // Thread bound via employee (inherited hub, combo_hub_explicit = 0).
    let inherited_thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Inherited Hub Thread".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_closure".into(),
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

    // Explicit thread referencing combo_hub directly (combo_hub_explicit = 1).
    let explicit_thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Explicit Hub Thread".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_closure".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: Some(hub.id.clone()),
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Deleting the hub cleans employee + explicit thread references & resets combo_hub_explicit.
    app.delete_combo_hub(&hub.id).await.unwrap();
    let resolved_inherited = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &inherited_thread.thread_id,
    )
    .unwrap();
    assert_eq!(resolved_inherited.context.combo_hub_id, None);
    let resolved_explicit = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &explicit_thread.thread_id,
    )
    .unwrap();
    assert_eq!(resolved_explicit.context.combo_hub_id, None);

    // If a thread has an explicit orphaned combo_hub_id, resolver surfaces missing_combo_hub.
    app.db()
        .with_conn(|conn| {
            conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
            let res = (|| -> Result<(), os_db::rusqlite::Error> {
                conn.execute(
                    "UPDATE threads SET combo_hub_id = 'hub_ghost', combo_hub_explicit = 1 WHERE id = ?1",
                    os_db::rusqlite::params![explicit_thread.thread_id],
                )?;
                os_db::OsDb::bump_config_version_conn(conn).map_err(|e| match e {
                    os_db::DbError::Sqlite(se) => se,
                    other => os_db::rusqlite::Error::InvalidParameterName(other.to_string()),
                })?;
                Ok(())
            })();
            let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
            res?;
            Ok(())
        })
        .unwrap();
    let ghost = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &explicit_thread.thread_id,
    )
    .unwrap();
    assert_eq!(
        ghost.context.missing_combo_hub.as_deref(),
        Some("hub_ghost")
    );

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn switch_thread_combo_hub_claims_unique_unowned_refuses_ambiguous_and_cross_employee() {
    let data = temp_dir("legacy-claim-data");
    let ws_a_root = temp_dir("legacy-claim-ws-a");
    let ws_b_root = temp_dir("legacy-claim-ws-b");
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
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: None,
            name: "Switch Hub".into(),
            description: String::new(),
            primary_track: None,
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

    // Unique match in ws_a:
    let emp_unique = app
        .upsert_employee(UpsertEmployeeRequest {
            id: Some("emp_unique".into()),
            department_id: dept.id.clone(),
            name: "Unique".into(),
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
    // Two matching candidates in ws_b -> ambiguous:
    for id in ["emp_amb_1", "emp_amb_2"] {
        app.upsert_employee(UpsertEmployeeRequest {
            id: Some(id.into()),
            department_id: dept.id.clone(),
            name: id.into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "coder".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some(ws_b.id.clone()),
            view_kind: EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    }

    let thr_unique = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws_a.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Legacy Unique".into(),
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
    let thr_amb = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws_b.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Legacy Ambiguous".into(),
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

    // Cross-employee persist_for_employee_id on uniquely claimed thread must be rejected.
    let cross_err = app
        .switch_thread_combo_hub(
            &thr_unique.thread_id,
            Some(&hub.id),
            Some("emp_amb_1"),
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(cross_err, AppError::InvalidArgument(_)));

    // Matching persist_for_employee_id claims the unique legacy thread and updates employee hub.
    let ok_view = app
        .switch_thread_combo_hub(
            &thr_unique.thread_id,
            Some(&hub.id),
            Some(&emp_unique.id),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(ok_view.combo_hub_id.as_deref(), Some(hub.id.as_str()));
    let claimed_emp_id: Option<String> = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT employee_id FROM threads WHERE id = ?1",
                os_db::rusqlite::params![thr_unique.thread_id],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(claimed_emp_id.as_deref(), Some(emp_unique.id.as_str()));

    // Ambiguous unowned thread remains unassigned and rejects persist_for_employee_id.
    let amb_persist_err = app
        .switch_thread_combo_hub(
            &thr_amb.thread_id,
            Some(&hub.id),
            Some("emp_amb_1"),
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(amb_persist_err, AppError::InvalidArgument(_)));

    let amb_emp_id: Option<String> = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT employee_id FROM threads WHERE id = ?1",
                os_db::rusqlite::params![thr_amb.thread_id],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(amb_emp_id, None);

    // Switching only the thread hub without persist_for_employee_id succeeds on ambiguous legacy thread.
    let thr_only = app
        .switch_thread_combo_hub(&thr_amb.thread_id, Some(&hub.id), None, None, None)
        .await
        .unwrap();
    assert_eq!(thr_only.combo_hub_id.as_deref(), Some(hub.id.as_str()));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_a_root);
    let _ = std::fs::remove_dir_all(&ws_b_root);
}

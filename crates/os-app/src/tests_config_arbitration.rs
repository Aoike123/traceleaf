use super::*;
use crate::dto::{
    EmployeeViewKind, MediaJobTelemetry, ParamPriority, RoleCombinationSlot, UpsertComboHubRequest,
    UpsertDepartmentRequest, UpsertEmployeeRequest, UsagePriority,
};
use os_pool::{EndpointKind, LlmProtocol, PoolSelection, QuotaWindowKind};
use os_runtime::{AgentRuntime, CreateThreadSpec, ExecutionTrack, TurnFinishStatus, TurnInput};
use os_studio_sdk::{StudioSessionCtx, ToolCall};
use serde_json::json;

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
async fn switch_track_pinned_conflict_requires_unpin_pool_and_clears_pin_atomically() {
    let data = temp_dir("pin-conflict-data");
    let ws_root = temp_dir("pin-conflict-ws");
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
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id,
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Pinned Switch".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_a".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: None,
            usage_priority: Some(UsagePriority::Pinned {
                pool_id: "pool_a".into(),
            }),
            usage_priority_explicit: Some(true),
            pinned_pool_id: Some("pool_a".into()),
        })
        .await
        .unwrap();

    let target_b = ExecutionTrack::Native {
        pool_id: "pool_b".into(),
        model: "gpt-5.4".into(),
        reasoning_effort: None,
    };
    let conflict = app
        .switch_track(&thr.thread_id, target_b.clone(), None)
        .await
        .unwrap_err();
    assert!(matches!(conflict, AppError::Conflict(_)));
    let unchanged = app.db().thread(&thr.thread_id).unwrap().unwrap();
    assert_eq!(unchanged.pinned_pool_id.as_deref(), Some("pool_a"));

    let unpinned = app
        .switch_track(&thr.thread_id, target_b.clone(), Some(true))
        .await
        .unwrap();
    assert_eq!(unpinned.pinned_pool_id, None);
    assert_eq!(unpinned.usage_priority, UsagePriority::Matrix);
    assert_eq!(unpinned.track, target_b);

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn quota_guard_preserves_full_chain_and_auto_restores_s_b_s() {
    use std::collections::VecDeque;

    enum Step {
        QuotaExhausted { ttl_ms: i64 },
        Ok(&'static str),
    }

    #[derive(Default)]
    struct Transport {
        steps: Mutex<VecDeque<Step>>,
        seen_urls: Mutex<Vec<String>>,
        resets_at: std::sync::atomic::AtomicI64,
    }

    #[async_trait]
    impl WireTransport for Transport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.seen_urls.lock().unwrap().push(request.url);
            let step = self.steps.lock().unwrap().pop_front().unwrap();
            match step {
                Step::QuotaExhausted { ttl_ms } => {
                    let resets_at_ms = os_core::time::now_ms() + ttl_ms;
                    self.resets_at
                        .store(resets_at_ms, std::sync::atomic::Ordering::Release);
                    Err(WireError::QuotaExhausted {
                        window: QuotaWindowKind::FiveHour,
                        resets_at_ms: Some(resets_at_ms),
                    })
                }
                Step::Ok(text) => Ok(Box::new(DummyBody {
                    chunks: VecDeque::from(vec![
                        format!(
                            "data: {{\"choices\":[{{\"delta\":{{\"content\":{:?}}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n",
                            text
                        )
                        .into_bytes(),
                    ]),
                })),
            }
        }
    }

    struct DummyBody {
        chunks: VecDeque<Vec<u8>>,
    }

    #[async_trait]
    impl WireBody for DummyBody {
        async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
            Ok(self.chunks.pop_front())
        }
    }

    let data = temp_dir("sbs-data");
    let ws_root = temp_dir("sbs-ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let transport = Arc::new(Transport {
        steps: Mutex::new(VecDeque::from(vec![
            Step::QuotaExhausted { ttl_ms: 90 },
            Step::Ok("fallback-b-1"),
            Step::Ok("fallback-b-2"),
            Step::Ok("restored-s"),
        ])),
        ..Default::default()
    });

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
        ("ep_s", "pool_s", "https://pool-s.example.invalid"),
        ("ep_b", "pool_b", "https://pool-b.example.invalid"),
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
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: Some("hub_sbs".into()),
            name: "SBS".into(),
            description: String::new(),
            primary_track: None,
            step_assignments: vec![RoleCombinationSlot {
                role_id: "director".into(),
                label: "Director".into(),
                primary_pool_id: "pool_s".into(),
                fallback_pool_ids: vec!["pool_b".into()],
                model: Some("gpt-5.4".into()),
                auto_substitute: true,
                ..Default::default()
            }],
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
            title: "SBS Restore".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_b".into(),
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

    // Preserves existing track when primary_track is None on 3-arg switch.
    let preserved = app
        .switch_thread_combo_hub(&thr.thread_id, Some(&hub.id), None, None, None)
        .await
        .unwrap();
    assert_eq!(
        preserved.track,
        ExecutionTrack::Native {
            pool_id: "pool_b".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }
    );

    // Switch to full [S, B] adaptive chain and verify S -> B -> S recovery with track_json intact.
    let full_chain = ExecutionTrack::Adaptive {
        pool_chain: vec!["pool_s".into(), "pool_b".into()],
        model: Some("gpt-5.4".into()),
        reasoning_effort: None,
        preferred_cli_backend: None,
    };
    app.switch_track(&thr.thread_id, full_chain.clone(), None)
        .await
        .unwrap();

    let mut rx = app.runtime().subscribe();
    async fn wait_turn(
        rx: &mut tokio::sync::broadcast::Receiver<os_runtime::RuntimeEvent>,
        tid: &str,
    ) -> TurnFinishStatus {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let os_runtime::RuntimeEvent::TurnCompleted {
                    turn_id, status, ..
                } = rx.recv().await.unwrap()
                    && turn_id == tid
                {
                    return status;
                }
            }
        })
        .await
        .unwrap()
    }

    let t1 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 1".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t1.turn_id).await,
        TurnFinishStatus::Completed,
        "t1 failed: {:?}",
        app.runtime().turn_error(&thr.thread_id, &t1.turn_id)
    );

    // During cooldown, config resolver still preserves full [pool_s, pool_b] in track_json.
    let during_cooldown = app
        .switch_thread_combo_hub(
            &thr.thread_id,
            Some(&hub.id),
            None,
            Some(UsagePriority::Matrix),
            None,
        )
        .await
        .unwrap();
    assert_eq!(during_cooldown.track, full_chain);

    let t2 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 2".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t2.turn_id).await,
        TurnFinishStatus::Completed
    );

    let resets_at = transport
        .resets_at
        .load(std::sync::atomic::Ordering::Acquire);
    while os_core::time::now_ms() < resets_at {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        app.quota_guards().select_pool("pool_s"),
        Some(PoolSelection::Subscription {
            pool_id: "pool_s".into()
        })
    );

    let t3 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 3".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t3.turn_id).await,
        TurnFinishStatus::Completed
    );

    {
        let urls = transport.seen_urls.lock().unwrap();
        assert_eq!(urls.len(), 4);
        assert!(urls[0].starts_with("https://pool-s.example.invalid"));
        assert!(urls[1].starts_with("https://pool-b.example.invalid"));
        assert!(urls[2].starts_with("https://pool-b.example.invalid"));
        assert!(urls[3].starts_with("https://pool-s.example.invalid"));
    }

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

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

#[test]
fn open_at_read_only_preflight_rejects_overlap_before_creating_wal() {
    let base = temp_dir("ro-preflight");
    let data = base.join("data");
    let ws = base.join("ws");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let db_path = data.join("meridian.sqlite");

    let db = os_db::OsDb::open(&os_db::DbConfig::file(&db_path)).unwrap();
    let canonical_ws = os_core::path_guard::resolve_real_root(&ws).unwrap();
    db.insert_workspace(&os_db::Workspace {
        id: "ws_pre".into(),
        studio_id: "code".into(),
        root_path: canonical_ws.to_string_lossy().into_owned(),
        display_name: "Pre".into(),
        fingerprint: None,
        created_at_ms: 1,
        last_opened_ms: 1,
    })
    .unwrap();
    drop(db);

    let wal = data.join("meridian.sqlite-wal");
    let shm = data.join("meridian.sqlite-shm");
    let _ = std::fs::remove_file(&wal);
    let _ = std::fs::remove_file(&shm);

    let nested_data = ws.join("nested-data");
    assert!(!nested_data.exists());
    let err = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(nested_data.clone()),
            worktree_root: Some(base.join("worktrees")),
            ..Default::default()
        },
    )
    .err()
    .expect("overlapping workspace vs data_dir must fail in read-only preflight");
    assert!(matches!(err, AppError::InvalidArgument(_)));
    assert!(
        !nested_data.exists(),
        "read-only preflight must fail before creating overlapping data_dir"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn unknown_llm_protocol_preserved_on_load_and_rejected_on_probe() {
    let data = temp_dir("unknown-proto-app-data");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO pool_endpoints
                 (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                 VALUES ('ep_unk', 'pool_unk', 'llm_api', 'custom_wire_v2', 'https://example.invalid', '', '{\"models\":[\"m1\"]}', 100, 2, 1, 10, 10)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    // PoolEndpointStore preserves persisted unknown protocols; list/probe reject them explicitly.
    let loaded = os_pool::PoolEndpointStore::load_pool(app.db(), "pool_unk").unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(
        loaded[0].endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::Unknown("custom_wire_v2".into()),
            base_url: "https://example.invalid".into(),
        }
    );

    let listed = app.list_pool_endpoints().await.unwrap();
    let unk = listed
        .iter()
        .find(|ep| ep.endpoint.id == "ep_unk")
        .expect("unknown-protocol endpoint must remain visible in list_pool_endpoints");
    assert_eq!(
        unk.endpoint.endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::Unknown("custom_wire_v2".into()),
            base_url: "https://example.invalid".into(),
        }
    );
    let probe_err = app.probe_pool_endpoint("ep_unk").await.unwrap_err();
    assert!(matches!(probe_err, AppError::InvalidArgument(_)));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn media_job_telemetry_view_serialization_covers_all_status_values() {
    for status in [
        "queued",
        "running",
        "completed",
        "failed",
        "ambiguous",
        "resolved",
    ] {
        let view = MediaJobTelemetry {
            job_id: format!("job_{status}"),
            workspace_id: "ws_1".into(),
            studio_id: "video".into(),
            thread_id: None,
            deliverable_id: Some("deliv_1".into()),
            node_id: None,
            pack: "gen".into(),
            operation: "image".into(),
            pool_id: "pool_media".into(),
            endpoint_id: "ep_media".into(),
            driver_id: "ark".into(),
            model: Some("seedream".into()),
            status: status.into(),
            duration_ms: Some(12),
            cost_usd: Some(0.01),
            output_rel_path: Some("out.png".into()),
            created_at_ms: 100,
            finished_at_ms: Some(112),
        };
        let encoded = serde_json::to_value(&view).unwrap();
        assert_eq!(encoded["status"].as_str(), Some(status));
        assert_eq!(
            encoded["job_id"].as_str(),
            Some(format!("job_{status}").as_str())
        );
    }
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
        matches!(role_err, AppError::Conflict(_)),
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
        matches!(hub_err, AppError::Conflict(_)),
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
async fn adaptive_track_retains_full_pool_chain_across_quota_guard_and_recovers() {
    let data = temp_dir("adaptive-cooldown-recover-data");
    let ws_root = temp_dir("adaptive-cooldown-recover-ws");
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
    for (id, pool) in [("ep_s", "pool_s"), ("ep_b", "pool_b")] {
        app.upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
            id: id.into(),
            pool_id: pool.into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://example.invalid".into(),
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
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: None,
            name: "Adaptive Cooldown Hub".into(),
            description: String::new(),
            primary_track: None,
            step_assignments: vec![RoleCombinationSlot {
                role_id: "coder".into(),
                label: "Coder".into(),
                primary_pool_id: "pool_s".into(),
                fallback_pool_ids: vec!["pool_b".into()],
                model: Some("gpt-5.4".into()),
                ..Default::default()
            }],
            param_priority: ParamPriority::Role,
        })
        .await
        .unwrap();

    let created = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Cooldown Chain".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["pool_s".into(), "pool_b".into()],
                model: Some("gpt-5.4".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: Some(hub.id.clone()),
            usage_priority: Some(UsagePriority::Matrix),
            usage_priority_explicit: Some(true),
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Register a quota guard and mark pool_s exhausted; Adaptive chain must retain [pool_s, pool_b]
    // while annotating the per-turn in-chain fallback hint.
    let guard = app.quota_guards().register("pool_s", "pool_b");
    guard.mark_exhausted_at(
        os_core::time::now_ms(),
        Some(os_core::time::now_ms() + 60_000),
        QuotaWindowKind::FiveHour,
    );

    let during_cooldown = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &created.thread_id,
    )
    .unwrap();
    match &during_cooldown.track {
        ExecutionTrack::Adaptive { pool_chain, .. } => {
            assert_eq!(
                pool_chain,
                &vec!["pool_s".to_string(), "pool_b".to_string()]
            );
        }
        other => panic!("expected Adaptive track during quota exhaustion, got {other:?}"),
    }
    let hint = during_cooldown
        .context
        .substituted_from
        .as_deref()
        .expect("expected quota substitution hint while pool_s is exhausted");
    assert!(
        hint.contains("pool_s") && hint.contains("pool_b"),
        "expected hint to reference pool_s -> pool_b, got `{hint}`"
    );

    // Clear exhaustion -> pool_s stays first and substitution hint clears automatically.
    guard.clear();
    let after_recovery = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &created.thread_id,
    )
    .unwrap();
    match &after_recovery.track {
        ExecutionTrack::Adaptive { pool_chain, .. } => {
            assert_eq!(
                pool_chain,
                &vec!["pool_s".to_string(), "pool_b".to_string()]
            );
        }
        other => panic!("expected Adaptive track after recovery, got {other:?}"),
    }
    assert_eq!(after_recovery.context.substituted_from, None);

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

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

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

    let list_err = app.list_pool_endpoints().await.unwrap_err();
    assert!(matches!(list_err, AppError::Database(_)));
    let probe_err = app.probe_pool_endpoint("ep_unk").await.unwrap_err();
    assert!(matches!(probe_err, AppError::Database(_)));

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
    let send_handle = tokio::spawn(async move {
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

    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert!(
        !send_handle.is_finished(),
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
    let send_handle = tokio::spawn(async move {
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

    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert!(
        !send_handle.is_finished(),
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

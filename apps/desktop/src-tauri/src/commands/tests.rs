use super::sessions::registered_root;
use super::*;
use os_pool::{CliBackend, EndpointKind};
use rusqlite::params;
use serde_json::json;

#[tokio::test]
async fn ceo_inbox_resolves_an_ambiguous_job_from_an_older_ledger() {
    use os_governance::{AttentionQueue, SqliteAttentionQueue};

    let state = AppState::in_memory().unwrap();
    seed_workspace(&state, "ws-media", "video");
    let db = &state.db;
    db.with_conn(|conn| {
            conn.execute("INSERT INTO telemetry_media_jobs
                (job_id,workspace_id,studio_id,pack,operation,pool_id,endpoint_id,driver_id,status,created_at_ms)
                VALUES ('legacy','ws-media','video','render','export','media','old-endpoint','renderer','ambiguous',1)", [])?;
            Ok(())
        }).unwrap();
    let router = os_pool::ManagedPoolRouter::with_db([], db.clone()).unwrap();
    let queue = SqliteAttentionQueue::new(db.clone());
    let pending = queue.list_pending().await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, AttentionKind::AmbiguousAlert);
    assert_eq!(pending[0].workspace_id, "ws-media");
    assert_eq!(pending[0].payload_json["job_id"], "legacy");
    assert!(router.is_pool_fail_closed("media"));
    queue
        .resolve(&pending[0].id, json!({"verified": true}))
        .await
        .unwrap();
    assert!(!router.is_job_fail_closed("legacy"));
    assert_eq!(db.media_job("legacy").unwrap().unwrap().status, "resolved");
}

fn seed_workspace(state: &AppState, workspace_id: &str, studio_id: &str) {
    state
            .db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO workspaces (id, studio_id, root_path, display_name, fingerprint, created_at_ms, last_opened_ms)
                     VALUES (?1, ?2, ?3, 'demo', 'fp_1', 1000, 1000)",
                    params![workspace_id, studio_id, format!("D:\\work\\{workspace_id}")],
                )?;
                Ok(())
            })
            .expect("seed workspace");
}

#[test]
fn bootstrap_state_and_studio_manifests_serialize() {
    let state = AppState::in_memory().expect("in_memory AppState");
    let boot = get_bootstrap_state_impl(&state).expect("bootstrap");

    assert_eq!(boot.studios.len(), 2);
    assert_eq!(boot.studios[0].id, "video");
    assert_eq!(boot.studios[1].id, "code");
    assert_eq!(boot.attention_pending_count, 0);

    let serialized = serde_json::to_string(&boot).expect("serialize BootstrapState");
    let roundtrip: BootstrapState =
        serde_json::from_str(&serialized).expect("deserialize BootstrapState");
    assert_eq!(roundtrip.studios.len(), 2);
    assert_eq!(roundtrip.db_path, ":memory:");
}

#[tokio::test]
async fn attention_queue_list_and_resolve_roundtrip() {
    let state = AppState::in_memory().expect("in_memory");
    seed_workspace(&state, "ws_1", "video");
    let thr = create_thread_impl(
        &state,
        CreateThreadSpec {
            workspace_id: "ws_1".to_string(),
            studio_id: "video".to_string(),
            role_id: "video_director".to_string(),
            title: "Main".to_string(),
            track: ExecutionTrack::Native {
                pool_id: "pool_api".to_string(),
                model: "gpt-5.4".to_string(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
        },
    )
    .await
    .expect("create thread");

    state
            .db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO attention_queue (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                     VALUES ('att_1', 'video', 'ws_1', ?1, 'ambiguous_alert', 10, 'Ark ambiguous job', '{\"job_id\":\"j1\"}', 'pending', 2000)",
                    params![thr.thread_id],
                )?;
                Ok(())
            })
            .expect("insert attention");

    let pending = list_attention_queue_impl(&state, Some(false)).expect("list pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, AttentionKind::AmbiguousAlert);

    let resolved = resolve_attention_item_impl(&state, "att_1", json!({ "approved": false }))
        .expect("resolve attention");
    assert_eq!(resolved.status, "resolved");
    assert_eq!(resolved.payload_json["resolution"]["approved"], false);

    let remaining = list_attention_queue_impl(&state, Some(false)).expect("list pending after");
    assert!(remaining.is_empty());

    let all = list_attention_queue_impl(&state, Some(true)).expect("list all");
    assert_eq!(all.len(), 1);
}

#[test]
fn role_route_set_and_list_roundtrip() {
    let state = AppState::in_memory().expect("in_memory");
    let saved = set_role_route_impl(
        &state,
        SetRoleRouteRequest {
            role_id: "rust_architect".to_string(),
            studio_id: "code".to_string(),
            primary_pool_id: "pool_codex_oauth".to_string(),
            fallback_pool_ids: vec!["pool_api_sticky".to_string()],
            primary_track: Some(ExecutionTrack::ExternalCli {
                backend: CliBackend::Codex,
                pool_id: "pool_codex_oauth".to_string(),
                model: Some("gpt-6.2-astra".to_string()),
                reasoning_effort: Some("max".to_string()),
            }),
        },
    )
    .expect("set role route");
    assert_eq!(saved.route.primary_pool_id, "pool_codex_oauth");

    let routes = list_role_routes_impl(&state).expect("list role routes");
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].route.fallback_pool_ids, vec!["pool_api_sticky"]);
    assert!(routes[0].primary_track.is_some());
}

#[tokio::test]
async fn create_send_turn_and_fork_thread_preserve_lineage() {
    let state = AppState::in_memory().expect("in_memory");
    seed_workspace(&state, "ws_code", "code");

    let thr = create_thread_impl(
        &state,
        CreateThreadSpec {
            workspace_id: "ws_code".to_string(),
            studio_id: "code".to_string(),
            role_id: "rust_architect".to_string(),
            title: "Refactor pool".to_string(),
            track: ExecutionTrack::Native {
                pool_id: "pool_api_sticky".to_string(),
                model: "gpt-5.4".to_string(),
                reasoning_effort: Some("high".to_string()),
            },
            parent_thread_id: None,
        },
    )
    .await
    .expect("create thread");

    let turn1 = send_turn_impl(
        &state,
        &thr.thread_id,
        TurnInput {
            text: "First turn".to_string(),
            image_paths: vec![],
            focus_json: None,
        },
    )
    .await
    .expect("turn 1");
    assert_eq!(turn1.turn_seq, 1);

    let turn2 = send_turn_impl(
        &state,
        &thr.thread_id,
        TurnInput {
            text: "Second turn".to_string(),
            image_paths: vec![],
            focus_json: Some(json!({ "file": "lib.rs" })),
        },
    )
    .await
    .expect("turn 2");
    assert_eq!(turn2.turn_seq, 2);

    let forked = fork_thread_impl(
        &state,
        &thr.thread_id,
        &turn1.user_node_id,
        Some("Forked at turn 1".to_string()),
    )
    .expect("fork");
    assert_ne!(forked.thread_id, thr.thread_id);
    assert!(forked.active_leaf_id.is_some());

    let forked_count: i64 = state
        .db
        .with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM thread_nodes WHERE thread_id = ?1",
                params![forked.thread_id],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .expect("count forked nodes");
    assert_eq!(forked_count, 1);
}

#[tokio::test]
async fn telemetry_overview_separates_output_and_reasoning_and_lists_endpoints() {
    let state = AppState::in_memory().expect("in_memory");
    seed_workspace(&state, "ws_v", "video");
    let thr = create_thread_impl(
        &state,
        CreateThreadSpec {
            workspace_id: "ws_v".to_string(),
            studio_id: "video".to_string(),
            role_id: "video_director".to_string(),
            title: "Telemetry".to_string(),
            track: ExecutionTrack::Native {
                pool_id: "pool_api_sticky".to_string(),
                model: "gpt-5.4".to_string(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
        },
    )
    .await
    .expect("create thread");

    let other = create_thread_impl(&state, spec("ws_v", "video"))
        .await
        .unwrap();
    state
            .db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO pool_endpoints (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                     VALUES ('ep_1', 'pool_api_sticky', 'llm_api', 'openai_responses', 'https://api.openai.com/v1', 'keychain:meridian/oai', '{\"models\":[\"gpt-5.4\"]}', 100, 4, 1, 1000, 1000)",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO telemetry_llm_calls (id, dedupe_key, workspace_id, studio_id, thread_id, purpose, track_kind, pool_id, endpoint_id, model, input_tokens, output_tokens, reasoning_tokens, cost_usd, cost_source, created_at_ms)
                     VALUES ('c_1', 'resp_1', 'ws_v', 'video', ?1, 'main', 'native', 'pool_api_sticky', 'ep_1', 'gpt-5.4', 1000, 200, 500, 0.05, 'list_price', 1500)",
                    params![thr.thread_id],
                )?;
                conn.execute(
                    "INSERT INTO telemetry_media_jobs (job_id, workspace_id, studio_id, thread_id, pack, operation, pool_id, endpoint_id, driver_id, status, cost_usd, created_at_ms)
                     VALUES ('m_1', 'ws_v', 'video', ?1, 'generation', 'gen_video', 'pool_media', 'ep_ark', 'ark', 'ambiguous', 0.0, 1600)",
                    params![thr.thread_id],
                )?;
                conn.execute("INSERT INTO telemetry_llm_calls
                    SELECT 'c_2','resp_2',workspace_id,studio_id,?1,parent_thread_id,deliverable_id,workflow_phase,
                           purpose,track_kind,pool_id,endpoint_id,model,300,42,10,7,11,ttft_ms,stream_duration_ms,
                           stream_tok_per_sec,context_json,1.0,cost_source,created_at_ms FROM telemetry_llm_calls WHERE id='c_1'",
                    [&other.thread_id])?;
                conn.execute("UPDATE telemetry_media_jobs SET cost_usd=0.25 WHERE job_id='m_1'", [])?;
                Ok(())
            })
            .expect("seed telemetry & endpoint");

    let endpoints = list_pool_endpoints_impl(&state).expect("list endpoints");
    assert_eq!(endpoints.len(), 1);
    assert_eq!(endpoints[0].endpoint.models, vec!["gpt-5.4"]);

    let overview = get_telemetry_overview_impl(&state, None).expect("telemetry overview");
    assert_eq!(overview.llm_call_count, 2);
    assert_eq!(overview.total_output_tokens, 207);
    assert_eq!(overview.total_reasoning_tokens, 511);
    assert!(overview.session.is_none());
    assert!(
        serde_json::to_value(&overview)
            .unwrap()
            .get("session_llm_call_count")
            .is_none()
    );
    let scoped = get_telemetry_overview_impl(&state, Some(&other.thread_id)).unwrap();
    assert_eq!(scoped.total_cost_usd, overview.total_cost_usd);
    let view = serde_json::to_value(scoped).unwrap();
    assert_eq!(view["session_thread_id"], other.thread_id);
    assert_eq!(view["session_llm_call_count"], 1);
    assert_eq!(view["session_input_tokens"], 300);
    assert_eq!(view["session_cache_read_tokens"], 42);
    assert_eq!(view["session_output_tokens"], 7);
    assert_eq!(view["session_reasoning_tokens"], 11);
    assert_eq!(view["session_cost_usd"], 1.0);
    let first = get_telemetry_overview_impl(&state, Some(&thr.thread_id))
        .unwrap()
        .session
        .unwrap();
    assert_eq!(first.session_cost_usd, 0.30);
    let empty = get_telemetry_overview_impl(&state, Some("no-calls"))
        .unwrap()
        .session
        .unwrap();
    assert_eq!(empty.session_llm_call_count, 0);
    assert_eq!(empty.session_cost_usd, 0.0);
    assert_eq!(overview.ambiguous_media_jobs, 1);
}

fn spec(ws: &str, studio: &str) -> CreateThreadSpec {
    CreateThreadSpec {
        workspace_id: ws.into(),
        studio_id: studio.into(),
        role_id: "director".into(),
        title: "Review".into(),
        parent_thread_id: None,
        track: ExecutionTrack::Native {
            pool_id: "pool_api".into(),
            model: "model".into(),
            reasoning_effort: None,
        },
    }
}

#[tokio::test]
async fn studio_commands_check_workspace_root_thread_and_role_before_dispatch() {
    let state = AppState::in_memory().unwrap();
    for studio in ["video", "code"] {
        let ws = format!("ws_{studio}");
        seed_workspace(&state, &ws, studio);
        let thr = create_thread_impl(&state, spec(&ws, studio)).await.unwrap();
        let registered = StudioSessionCtx {
            studio_id: studio.into(),
            workspace_id: ws.clone(),
            root_path: registered_root(&state, &ws, studio).unwrap(),
            thread_id: thr.thread_id,
            role_id: "director".into(),
            focus_json: None,
        };
        let call = ToolCall {
            call_id: "read".into(),
            name: (if studio == "video" {
                "vw_node_read"
            } else {
                "code_read"
            })
            .into(),
            arguments: json!({"path":"notes.txt"}),
        };
        for ctx in [
            StudioSessionCtx {
                workspace_id: "absent".into(),
                ..registered.clone()
            },
            StudioSessionCtx {
                root_path: std::env::temp_dir(),
                ..registered.clone()
            },
            StudioSessionCtx {
                role_id: "other".into(),
                ..registered.clone()
            },
            StudioSessionCtx {
                studio_id: "other".into(),
                ..registered.clone()
            },
        ] {
            let result = if studio == "video" {
                video_call_tool_impl(&state, ctx, call.clone()).await
            } else {
                code_call_tool_impl(&state, ctx, call.clone()).await
            };
            assert!(matches!(
                result,
                Err(CommandError::NotFound(_) | CommandError::InvalidArgument(_))
            ));
        }
    }
}

#[tokio::test]
async fn write_conflict_precedes_worker_call_and_completion_releases_the_lease() {
    use os_governance::LeaseManager;
    use studio_video_bridge::{MockTransport, VideoStudioBridge, VideoWorkerConfig};
    let mut state = AppState::in_memory().unwrap();
    seed_workspace(&state, "ws", "video");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    state
        .db
        .relink_workspace("ws", root.to_str().unwrap(), now_ms())
        .unwrap();
    let t1 = create_thread_impl(&state, spec("ws", "video"))
        .await
        .unwrap();
    let t2 = create_thread_impl(&state, spec("ws", "video"))
        .await
        .unwrap();
    let mock = MockTransport::new().with_result(
        "studio/call_tool",
        json!({"ok":true, "content":[{"hash":"x"}], "wrote_targets":["notes.txt"]}),
    );
    state.video_studio = std::sync::Arc::new(VideoStudioBridge::with_mock(
        VideoWorkerConfig::default(),
        mock.clone(),
    ));
    let ctx = StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws".into(),
        root_path: registered_root(&state, "ws", "video").unwrap(),
        thread_id: t2.thread_id,
        role_id: "director".into(),
        focus_json: None,
    };
    let call = ToolCall {
        call_id: "write".into(),
        name: "vw_node_write".into(),
        arguments: json!({"path":"notes.txt","text":"hello"}),
    };
    let key = "video:file:notes.txt";
    state
        .lease_manager
        .acquire(key, &t1.thread_id, "video", 30_000)
        .await
        .unwrap();
    let error = video_call_tool_impl(&state, ctx.clone(), call.clone())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("LEASE_CONFLICT"));
    let alias = ToolCall {
        arguments: json!({"path":"./notes.txt","text":"hello"}),
        ..call.clone()
    };
    assert!(matches!(
        video_call_tool_impl(&state, ctx.clone(), alias).await,
        Err(CommandError::Conflict(_))
    ));
    assert_eq!(mock.call_count().await, 0);
    assert_eq!(
        state.lease_manager.get(key).unwrap().unwrap().holder_thread,
        t1.thread_id
    );
    state
        .lease_manager
        .release(key, &t1.thread_id)
        .await
        .unwrap();

    assert!(
        video_call_tool_impl(&state, ctx.clone(), call.clone())
            .await
            .unwrap()
            .ok
    );
    assert_eq!(mock.call_count().await, 1);
    assert!(state.lease_manager.get(key).unwrap().is_none());
    mock.with_error("studio/call_tool", -32602, "stale revision");
    assert!(!video_call_tool_impl(&state, ctx, call).await.unwrap().ok);
    assert!(state.lease_manager.get(key).unwrap().is_none());
}

#[tokio::test]
async fn code_write_respects_an_existing_file_lease() {
    use os_governance::LeaseManager;
    let state = AppState::in_memory().unwrap();
    seed_workspace(&state, "repo", "code");
    let holder = create_thread_impl(&state, spec("repo", "code"))
        .await
        .unwrap();
    let writer = create_thread_impl(&state, spec("repo", "code"))
        .await
        .unwrap();
    state
        .lease_manager
        .acquire("code:file:notes.txt", &holder.thread_id, "code", 30_000)
        .await
        .unwrap();
    let result = code_call_tool_impl(
        &state,
        StudioSessionCtx {
            studio_id: "code".into(),
            workspace_id: "repo".into(),
            root_path: registered_root(&state, "repo", "code").unwrap(),
            thread_id: writer.thread_id,
            role_id: "director".into(),
            focus_json: None,
        },
        ToolCall {
            call_id: "write".into(),
            name: "code_write".into(),
            arguments: json!({"path":"notes.txt","content":"hello"}),
        },
    )
    .await;
    assert!(matches!(result, Err(CommandError::Conflict(_))));
    assert_eq!(
        state
            .lease_manager
            .get("code:file:notes.txt")
            .unwrap()
            .unwrap()
            .holder_thread,
        holder.thread_id
    );
}

#[test]
fn event_constants_and_command_payload_serialization() {
    assert_eq!(EVENT_ATTENTION_UPDATED, "os://attention-updated");
    assert_eq!(EVENT_RUNTIME_EVENT, "os://runtime-event");
    assert_eq!(EVENT_TELEMETRY_UPDATED, "os://telemetry-updated");

    let turn_evt = RuntimeEvent::TurnStarted {
        thread_id: "thr_1".to_string(),
        turn_id: "turn_1".to_string(),
        parent_node_id: None,
        track: ExecutionTrack::ExternalCli {
            backend: CliBackend::Codex,
            pool_id: "pool_codex".to_string(),
            model: Some("gpt-6.2-astra".to_string()),
            reasoning_effort: Some("max".to_string()),
        },
    };
    let json_val = serde_json::to_value(&turn_evt).expect("serialize RuntimeEvent");
    assert_eq!(json_val["type"], "turn_started");
    assert_eq!(json_val["track"]["track"], "external_cli");
}

#[tokio::test]
async fn resolving_one_confirmed_job_keeps_its_sibling_blocked() {
    use os_pool::{EndpointOutcome, PoolEndpointStore};

    let state = AppState::in_memory().expect("in_memory");
    let ep = PoolEndpoint {
        id: "ep_ark_media".to_string(),
        pool_id: "pool_media_drivers".to_string(),
        endpoint_kind: EndpointKind::MediaDriver {
            driver_id: "ark".to_string(),
            base_url: Some("https://ark.cn-beijing.volces.com/api/v3".to_string()),
        },
        credential_ref: "keychain:ark".to_string(),
        models: vec!["doubao-seedance-1.5".to_string()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    };
    PoolEndpointStore::upsert_endpoint(&state.db, &ep).expect("upsert endpoint");
    assert!(state.pool_router.add_endpoint(ep));

    let mut notification = state.attention_updates.subscribe();
    let mut ids = Vec::new();
    for job in ["j1", "j2"] {
        state
            .pool_router
            .try_record_outcome(
                "ep_ark_media",
                EndpointOutcome::Ambiguous {
                    job_id: job.into(),
                    detail: "HTTP 504 after submit".into(),
                },
            )
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), notification.recv())
            .await
            .expect("persisting an alert must wake the forwarder")
            .unwrap();
        let pushed = take_attention_updates(&state.db).unwrap();
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].payload_json["job_id"], job);
        assert_eq!(pushed[0].status, "pending");
        ids.push(pushed[0].id.clone());
    }
    for invalid in [
        Value::Null,
        json!({}),
        json!({"approved":"true"}),
        json!({"decision":"retry"}),
    ] {
        assert!(matches!(
            resolve_attention_item_impl(&state, &ids[0], invalid),
            Err(CommandError::InvalidArgument(_))
        ));
    }
    assert_eq!(list_attention_queue_impl(&state, None).unwrap().len(), 2);
    assert!(state.pool_router.is_job_fail_closed("j1"));

    // Older malformed alerts must not release an entire endpoint.
    state
        .db
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO attention_queue
                SELECT 'missing-job', studio_id, workspace_id, thread_id, kind, priority, summary,
                    json_remove(payload_json,'$.job_id'), status, created_at_ms, NULL
                FROM attention_queue WHERE id=?1",
                [&ids[0]],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(resolve_attention_item_impl(&state, "missing-job", json!({"approved":true})).is_err());
    assert!(state.pool_router.is_job_fail_closed("j2"));
    assert!(state.pool_router.is_job_fail_closed("j1"));

    let decision = json!({"decision":"confirmed_not_billed"});
    let resolved = resolve_attention_item_impl(&state, &ids[0], decision.clone()).unwrap();
    assert_eq!(resolved.payload_json["resolution"], decision);
    assert_eq!(resolved.status, "resolved");
    resolve_attention_item_impl(&state, &ids[0], decision).unwrap();
    assert!(!state.pool_router.is_job_fail_closed("j1"));
    assert!(state.pool_router.is_job_fail_closed("j2"));
    assert!(state.pool_router.is_pool_fail_closed("pool_media_drivers"));
    assert_eq!(
        state.db.attention_item(&ids[1]).unwrap().unwrap().status,
        "pending"
    );
    assert_eq!(
        get_telemetry_overview_impl(&state, None)
            .unwrap()
            .ambiguous_media_jobs,
        1
    );
    resolve_attention_item_impl(&state, &ids[1], json!({"approved":false})).unwrap();
    assert!(!state.pool_router.is_pool_fail_closed("pool_media_drivers"));
}

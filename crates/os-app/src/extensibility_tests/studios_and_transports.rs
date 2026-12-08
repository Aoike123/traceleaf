use super::*;

#[tokio::test]
async fn third_studio_research_roundtrips_turns_ipc_and_reopen() {
    let base = ext_temp_dir("research-e2e");
    let db_path = base.join("meridian.sqlite");
    let data_dir = base.join("data");
    let ws_root = base.join("research-ws");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&ws_root).unwrap();

    let writes = Arc::new(Mutex::new(Vec::new()));
    let mut role_tools = HashMap::new();
    role_tools.insert(
        ("research".into(), "analyst".into()),
        ["research_fetch".into(), "research_save_note".into()]
            .into_iter()
            .collect(),
    );

    let step1_tool_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"r1\",\"function\":{\"name\":\"research_save_note\",\"arguments\":\"{\\\"note\\\":\\\"finding 1\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_owned();
    let step2_done_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"research complete\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_owned();

    let thread_id = {
        let app = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig::default(),
            AppOptions {
                data_dir: Some(data_dir.clone()),
                extra_studios: vec![Arc::new(ResearchStudio {
                    writes: writes.clone(),
                })],
                extra_role_tools: role_tools.clone(),
                extra_llm_protocols: vec![(
                    "research_alias".into(),
                    os_runtime::wire::WireFamily::OpenaiCompletions,
                )],
                allow_local_test_endpoint: true,
                transport: Some(Arc::new(QueueTransport(Mutex::new(VecDeque::from([
                    step1_tool_sse,
                    step2_done_sse,
                ]))))),
                ..Default::default()
            },
        )
        .unwrap();

        let ws = app
            .register_workspace(
                "research",
                ws_root.to_str().unwrap(),
                Some("Research".into()),
            )
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let probe_server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let len = stream.read(&mut request).await.unwrap();
            assert!(request[..len].starts_with(b"GET /v1/models "));
            stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 11\r\n\r\n{\"data\":[]}").await.unwrap();
        });
        app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_res".into(),
            pool_id: "pool_res".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::Unknown("research_alias".into()),
                base_url,
            },
            credential_ref: "cred_res".into(),
            models: vec!["gpt-5.4".into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("sk-res".into()),
        })
        .await
        .unwrap();

        assert!(app.probe_pool_endpoint("ep_res").await.unwrap().ok);
        probe_server.await.unwrap();

        let thr = app
            .create_thread(CreateThreadSpec {
                workspace_id: ws.id.clone(),
                studio_id: "research".into(),
                role_id: "analyst".into(),
                title: "Dossier".into(),
                track: ExecutionTrack::Native {
                    pool_id: "pool_res".into(),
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
        let mut rx = app.runtime().subscribe();
        let turn = app
            .send_turn(
                &thr.thread_id,
                TurnInput {
                    text: "summarize".into(),
                    image_paths: vec![],
                    focus_json: None,
                },
            )
            .await
            .unwrap();
        let status = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let RuntimeEvent::TurnCompleted {
                    turn_id, status, ..
                } = rx.recv().await.unwrap()
                    && turn_id == turn.turn_id
                {
                    break status;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(status, TurnFinishStatus::Completed);
        assert_eq!(writes.lock().unwrap().as_slice(), ["finding 1"]);

        // Direct IPC studio_call_tool validates and executes READ & WRITE tools cleanly.
        let read_res = app
            .studio_call_tool(
                "research",
                StudioSessionCtx {
                    studio_id: "research".into(),
                    workspace_id: ws.id.clone(),
                    root_path: ws_root.clone(),
                    thread_id: thr.thread_id.clone(),
                    role_id: "analyst".into(),
                    focus_json: None,
                },
                ToolCall {
                    call_id: "ipc-r1".into(),
                    name: "research_fetch".into(),
                    arguments: json!({"topic": "ab-12"}),
                },
            )
            .await
            .unwrap();
        assert!(read_res.ok);

        let _ = app.shutdown().await;
        thr.thread_id
    };

    // Reopen disk DB with 3rd studio re-registered and confirm persisted thread history recovers.
    let app2 = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_dir),
            extra_studios: vec![Arc::new(ResearchStudio { writes })],
            extra_role_tools: role_tools,
            ..Default::default()
        },
    )
    .unwrap();
    let history = app2.list_thread_nodes(&thread_id).await.unwrap();
    assert_eq!(history.thread.studio_id, "research");
    assert!(history.nodes.len() >= 2);
    let _ = app2.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn switch_track_and_create_thread_enforce_pin_contract_vectors() {
    let base = ext_temp_dir("switch-track-pin");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(base.join("data")),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace("video", ws_root.to_str().unwrap(), None)
        .await
        .unwrap();

    // Creating a thread with contradicting pinned_pool_id and track must fail with Conflict.
    let bad_create = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "bad pin".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_b".into(),
                model: "m".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: Some(UsagePriority::Pinned {
                pool_id: "pool_a".into(),
            }),
            usage_priority_explicit: Some(true),
            pinned_pool_id: Some("pool_a".into()),
        })
        .await;
    assert!(matches!(bad_create, Err(AppError::Conflict(_))));

    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id,
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "pinned".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_a".into(),
                model: "m".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: Some(UsagePriority::Pinned {
                pool_id: "pool_a".into(),
            }),
            usage_priority_explicit: Some(true),
            pinned_pool_id: Some("pool_a".into()),
        })
        .await
        .unwrap();

    // Switching to incompatible pool without unpin_pool=true returns Conflict.
    let conflict = app
        .switch_track(
            &thr.thread_id,
            ExecutionTrack::Native {
                pool_id: "pool_b".into(),
                model: "m".into(),
                reasoning_effort: None,
            },
            Some(false),
        )
        .await;
    assert!(matches!(conflict, Err(AppError::Conflict(_))));

    // Switching to compatible singleton Adaptive on pool_a with unpin_pool=false preserves pin.
    let kept = app
        .switch_track(
            &thr.thread_id,
            ExecutionTrack::Adaptive {
                pool_chain: vec!["pool_a".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(kept.pinned_pool_id.as_deref(), Some("pool_a"));

    // Passing unpin_pool=true clears pinned_pool_id even on a compatible target.
    let cleared_compatible = app
        .switch_track(
            &thr.thread_id,
            ExecutionTrack::Native {
                pool_id: "pool_a".into(),
                model: "m".into(),
                reasoning_effort: None,
            },
            Some(true),
        )
        .await
        .unwrap();
    assert!(cleared_compatible.pinned_pool_id.is_none());
    assert_eq!(cleared_compatible.usage_priority, UsagePriority::Matrix);
    assert!(cleared_compatible.usage_priority_explicit);
    assert_eq!(
        cleared_compatible.track,
        ExecutionTrack::Native {
            pool_id: "pool_a".into(),
            model: "m".into(),
            reasoning_effort: None,
        }
    );

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn duplicate_builtin_studio_id_rejects_startup() {
    let original = MeridianApp::in_memory().unwrap();
    let result = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            extra_studios: vec![original.video_studio().clone()],
            ..Default::default()
        },
    );
    assert!(matches!(result, Err(AppError::InvalidArgument(msg)) if msg.contains("video")));
}

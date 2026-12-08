use super::*;

#[tokio::test]
async fn orchestrator_role_on_agy_cli_delegates_sync_and_async_to_worker() {
    let agy_tools = Arc::new(Mutex::new(Vec::new()));
    let codex_tools = Arc::new(Mutex::new(Vec::new()));
    let sync_reply = Arc::new(Mutex::new(None));
    let async_start_reply = Arc::new(Mutex::new(None));
    let async_status_reply = Arc::new(Mutex::new(None));
    let async_wait_reply = Arc::new(Mutex::new(None));

    let resolver = Arc::new(StaticResolver {
        default_track: native(),
        by_pool: HashMap::from([("api".into(), native()), ("cli".into(), cli())]),
    });

    let launcher = Arc::new(DelegationCliLauncher::new([
        (
            CliBackend::Agy,
            CliMcpScript::AgyOrchestrator {
                listed_tools: agy_tools.clone(),
                sync_reply: sync_reply.clone(),
                async_start_reply: async_start_reply.clone(),
                async_status_reply: async_status_reply.clone(),
                async_wait_reply: async_wait_reply.clone(),
            },
        ),
        (
            CliBackend::Codex,
            CliMcpScript::InspectAndReply {
                listed_tools: codex_tools.clone(),
                attempt_delegate: false,
                delegate_reply: Arc::new(Mutex::new(None)),
                reply_text: "codex worker done".into(),
            },
        ),
    ]));

    let f = Fixture::configured(
        vec![Ok(chat("native worker done"))],
        false,
        |cfg, cli_orch, _| {
            cfg.delegation_resolver = Some(resolver);
            cli_orch.launcher = launcher;
        },
    );

    let parent =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "orchestrator".into(),
            title: "agy-orchestrator".into(),
            track: ExecutionTrack::ExternalCli {
                backend: CliBackend::Agy,
                pool_id: "agy".into(),
                model: None,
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

    let mut rx = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&parent.thread_id, input("coordinate"))
            .await
            .unwrap();
    let (_, status) = finish_turn(&mut rx, &turn).await;
    assert_eq!(
        status,
        TurnFinishStatus::Completed,
        "{:?}",
        f.rt.turn_error(&parent.thread_id, &turn)
    );

    let listed = agy_tools.lock().unwrap().clone();
    for tool_name in DELEGATION_TOOL_NAMES {
        assert!(
            listed.contains(&(*tool_name).to_owned()),
            "missing {tool_name} in {listed:?}"
        );
    }

    let sync_raw = sync_reply.lock().unwrap().clone().unwrap();
    assert_eq!(sync_raw["result"]["isError"], false);
    let sync_json = parse_mcp_json(&sync_raw);
    assert_eq!(sync_json["status"], "completed");
    assert_eq!(sync_json["text"], "native worker done");
    assert!(sync_json["error"].is_null());
    let native_child_id = sync_json["child_thread_id"].as_str().unwrap().to_owned();
    let native_snap = f.rt.thread_snapshot(&native_child_id).await.unwrap();
    assert_eq!(
        native_snap.parent_thread_id.as_deref(),
        Some(parent.thread_id.as_str())
    );
    assert_eq!(native_snap.depth, 1);

    let start_raw = async_start_reply.lock().unwrap().clone().unwrap();
    assert_eq!(start_raw["result"]["isError"], false);
    let start_json = parse_mcp_json(&start_raw);
    assert_eq!(start_json["status"], "running");
    let codex_child_id = start_json["child_thread_id"].as_str().unwrap().to_owned();

    let status_raw = async_status_reply.lock().unwrap().clone().unwrap();
    assert_eq!(status_raw["result"]["isError"], false);

    let wait_raw = async_wait_reply.lock().unwrap().clone().unwrap();
    assert_eq!(wait_raw["result"]["isError"], false);
    let wait_json = parse_mcp_json(&wait_raw);
    assert_eq!(wait_json["child_thread_id"], codex_child_id);
    assert_eq!(wait_json["status"], "completed");
    assert_eq!(wait_json["text"], "codex worker done");
    assert!(wait_json["error"].is_null());

    let codex_snap = f.rt.thread_snapshot(&codex_child_id).await.unwrap();
    assert_eq!(
        codex_snap.parent_thread_id.as_deref(),
        Some(parent.thread_id.as_str())
    );
    assert_eq!(codex_snap.depth, 1);

    let child_tools = codex_tools.lock().unwrap().clone();
    for tool_name in DELEGATION_TOOL_NAMES {
        assert!(
            !child_tools.contains(&(*tool_name).to_owned()),
            "child unexpectedly saw {tool_name}"
        );
    }
}
#[tokio::test]
async fn anti_recursion_blocks_delegation_at_max_depth() {
    let child_cli_tools = Arc::new(Mutex::new(Vec::new()));
    let child_delegate_reply = Arc::new(Mutex::new(None));

    let resolver = Arc::new(StaticResolver {
        default_track: native(),
        by_pool: HashMap::new(),
    });
    let launcher = Arc::new(DelegationCliLauncher::new([(
        CliBackend::Codex,
        CliMcpScript::InspectAndReply {
            listed_tools: child_cli_tools.clone(),
            attempt_delegate: true,
            delegate_reply: child_delegate_reply.clone(),
            reply_text: "depth-1 reply".into(),
        },
    )]));

    let f = Fixture::configured(
        vec![
            Ok(ev(json!({
                "choices": [{
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_rec",
                            "function": {
                                "name": "os_delegate",
                                "arguments": "{\"role_id\":\"worker\",\"prompt\":\"recurse\"}"
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            })) + "data: [DONE]\n\n"),
            Ok(chat("blocked")),
        ],
        false,
        |cfg, cli_orch, _| {
            cfg.delegation_resolver = Some(resolver.clone());
            cli_orch.launcher = launcher;
        },
    );

    let parent =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "orchestrator".into(),
            title: "depth-0".into(),
            track: native(),
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Child created at depth == max_depth (1), even with role_id = "orchestrator".
    let cli_child =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "orchestrator".into(),
            title: "depth-1-cli".into(),
            track: cli(),
            employee_id: None,
            parent_thread_id: Some(parent.thread_id.clone()),
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    assert_eq!(
        f.rt.thread_snapshot(&cli_child.thread_id)
            .await
            .unwrap()
            .depth,
        1
    );

    let mut rx = f.rt.subscribe();
    let cli_turn =
        f.rt.send_turn(&cli_child.thread_id, input("try delegate"))
            .await
            .unwrap();
    assert_eq!(
        finish_turn(&mut rx, &cli_turn).await.1,
        TurnFinishStatus::Completed
    );

    let listed = child_cli_tools.lock().unwrap().clone();
    for tool_name in DELEGATION_TOOL_NAMES {
        assert!(
            !listed.contains(&(*tool_name).to_owned()),
            "depth-1 child saw {tool_name}"
        );
    }
    let attempted = child_delegate_reply.lock().unwrap().clone().unwrap();
    assert!(
        attempted["error"]["message"]
            .as_str()
            .unwrap()
            .contains("allowlist")
    );

    // Native child at depth == max_depth (1) also does not receive os_delegate* tools and is rejected.
    let native_child =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "orchestrator".into(),
            title: "depth-1-native".into(),
            track: native(),
            employee_id: None,
            parent_thread_id: Some(parent.thread_id.clone()),
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let native_turn =
        f.rt.send_turn(&native_child.thread_id, input("try native delegate"))
            .await
            .unwrap();
    assert_eq!(
        finish_turn(&mut rx, &native_turn).await.1,
        TurnFinishStatus::Completed
    );

    let native_tool_names: Vec<String> = {
        let reqs = f.transport.requests.lock().unwrap();
        reqs[0].1["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
            .collect()
    };
    for tool_name in DELEGATION_TOOL_NAMES {
        assert!(
            !native_tool_names.iter().any(|n| n == tool_name),
            "native depth-1 saw {tool_name}"
        );
    }
    let transcript = f.rt.transcript(&native_child.thread_id).unwrap();
    assert!(transcript.messages.iter().any(|m| matches!(
        m,
        CanonicalMessage::Tool { call, result }
            if call.name == "os_delegate" && !result.ok
    )));

    // Direct plugin check at depth == max_depth also rejects call_tool.
    let wrapped = OrchestratedStudioPlugin::new(
        f.studio.clone(),
        f.rt.weak(),
        resolver,
        DelegationPolicy::default(),
        1,
        CancellationToken::new(),
    );
    let mut c = ctx();
    c.role_id = "orchestrator".into();
    c.thread_id = native_child.thread_id.clone();
    assert!(
        wrapped
            .list_tools(&c)
            .await
            .unwrap()
            .iter()
            .all(|t| !DELEGATION_TOOL_NAMES.contains(&t.name.as_str()))
    );
    let err = wrapped
        .call_tool(
            &c,
            ToolCall {
                call_id: "direct".into(),
                name: "os_delegate".into(),
                arguments: json!({"role_id": "worker", "prompt": "x"}),
            },
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("depth limit"));
}

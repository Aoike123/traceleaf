use super::*;

#[tokio::test]
async fn peer_symmetry_native_orchestrator_delegates_to_cli_worker() {
    let child_tools = Arc::new(Mutex::new(Vec::new()));
    let resolver = Arc::new(StaticResolver {
        default_track: cli(),
        by_pool: HashMap::new(),
    });
    let launcher = Arc::new(DelegationCliLauncher::new([(
        CliBackend::Codex,
        CliMcpScript::InspectAndReply {
            listed_tools: child_tools.clone(),
            attempt_delegate: false,
            delegate_reply: Arc::new(Mutex::new(None)),
            reply_text: "cli worker result".into(),
        },
    )]));

    let tool_call_stream = ev(json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": "call_del_1",
                    "function": {
                        "name": "os_delegate",
                        "arguments": serde_json::to_string(&json!({
                            "role_id": "worker",
                            "prompt": "execute via cli"
                        })).unwrap()
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }]
    })) + "data: [DONE]\n\n";

    let f = Fixture::configured(
        vec![
            Ok(tool_call_stream),
            Ok(chat("native orchestrator complete")),
        ],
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
            title: "native-orchestrator".into(),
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

    let mut rx = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&parent.thread_id, input("delegate"))
            .await
            .unwrap();
    assert_eq!(
        finish_turn(&mut rx, &turn).await.1,
        TurnFinishStatus::Completed
    );

    let exposed_names: Vec<String> = {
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
            exposed_names.iter().any(|n| n == tool_name),
            "missing {tool_name} on Native orchestrator"
        );
    }

    let transcript = f.rt.transcript(&parent.thread_id).unwrap();
    let tool_msg = transcript
        .messages
        .iter()
        .find_map(|m| match m {
            CanonicalMessage::Tool { call, result } if call.name == "os_delegate" => Some(result),
            _ => None,
        })
        .expect("os_delegate tool result in transcript");
    assert!(tool_msg.ok);
    assert_eq!(tool_msg.content[0]["status"], "completed");
    assert_eq!(tool_msg.content[0]["text"], "cli worker result");

    let child_id = tool_msg.content[0]["child_thread_id"].as_str().unwrap();
    let child_snap = f.rt.thread_snapshot(child_id).await.unwrap();
    assert_eq!(
        child_snap.parent_thread_id.as_deref(),
        Some(parent.thread_id.as_str())
    );
    assert_eq!(child_snap.depth, 1);

    let child_listed = child_tools.lock().unwrap().clone();
    for tool_name in DELEGATION_TOOL_NAMES {
        assert!(!child_listed.contains(&(*tool_name).to_owned()));
    }
}
#[tokio::test]
async fn non_orchestrator_role_does_not_receive_delegation_tools() {
    let cli_tools = Arc::new(Mutex::new(Vec::new()));
    let cli_delegate_reply = Arc::new(Mutex::new(None));
    let resolver = Arc::new(StaticResolver {
        default_track: native(),
        by_pool: HashMap::new(),
    });
    let launcher = Arc::new(DelegationCliLauncher::new([(
        CliBackend::Codex,
        CliMcpScript::InspectAndReply {
            listed_tools: cli_tools.clone(),
            attempt_delegate: true,
            delegate_reply: cli_delegate_reply.clone(),
            reply_text: "editor reply".into(),
        },
    )]));

    let f = Fixture::configured(
        vec![Ok(chat("native editor reply"))],
        false,
        |cfg, cli_orch, _| {
            cfg.delegation_resolver = Some(resolver);
            cli_orch.launcher = launcher;
        },
    );

    // Depth-0 "editor" on Native
    let native_editor =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "native-editor".into(),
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
    let mut rx = f.rt.subscribe();
    let t1 =
        f.rt.send_turn(&native_editor.thread_id, input("edit"))
            .await
            .unwrap();
    assert_eq!(
        finish_turn(&mut rx, &t1).await.1,
        TurnFinishStatus::Completed
    );

    let native_names: Vec<String> = {
        let reqs = f.transport.requests.lock().unwrap();
        reqs[0].1["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
            .collect()
    };
    for tool_name in DELEGATION_TOOL_NAMES {
        assert!(!native_names.iter().any(|n| n == tool_name));
    }

    // Depth-0 "editor" on CLI
    let cli_editor =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "cli-editor".into(),
            track: cli(),
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let t2 =
        f.rt.send_turn(&cli_editor.thread_id, input("edit"))
            .await
            .unwrap();
    assert_eq!(
        finish_turn(&mut rx, &t2).await.1,
        TurnFinishStatus::Completed
    );

    let cli_listed = cli_tools.lock().unwrap().clone();
    for tool_name in DELEGATION_TOOL_NAMES {
        assert!(!cli_listed.contains(&(*tool_name).to_owned()));
    }
    let attempted = cli_delegate_reply.lock().unwrap().clone().unwrap();
    assert!(
        attempted["error"]["message"]
            .as_str()
            .unwrap()
            .contains("allowlist")
    );
}

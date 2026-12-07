use super::*;
use crate::delegation::{DELEGATION_TOOL_NAMES, OrchestratedStudioPlugin};
use std::collections::HashMap;

#[tokio::test]
async fn updated_subagent_policy_changes_the_tools_offered_to_the_next_turn() {
    let f = Fixture::configured(
        vec![Ok(chat("first")), Ok(chat("second"))],
        false,
        |cfg, _, _| {
            cfg.delegation_resolver = Some(Arc::new(StaticResolver {
                default_track: native(),
                by_pool: HashMap::new(),
            }));
            cfg.delegation_policy.enabled_roles.insert("editor".into());
        },
    );
    let thread = f.thread(native()).await;
    let mut events = f.rt.subscribe();
    for policy in ["always", "off"] {
        f.db.with_conn(|conn| {
            conn.execute(
                "UPDATE execution_guardrails SET subagent_policy=?1 WHERE id=1",
                [policy],
            )?;
            Ok(())
        })
        .unwrap();
        let turn = f.rt.send_turn(&thread, input("work")).await.unwrap();
        assert_eq!(
            finish(&mut events, &turn).await.1,
            TurnFinishStatus::Completed
        );
    }
    let requests = f.transport.requests.lock().unwrap();
    let has_delegate = |body: &Value| {
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "os_delegate_start")
    };
    assert!(has_delegate(&requests[0].1));
    assert!(!has_delegate(&requests[1].1));
}

async fn finish_turn(
    rx: &mut broadcast::Receiver<RuntimeEvent>,
    target_turn_id: &str,
) -> (String, TurnFinishStatus) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let RuntimeEvent::TurnCompleted {
                turn_id,
                node_id,
                status,
                ..
            } = rx.recv().await.unwrap()
                && turn_id == target_turn_id
            {
                return (node_id, status);
            }
        }
    })
    .await
    .expect("turn completion")
}

struct StaticResolver {
    default_track: ExecutionTrack,
    by_pool: HashMap<String, ExecutionTrack>,
}

#[tokio::test]
async fn cancelling_parent_propagates_to_delegated_child_and_releases_leases() {
    let cleanup_studio = Arc::new(Studio {
        block_tool: true.into(),
        ..Default::default()
    });
    let leases = Arc::new(Leases::default());
    let delegate_stream = ev(json!({"choices":[{
        "delta":{"tool_calls":[{"index":0, "id":"delegate",
            "function":{"name":"os_delegate","arguments":json!({"role_id":"worker","prompt":"wait"}).to_string()}
        }]},
        "finish_reason":"tool_calls"
    }]}))
        + "data: [DONE]\n\n";
    let child_tool_stream = tool_stream();
    let f = Fixture::configured(
        vec![Ok(delegate_stream), Ok(child_tool_stream)],
        false,
        |cfg, cli, _| {
            cfg.studios.insert("studio".into(), cleanup_studio.clone());
            cli.leases = leases.clone();
            cfg.delegation_resolver = Some(Arc::new(StaticResolver {
                default_track: native(),
                by_pool: HashMap::new(),
            }));
            cfg.delegation_policy.enabled_roles.insert("editor".into());
        },
    );
    let parent = f.thread(native()).await;
    let mut events = f.rt.subscribe();
    let parent_turn = f.rt.send_turn(&parent, input("delegate")).await.unwrap();
    let child = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let RuntimeEvent::ToolCallStarted { thread_id, .. } = events.recv().await.unwrap()
                && thread_id != parent
            {
                break thread_id;
            }
        }
    })
    .await
    .unwrap();
    assert!(leases.held.lock().unwrap().contains("resource:a"));

    f.rt.cancel(&parent).await.unwrap();
    let mut parent_status = None;
    let mut child_status = None;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while parent_status.is_none() || child_status.is_none() {
            if let RuntimeEvent::TurnCompleted {
                thread_id,
                turn_id,
                status,
                ..
            } = events.recv().await.unwrap()
            {
                if thread_id == parent && turn_id == parent_turn {
                    parent_status = Some(status);
                } else if thread_id == child {
                    child_status = Some(status);
                }
            }
        }
    })
    .await
    .expect("both parent and child turns must complete with cancellation");
    assert_eq!(parent_status, Some(TurnFinishStatus::Cancelled));
    assert_eq!(child_status, Some(TurnFinishStatus::Cancelled));
    assert!(
        f.rt.thread_snapshot(&child)
            .await
            .unwrap()
            .active_turn_id
            .is_none()
    );
    assert!(leases.held.lock().unwrap().is_empty());
    f.rt.shutdown().await;
}

#[tokio::test]
async fn sync_delegate_completes_on_one_endpoint_with_one_permit() {
    let delegate = ev(json!({"choices":[{
        "delta":{"tool_calls":[{"index":0,"id":"delegate","function":{
            "name":"os_delegate","arguments":json!({"role_id":"worker","prompt":"child"}).to_string()
        }}]},
        "finish_reason":"tool_calls"
    }]}))
        + "data: [DONE]\n\n";
    let f = Fixture::configured(
        vec![
            Ok(delegate),
            Ok(chat("child finished")),
            Ok(chat("parent finished")),
        ],
        false,
        |cfg, cli, _| {
            cfg.delegation_resolver = Some(Arc::new(StaticResolver {
                default_track: native(),
                by_pool: HashMap::new(),
            }));
            cli.pool = Arc::new(os_pool::ManagedPoolRouter::new([PoolEndpoint {
                id: "only".into(),
                pool_id: "api".into(),
                endpoint_kind: EndpointKind::LlmApi {
                    protocol: LlmProtocol::OpenaiCompletions,
                    base_url: "https://only.example".into(),
                },
                credential_ref: String::new(),
                models: vec!["m".into()],
                weight: 1,
                max_concurrency: 1,
                enabled: true,
            }]));
        },
    );
    let parent =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "orchestrator".into(),
            title: "single endpoint".into(),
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
    let mut events = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&parent.thread_id, input("delegate"))
            .await
            .unwrap();
    let (_, status) = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        finish_turn(&mut events, &turn),
    )
    .await
    .expect("synchronous delegation held the only endpoint permit");
    assert_eq!(status, TurnFinishStatus::Completed);
    assert!(f.rt.transcript(&parent.thread_id).unwrap().messages.iter().any(|m|
        matches!(m, CanonicalMessage::Tool { result, .. } if result.ok && result.content[0]["text"] == "child finished")
    ));
}

#[async_trait]
impl DelegationResolver for StaticResolver {
    async fn resolve(&self, req: &DelegationResolveReq) -> Result<DelegationTarget, RuntimeError> {
        let track = req
            .pool_id
            .as_deref()
            .and_then(|pool| self.by_pool.get(pool))
            .cloned()
            .unwrap_or_else(|| self.default_track.clone());
        Ok(DelegationTarget {
            studio_id: req.studio_id.clone(),
            workspace_id: req.workspace_id.clone(),
            role_id: req.role_id.clone(),
            employee_id: req.employee_id.clone(),
            track,
        })
    }
}

#[derive(Clone)]
enum CliMcpScript {
    AgyOrchestrator {
        listed_tools: Arc<Mutex<Vec<String>>>,
        sync_reply: Arc<Mutex<Option<Value>>>,
        async_start_reply: Arc<Mutex<Option<Value>>>,
        async_status_reply: Arc<Mutex<Option<Value>>>,
        async_wait_reply: Arc<Mutex<Option<Value>>>,
    },
    InspectAndReply {
        listed_tools: Arc<Mutex<Vec<String>>>,
        attempt_delegate: bool,
        delegate_reply: Arc<Mutex<Option<Value>>>,
        reply_text: String,
    },
}

struct DelegationCliLauncher {
    scripts: Mutex<HashMap<String, CliMcpScript>>,
}

impl DelegationCliLauncher {
    fn new(scripts: impl IntoIterator<Item = (CliBackend, CliMcpScript)>) -> Self {
        let mut map = HashMap::new();
        for (backend, script) in scripts {
            map.insert(backend.driver_id().to_owned(), script);
        }
        Self {
            scripts: Mutex::new(map),
        }
    }
}

struct DelegationCliIo {
    queue: VecDeque<Value>,
    mcp: crate::mcp_http::TestClient,
    script: Option<CliMcpScript>,
}

#[async_trait]
impl CliLauncher for DelegationCliLauncher {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        let script = self
            .scripts
            .lock()
            .unwrap()
            .get(c.backend.driver_id())
            .cloned();
        Ok(Box::new(DelegationCliIo {
            queue: VecDeque::new(),
            mcp: c.test_client.clone(),
            script,
        }))
    }
}

async fn mcp_session(
    mcp: &crate::mcp_http::TestClient,
) -> Result<(Option<String>, Vec<String>), RuntimeError> {
    let (_, session) = mcp
        .post(
            json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{}}),
            None,
        )
        .await?;
    let (list_res, _) = mcp
        .post(
            json!({"jsonrpc":"2.0","method":"tools/list","id":2,"params":{}}),
            session.as_deref(),
        )
        .await?;
    let names = list_res["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect();
    Ok((session, names))
}

async fn mcp_call(
    mcp: &crate::mcp_http::TestClient,
    session: Option<&str>,
    id: u64,
    name: &str,
    arguments: Value,
) -> Result<Value, RuntimeError> {
    let (res, _) = mcp
        .post(
            json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "id": id,
                "params": {
                    "name": name,
                    "arguments": arguments
                }
            }),
            session,
        )
        .await?;
    Ok(res)
}

fn parse_mcp_json(res: &Value) -> Value {
    let text = res["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}

impl DelegationCliIo {
    async fn run_script(&mut self) -> Result<String, RuntimeError> {
        let Some(script) = self.script.clone() else {
            return Ok("reply".into());
        };
        let (session, tools) = mcp_session(&self.mcp).await?;
        match script {
            CliMcpScript::AgyOrchestrator {
                listed_tools,
                sync_reply,
                async_start_reply,
                async_status_reply,
                async_wait_reply,
            } => {
                *listed_tools.lock().unwrap() = tools;
                let sync_res = mcp_call(
                    &self.mcp,
                    session.as_deref(),
                    3,
                    "os_delegate",
                    json!({
                        "role_id": "worker",
                        "prompt": "sync native work",
                        "pool_id": "api"
                    }),
                )
                .await?;
                *sync_reply.lock().unwrap() = Some(sync_res);

                let start_res = mcp_call(
                    &self.mcp,
                    session.as_deref(),
                    4,
                    "os_delegate_start",
                    json!({
                        "role_id": "worker",
                        "prompt": "async codex work",
                        "pool_id": "cli"
                    }),
                )
                .await?;
                let child_id = parse_mcp_json(&start_res)["child_thread_id"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                *async_start_reply.lock().unwrap() = Some(start_res);

                let status_res = mcp_call(
                    &self.mcp,
                    session.as_deref(),
                    5,
                    "os_delegate_status",
                    json!({ "child_thread_id": child_id }),
                )
                .await?;
                *async_status_reply.lock().unwrap() = Some(status_res);

                let wait_res = mcp_call(
                    &self.mcp,
                    session.as_deref(),
                    6,
                    "os_delegate_wait",
                    json!({ "child_thread_id": child_id }),
                )
                .await?;
                *async_wait_reply.lock().unwrap() = Some(wait_res);
                Ok("orchestrator finished".into())
            }
            CliMcpScript::InspectAndReply {
                listed_tools,
                attempt_delegate,
                delegate_reply,
                reply_text,
            } => {
                *listed_tools.lock().unwrap() = tools;
                if attempt_delegate {
                    let res = mcp_call(
                        &self.mcp,
                        session.as_deref(),
                        3,
                        "os_delegate",
                        json!({
                            "role_id": "worker",
                            "prompt": "grandchild attempt"
                        }),
                    )
                    .await?;
                    *delegate_reply.lock().unwrap() = Some(res);
                }
                Ok(reply_text)
            }
        }
    }
}

#[async_trait]
impl CliIo for DelegationCliIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        let id = &f["id"];
        match f["method"].as_str().unwrap_or("") {
            "initialized" => {}
            "initialize" => self.queue.push_back(json!({"id": id, "result": {}})),
            "session/new" => self
                .queue
                .push_back(json!({"id": id, "result": {"sessionId": "s"}})),
            "session/prompt" => {
                let text = self.run_script().await?;
                self.queue.push_back(json!({
                    "method": "session/update",
                    "params": {
                        "sessionId": "s",
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": text}
                        }
                    }
                }));
                self.queue
                    .push_back(json!({"id": id, "result": {"stopReason": "end_turn"}}));
            }
            "thread/start" => self
                .queue
                .push_back(json!({"id": id, "result": {"thread": {"id": "session"}}})),
            "turn/start" => {
                let text = self.run_script().await?;
                self.queue
                    .push_back(json!({"id": id, "result": {"turn": {"id": "t"}}}));
                self.queue.push_back(json!({
                    "method": "item/agentMessage/delta",
                    "params": {"delta": text}
                }));
                self.queue.push_back(json!({
                    "method": "turn/completed",
                    "params": {"turn": {"id": "t", "status": "completed"}}
                }));
            }
            "turn/steer" => self.queue.push_back(
                json!({"id": id, "error": {"code": -32600, "message": "turn already completed"}}),
            ),
            other => panic!("unexpected CLI frame {other}: {f}"),
        }
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        self.queue
            .pop_front()
            .ok_or_else(|| error("delegation cli script exhausted"))
    }
}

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

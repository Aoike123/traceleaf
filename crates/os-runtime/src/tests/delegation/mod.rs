use super::*;
use crate::delegation::{DELEGATION_TOOL_NAMES, OrchestratedStudioPlugin};
use std::collections::HashMap;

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

mod orchestrator_and_depth;
mod peer_and_role;
mod policy_and_cancellation;

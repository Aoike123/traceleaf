// Rust guideline compliant 2026-10-09

use super::*;
use os_pool::{
    CliBackend, EndpointHealth, EndpointKind, LlmProtocol, ManagedPoolRouter, PoolEndpoint,
    PoolSelection, QuotaGuardRegistry, QuotaWindowKind,
};
use std::collections::VecDeque;
use tokio::sync::broadcast;

struct ScriptBody(Option<Vec<u8>>);

#[async_trait]
impl WireBody for ScriptBody {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        Ok(self.0.take())
    }
}

enum ScriptStep {
    Sse(String),
    HttpStatus(u16),
    QuotaExhausted {
        resets_at_ms: Option<i64>,
        window: QuotaWindowKind,
    },
    Protocol(String),
}

#[derive(Default)]
struct ScriptTransport {
    steps: Mutex<VecDeque<ScriptStep>>,
    seen_urls: Mutex<Vec<String>>,
    seen_bodies: Mutex<Vec<Value>>,
}

#[async_trait]
impl WireTransport for ScriptTransport {
    async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
        self.seen_urls.lock().unwrap().push(request.url.clone());
        self.seen_bodies.lock().unwrap().push(request.body.clone());
        let Some(step) = self.steps.lock().unwrap().pop_front() else {
            return Err(WireError::Protocol(
                "mock script transport exhausted".into(),
            ));
        };
        match step {
            ScriptStep::Sse(body) => Ok(Box::new(ScriptBody(Some(body.into_bytes())))),
            ScriptStep::HttpStatus(status) => Err(WireError::Http {
                status,
                retry_after_ms: None,
            }),
            ScriptStep::QuotaExhausted {
                resets_at_ms,
                window,
            } => Err(WireError::QuotaExhausted {
                resets_at_ms,
                window,
            }),
            ScriptStep::Protocol(msg) => Err(WireError::Protocol(msg)),
        }
    }
}

struct FailingCliLauncher;

#[async_trait]
impl CliLauncher for FailingCliLauncher {
    async fn launch(&self, _config: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        Err(RuntimeError::Internal("cli binary missing in PATH".into()))
    }
}

#[derive(Clone)]
struct AdaptiveCliBehavior {
    mcp_write_then_status: Option<u16>,
    reply_text: String,
}

struct AdaptiveCliIo {
    queue: VecDeque<Value>,
    mcp: crate::mcp_http::TestClient,
    behavior: AdaptiveCliBehavior,
    seen_prompts: Arc<Mutex<Vec<String>>>,
}

struct SharedPromptCliLauncher {
    behavior: AdaptiveCliBehavior,
    launches: AtomicUsize,
    seen_prompts: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl CliLauncher for SharedPromptCliLauncher {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(AdaptiveCliIo {
            queue: VecDeque::new(),
            mcp: c.test_client.clone(),
            behavior: self.behavior.clone(),
            seen_prompts: self.seen_prompts.clone(),
        }))
    }
}

#[async_trait]
impl CliIo for AdaptiveCliIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        let id = &f["id"];
        match f["method"].as_str().unwrap_or("") {
            "initialized" => {}
            "initialize" => self.queue.push_back(json!({"id": id, "result": {}})),
            "thread/start" => self
                .queue
                .push_back(json!({"id": id, "result": {"thread": {"id": "cli-sess"}}})),
            "turn/start" => {
                if let Some(prompt) = f.pointer("/params/input/0/text").and_then(Value::as_str) {
                    self.seen_prompts.lock().unwrap().push(prompt.to_owned());
                }
                if let Some(status) = self.behavior.mcp_write_then_status {
                    let (_, session) = self
                        .mcp
                        .post(
                            json!({"jsonrpc": "2.0", "method": "initialize", "id": 1, "params": {}}),
                            None,
                        )
                        .await?;
                    let (res, _) = self
                        .mcp
                        .post(
                            json!({
                                "jsonrpc": "2.0",
                                "method": "tools/call",
                                "id": 2,
                                "params": {"name": "write", "arguments": {"file": "a"}}
                            }),
                            session.as_deref(),
                        )
                        .await?;
                    assert_eq!(
                        res["result"]["isError"], false,
                        "unexpected MCP error: {res}"
                    );
                    self.queue.push_back(json!({
                        "id": id,
                        "error": {"code": status, "message": format!("HTTP {status}")}
                    }));
                } else {
                    self.queue
                        .push_back(json!({"id": id, "result": {"turn": {"id": "t1"}}}));
                    self.queue.push_back(json!({
                        "method": "item/agentMessage/delta",
                        "params": {"delta": self.behavior.reply_text}
                    }));
                    self.queue.push_back(json!({
                        "method": "turn/completed",
                        "params": {"turn": {"id": "t1", "status": "completed"}}
                    }));
                }
            }
            other => panic!("unexpected CLI frame {other}: {f}"),
        }
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        self.queue
            .pop_front()
            .ok_or_else(|| error("adaptive cli script exhausted"))
    }
}

fn chat_with_tool_call(id: &str, name: &str, args: Value) -> String {
    let delta = json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string(),
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }]
    });
    format!(
        "data: {delta}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":3}}}}\n\ndata: [DONE]\n\n"
    )
}

async fn collect_until_finish(
    rx: &mut broadcast::Receiver<RuntimeEvent>,
    turn_id: &str,
) -> (TurnFinishStatus, Vec<RuntimeEvent>) {
    let mut events = Vec::new();
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let ev = rx.recv().await.unwrap();
            events.push(ev.clone());
            if let RuntimeEvent::TurnCompleted {
                turn_id: ref tid,
                status,
                ..
            } = ev
                && tid == turn_id
            {
                return status;
            }
        }
    })
    .await
    .expect("turn completion within 5s");
    (status, events)
}

mod native_delegation_and_steer;
mod rotation_and_retry;
mod stream_rotation;
mod write_and_quota;

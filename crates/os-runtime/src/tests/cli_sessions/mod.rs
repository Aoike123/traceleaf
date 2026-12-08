use super::*;

struct DriverPoolRouter {
    endpoint: PoolEndpoint,
    secret: Option<String>,
}

#[async_trait]
impl PoolRouter for DriverPoolRouter {
    async fn acquire(
        &self,
        _req: PoolAcquireRequest,
        _cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        let permit = Arc::new(Semaphore::new(1)).acquire_owned().await.unwrap();
        Ok(PoolLease::new(
            self.endpoint.clone(),
            self.secret.clone().map(Into::into),
            permit,
        ))
    }

    fn report(&self, _endpoint_id: &str, _outcome: EndpointOutcome) {}
}

struct AcpHostAuthMock {
    frames: Arc<Mutex<Vec<Value>>>,
    permission_replies: Arc<Mutex<Vec<Value>>>,
    saw_host_auth_mode: Arc<std::sync::atomic::AtomicBool>,
}

struct AcpHostAuthIo {
    queue: VecDeque<Value>,
    frames: Arc<Mutex<Vec<Value>>>,
    permission_replies: Arc<Mutex<Vec<Value>>>,
    mcp: crate::mcp_http::TestClient,
    sent_permissions: bool,
    host_auth: bool,
}

#[async_trait]
impl CliLauncher for AcpHostAuthMock {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        let host_auth = c.driver.auth_mode == os_pool::CliAuthMode::HostAuth;
        if host_auth {
            self.saw_host_auth_mode.store(true, Ordering::SeqCst);
        }
        Ok(Box::new(AcpHostAuthIo {
            queue: VecDeque::new(),
            frames: self.frames.clone(),
            permission_replies: self.permission_replies.clone(),
            mcp: c.test_client.clone(),
            sent_permissions: false,
            host_auth,
        }))
    }
}

#[async_trait]
impl CliIo for AcpHostAuthIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        self.frames.lock().unwrap().push(f.clone());
        if let Some(method) = f["method"].as_str() {
            let id = &f["id"];
            match method {
                "initialize" => {
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 1,
                            "authMethods": [{ "id": "oauth-personal", "name": "Google" }]
                        }
                    }));
                }
                "authenticate" => {
                    if self.host_auth {
                        panic!("HostAuth ACP must skip interactive authenticate");
                    }
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {}
                    }));
                }
                "session/new" => {
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": "acp-sess-1",
                            "models": { "currentModelId": "gemini-4-neon-high" }
                        }
                    }));
                }
                "session/prompt" => {
                    if !self.sent_permissions {
                        self.sent_permissions = true;
                        // 1) Trusted studio MCP tool call
                        self.queue.push_back(json!({
                            "jsonrpc": "2.0",
                            "id": 9001,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": "acp-sess-1",
                                "toolCall": {
                                    "toolCallId": "tc-studio",
                                    "_meta": { "antigravity": { "mcp": { "server_name": "studio" } } }
                                },
                                "options": [
                                    { "optionId": "allow-1", "kind": "allow_once" },
                                    { "optionId": "reject-1", "kind": "reject_once" }
                                ]
                            }
                        }));
                        // 2) Untrusted external tool call
                        self.queue.push_back(json!({
                            "jsonrpc": "2.0",
                            "id": 9002,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": "acp-sess-1",
                                "toolCall": {
                                    "toolCallId": "tc-shell",
                                    "title": "bash"
                                },
                                "options": [
                                    { "optionId": "allow-2", "kind": "allow_once" },
                                    { "optionId": "reject-2", "kind": "reject_once" }
                                ]
                            }
                        }));
                    }
                    let (_, session) = self
                        .mcp
                        .post(
                            json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{}}),
                            None,
                        )
                        .await?;
                    let _ = self
                        .mcp
                        .post(
                            json!({"jsonrpc":"2.0","method":"tools/call","id":2,"params":{"name":"read","arguments":{}}}),
                            session.as_deref(),
                        )
                        .await?;
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "acp-sess-1",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": "agy acp reply" }
                            }
                        }
                    }));
                    self.queue.push_back(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "stopReason": "end_turn" }
                    }));
                }
                _ => panic!("unexpected ACP frame {f}"),
            }
        } else if f.get("id").is_some() {
            self.permission_replies.lock().unwrap().push(f);
        }
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        self.queue
            .pop_front()
            .ok_or_else(|| error("acp mock exhausted"))
    }
}

struct DshHeadlessMock {
    prompts: Arc<Mutex<Vec<Value>>>,
    saw_api_secret: Arc<Mutex<Option<String>>>,
}

struct DshHeadlessIo {
    queue: VecDeque<Value>,
    prompts: Arc<Mutex<Vec<Value>>>,
    secret_val: Option<String>,
}

#[async_trait]
impl CliLauncher for DshHeadlessMock {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        *self.saw_api_secret.lock().unwrap() =
            c.api_secret.as_ref().map(|s| s.as_str().to_string());
        Ok(Box::new(DshHeadlessIo {
            queue: VecDeque::new(),
            prompts: self.prompts.clone(),
            secret_val: c.api_secret.as_ref().map(|s| s.as_str().to_string()),
        }))
    }
}

#[async_trait]
impl CliIo for DshHeadlessIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        assert_eq!(f["type"], "dsh_prompt");
        self.prompts.lock().unwrap().push(f);
        let secret_leak = self.secret_val.clone().unwrap_or_default();
        self.queue.push_back(json!({
            "type": "session",
            "session_id": "dsh-sess-99"
        }));
        self.queue.push_back(json!({
            "type": "text_delta",
            "delta": format!("dsh reply with {secret_leak}")
        }));
        self.queue.push_back(json!({
            "type": "done",
            "ok": true
        }));
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        self.queue
            .pop_front()
            .ok_or_else(|| error("dsh headless mock exhausted"))
    }
}

struct VerifySteerContinueMock {
    frames: Arc<Mutex<Vec<Value>>>,
    steer_sent: Arc<tokio::sync::Notify>,
}

struct VerifySteerContinueIo {
    queue: VecDeque<Value>,
    frames: Arc<Mutex<Vec<Value>>>,
    steer_sent: Arc<tokio::sync::Notify>,
    pending_recv: bool,
}

#[async_trait]
impl CliLauncher for VerifySteerContinueMock {
    async fn launch(&self, _c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        Ok(Box::new(VerifySteerContinueIo {
            queue: VecDeque::new(),
            frames: self.frames.clone(),
            steer_sent: self.steer_sent.clone(),
            pending_recv: false,
        }))
    }
}

#[async_trait]
impl CliIo for VerifySteerContinueIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        self.frames.lock().unwrap().push(f.clone());
        let id = &f["id"];
        match f["method"].as_str().unwrap_or("") {
            "initialized" => {}
            "initialize" => self.queue.push_back(json!({"id": id, "result": {}})),
            "thread/start" => self
                .queue
                .push_back(json!({"id": id, "result": {"thread": {"id": "session"}}})),
            "turn/start" => {
                self.queue
                    .push_back(json!({"id": id, "result": {"turn": {"id": "turn-active-1"}}}));
                self.queue.push_back(json!({
                    "method": "turn/completed",
                    "params": {"turn": {"id": "turn-active-1", "status": "completed"}}
                }));
            }
            "turn/steer" => {
                // Codex accepts verify steer and continues inside the existing turn without a new turn/started.
                self.queue
                    .push_back(json!({"id": id, "result": {"turnId": "turn-active-1"}}));
                self.pending_recv = true;
                self.steer_sent.notify_waiters();
            }
            "turn/interrupt" => {}
            other => panic!("unexpected frame {other}: {f}"),
        }
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        if let Some(frame) = self.queue.pop_front() {
            return Ok(frame);
        }
        if self.pending_recv {
            std::future::pending::<()>().await;
        }
        Err(error("verify steer mock exhausted"))
    }
}

mod auth_and_drivers;
mod cancellation_and_guards;
mod handoff_and_sessions;
mod lifecycle_and_claim;

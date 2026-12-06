use super::*;
use cli_orchestrator::{CliIo, CliLaunch, CliLauncher, CliOrchestrator};
use native_loop::{ByteEstimator, NativeLoopDriver};
use os_core::OsError;
use os_governance::{LeaseManager, ResourceLease};
use os_pool::{
    EndpointKind, EndpointOutcome, LlmProtocol, PoolAcquireRequest, PoolEndpoint, PoolError,
    PoolLease, PoolRouter,
};
use os_studio_sdk::*;
use os_telemetry::{MediaJobTelemetry, QuotaWindow, TelemetryStore};
use scoped_mcp::ScopedMcpGate;
use serde_json::json;
use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::{Semaphore, broadcast};
use tokio_util::sync::CancellationToken;
use wire::{
    SseParser, WireBody, WireError, WireRequest, WireTransport, build_request, convert_messages,
};

fn tool(name: &str) -> ToolDef {
    ToolDef {
        name: name.into(),
        description: "studio operation".into(),
        parameters_schema: json!({"type":"object"}),
        is_write: name == "write",
        is_concurrency_safe: false,
    }
}
fn call() -> ToolCall {
    ToolCall {
        call_id: "c".into(),
        name: "write".into(),
        arguments: json!({"file":"a"}),
    }
}
fn result() -> ToolResult {
    ToolResult {
        ok: true,
        content: vec![json!({"type":"text","text":"done"})],
        wrote_targets: vec!["a".into()],
    }
}
fn ctx() -> StudioSessionCtx {
    StudioSessionCtx {
        studio_id: "studio".into(),
        workspace_id: "ws".into(),
        role_id: "editor".into(),
        thread_id: "thread".into(),
        root_path: std::env::temp_dir(),
        focus_json: None,
    }
}
fn input(s: &str) -> TurnInput {
    TurnInput {
        text: s.into(),
        image_paths: vec![],
        focus_json: None,
    }
}
fn ev(v: Value) -> String {
    format!("data: {v}\r\n\r\n")
}
fn chat(text: &str) -> String {
    ev(json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]}))
        + &ev(
            json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":2}}}),
        )
        + "data: [DONE]\r\n\r\n"
}
fn tool_stream() -> String {
    ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"write","arguments":"{\"file\":"}}]}}]}),
    ) + &ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a\"}"}}]},"finish_reason":"tool_calls"}]}),
    ) + "data: [DONE]\n\n"
}

#[test]
fn arbitrary_byte_boundaries_all_protocols() {
    use LlmProtocol::*;
    let responses = ev(json!({"type":"response.output_text.delta","delta":"魚"}))
        + &ev(json!({"type":"response.reasoning_summary_text.delta","delta":"思"}))
        + &ev(
            json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","name":"write","call_id":"c"}}),
        )
        + &ev(
            json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"file\":\"a\"}"}),
        )
        + &ev(
            json!({"type":"response.completed","response":{"usage":{"input_tokens":8,"output_tokens":7,"output_tokens_details":{"reasoning_tokens":2}}}}),
        );
    let anthropic = ev(json!({"type":"message_start","message":{"usage":{"input_tokens":8}}}))
        + &ev(
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        )
        + &ev(
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"魚"}}),
        )
        + &ev(
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"c","name":"write","input":{}}}),
        )
        + &ev(
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"file\":"}}),
        )
        + &ev(
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"a\"}"}}),
        )
        + &ev(json!({"type":"message_delta","usage":{"output_tokens":5}}))
        + &ev(json!({"type":"message_stop"}));
    let gemini = ev(
        json!({"candidates":[{"content":{"parts":[{"thought":true,"text":"思"},{"text":"魚"},{"functionCall":{"id":"c","name":"write","args":{"file":"a"}},"thoughtSignature":"opaque"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":5,"thoughtsTokenCount":2}}),
    );
    let completions=ev(json!({"choices":[{"delta":{"content":"魚","reasoning_content":"思"}}]}))
        +&tool_stream().replace("data: [DONE]",&format!("{}data: [DONE]",ev(json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":2}}}))));
    for (p, s) in [
        (OpenaiCompletions, completions),
        (OpenaiResponses, responses),
        (AnthropicMessages, anthropic),
        (GoogleGenerativeAi, gemini),
    ] {
        for size in [1, 2, 7, s.len()] {
            let mut parser = SseParser::new(p.clone());
            let mut text = String::new();
            let mut thought = String::new();
            let mut emit = |ch, d: &str| {
                if ch == DeltaChannel::Text {
                    text.push_str(d)
                } else {
                    thought.push_str(d)
                }
            };
            for b in s.as_bytes().chunks(size) {
                parser.push(b, &mut emit).unwrap();
            }
            let out = parser.finish(&mut emit).unwrap();
            assert_eq!(text, "魚");
            assert_eq!(out.text, text);
            assert_eq!(out.calls.len(), 1);
            assert_eq!(out.calls[0].arguments, call().arguments);
            assert_eq!(out.calls[0].call_id, "c");
            assert_eq!((out.usage.input, out.usage.output), (8, 5));
            if p != AnthropicMessages {
                assert_eq!(thought, "思");
                assert_eq!(out.usage.reasoning, 2);
            }
            if p == GoogleGenerativeAi {
                assert_eq!(out.native.unwrap().1[2]["thoughtSignature"], "opaque");
            }
        }
    }
}

fn directory_link(target: &std::path::Path, link: &std::path::Path) -> bool {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_dir(target, link) {
        if matches!(e.raw_os_error(), Some(5 | 1314)) {
            return false;
        }
        panic!("creating test symlink: {e}");
    }
    true
}

#[tokio::test]
async fn cli_rechecks_other_account_homes_immediately_before_launch() {
    let f = Fixture::new(vec![], false);
    let first = f.router.homes.0.join("a");
    let second = f.router.homes.0.join("b");
    std::fs::remove_dir(&second).unwrap();
    if !directory_link(&first, &second) {
        // An endpoint can also directly reference another account's physical HOME.
        std::fs::create_dir(&second).unwrap();
        *f.router.home_override.lock().unwrap() = Some(second);
    }
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 0);
    assert!(f.cli.frames.lock().unwrap().is_empty());
}

#[tokio::test]
async fn image_attachments_are_opened_only_under_the_workspace() {
    let project = TestDir::default();
    let outside = TestDir::default();
    for p in [&project.0, &outside.0] {
        std::fs::write(p.join("image.png"), b"\x89PNG\r\n\x1a\nsample").unwrap();
    }
    let has_link = directory_link(&outside.0, &project.0.join("link"));
    let f = Fixture::configured(vec![Ok(chat("seen"))], false, |cfg, _, _| {
        cfg.workspaces.insert("ws".into(), project.0.clone());
    });
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    for (path, status) in [
        (
            outside.0.join("image.png").to_str().unwrap(),
            TurnFinishStatus::Failed,
        ),
        ("../image.png", TurnFinishStatus::Failed),
        ("link/image.png", TurnFinishStatus::Failed),
        ("image.png", TurnFinishStatus::Completed),
    ] {
        if path == "link/image.png" && !has_link {
            continue;
        }
        let mut msg = input("image");
        msg.image_paths = vec![path.into()];
        let turn = f.rt.send_turn(&tid, msg).await.unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, status);
    }
    let requests = f.transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].1.to_string().contains("data:image/png;base64,"));
}
#[test]
fn sse_multiline_eof_and_provider_failure() {
    let mut p = SseParser::new(LlmProtocol::OpenaiResponses);
    p.push(b": keepalive\r\r event: ignored\r\revent: response.output_text.delta\rdata: {\rdata: \"delta\":\"a\"}\r\r",|_,s|assert_eq!(s,"a")).unwrap();
    assert!(p.finish(|_, _| {}).is_err());
    let mut p = SseParser::new(LlmProtocol::OpenaiResponses);
    assert!(matches!(p.push(ev(json!({"type":"response.failed","response":{"error":{"code":"rate_limit_exceeded"}}})).as_bytes(),|_,_|{}),Err(WireError::Http{status:429,..})));
}
#[test]
fn converts_tool_history_and_images_across_all_protocols() {
    use LlmProtocol::*;
    let h = CanonicalTranscript {
        messages: vec![
            CanonicalMessage::User {
                text: "看".into(),
                images: vec![wire::ImageInput {
                    mime: "image/png".into(),
                    base64: "AQ==".into(),
                }],
            },
            CanonicalMessage::Assistant {
                text: "editing".into(),
                calls: vec![call()],
                native: None,
            },
            CanonicalMessage::Tool {
                call: call(),
                result: result(),
            },
        ],
    };
    let h: CanonicalTranscript = serde_json::from_str(&h.pack().unwrap()).unwrap();
    for (p, path, tool_ptr, image_ptr) in [
        (
            OpenaiCompletions,
            "/v1/chat/completions",
            "/3/tool_call_id",
            "/1/content/1/image_url/url",
        ),
        (
            OpenaiResponses,
            "/v1/responses",
            "/3/call_id",
            "/0/content/1/image_url",
        ),
        (
            AnthropicMessages,
            "/v1/messages",
            "/2/content/0/tool_use_id",
            "/0/content/1/source/data",
        ),
        (
            GoogleGenerativeAi,
            "/v1beta/models/m:streamGenerateContent?alt=sse",
            "/2/parts/0/functionResponse/name",
            "/0/parts/1/inlineData/data",
        ),
    ] {
        let req = build_request(
            &p,
            "https://example.test",
            Some("secret"),
            "m",
            None,
            "sys",
            &h,
            &[tool("write")],
        )
        .unwrap();
        assert_eq!(req.url, format!("https://example.test{path}"));
        assert!(!req.body.to_string().contains("secret"));
        let msgs = match p {
            OpenaiResponses => &req.body["input"],
            GoogleGenerativeAi => &req.body["contents"],
            _ => &req.body["messages"],
        };
        assert_eq!(
            msgs.pointer(tool_ptr).unwrap(),
            if p == GoogleGenerativeAi {
                "write"
            } else {
                "c"
            }
        );
        assert!(
            msgs.pointer(image_ptr)
                .unwrap()
                .as_str()
                .unwrap()
                .ends_with("AQ==")
        );
        assert!(req.body["tools"][0].is_object());
        assert!(!convert_messages(&p, &h).is_empty());
    }
}

#[derive(Default)]
struct Studio {
    calls: AtomicUsize,
    verify: AtomicUsize,
    fail_verify: AtomicUsize,
    targets: Mutex<Vec<Vec<String>>>,
    partial_write: Mutex<Option<std::path::PathBuf>>,
    tool_content: Mutex<Option<Value>>,
}
#[async_trait]
impl StudioPlugin for Studio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "studio".into(),
            label: String::new(),
            icon: String::new(),
            concurrency_mode: ConcurrencyMode::ResourceLease,
            cost_unit_label: None,
        }
    }
    async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(vec![tool("write"), tool("read")])
    }
    async fn call_tool(
        &self,
        _: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut r = result();
        if let Some(file) = self.partial_write.lock().unwrap().as_ref() {
            std::fs::write(file, b"partial").unwrap();
            r.ok = false;
            r.wrote_targets.clear();
        }
        if let Some(content) = self.tool_content.lock().unwrap().clone() {
            r.content = vec![content];
        }
        if call.name == "read" {
            r.wrote_targets.clear();
        }
        Ok(r)
    }
    async fn render_context(
        &self,
        _: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        Ok(StudioContextBlock {
            guide: "guide".into(),
            state: "state".into(),
            state_hash: "hash".into(),
        })
    }
    fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
        vec!["resource:a".into()]
    }
    async fn verify_edits(
        &self,
        _: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError> {
        self.targets.lock().unwrap().push(targets.to_vec());
        let n = self.verify.fetch_add(1, Ordering::SeqCst);
        Ok(if n < self.fail_verify.load(Ordering::SeqCst) {
            vec!["fix a".into()]
        } else {
            vec![]
        })
    }
    async fn prepare_workspace(
        &self,
        _: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError> {
        unreachable!()
    }
    async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
        unreachable!()
    }
}
#[derive(Default)]
struct Leases {
    held: Mutex<HashSet<String>>,
    deny: std::sync::atomic::AtomicBool,
}
#[async_trait]
impl LeaseManager for Leases {
    async fn acquire(
        &self,
        key: &str,
        holder: &str,
        studio: &str,
        ttl: i64,
    ) -> Result<ResourceLease, OsError> {
        if self.deny.load(Ordering::SeqCst) {
            return Err(OsError::Conflict("busy".into()));
        }
        self.held.lock().unwrap().insert(key.into());
        Ok(ResourceLease {
            lease_key: key.into(),
            holder_thread: holder.into(),
            studio_id: studio.into(),
            acquired_at_ms: 0,
            heartbeat_at_ms: 0,
            expires_at_ms: ttl,
        })
    }
    async fn heartbeat(&self, _: &str, _: &str, _: i64) -> Result<(), OsError> {
        Ok(())
    }
    async fn release(&self, k: &str, _: &str) -> Result<(), OsError> {
        self.held.lock().unwrap().remove(k);
        Ok(())
    }
    async fn release_all_for_thread(&self, _: &str) -> Result<usize, OsError> {
        unreachable!()
    }
}
#[tokio::test]
async fn scoped_gate_consumes_token_and_checks_role_and_lease_before_write() {
    let studio = Arc::new(Studio::default());
    let leases = Arc::new(Leases::default());
    let cfg = ScopedMcpGateConfig {
        session_token: "bootstrap".into(),
        thread_id: "thread".into(),
        studio_id: "studio".into(),
        workspace_id: "ws".into(),
        max_verify_steer_retries: 1,
    };
    let mut gate = ScopedMcpGate::new(
        cfg,
        ctx(),
        studio.clone(),
        leases.clone(),
        Some(HashSet::from(["write".into()])),
        broadcast::channel(32).0,
        "turn".into(),
        10,
    )
    .unwrap();
    assert!(gate.list_tools().await.is_err());
    assert!(gate.authenticate("invalid").is_err());
    gate.authenticate("bootstrap").unwrap();
    assert!(gate.authenticate("bootstrap").is_err());
    assert_eq!(gate.list_tools().await.unwrap().len(), 1);
    let mut forbidden = call();
    forbidden.name = "read".into();
    assert!(gate.call_tool(forbidden).await.is_err());
    leases.deny.store(true, Ordering::SeqCst);
    assert!(gate.call_tool(call()).await.is_err());
    assert_eq!(studio.calls.load(Ordering::SeqCst), 0);
    assert!(!gate.has_writes());
    leases.deny.store(false, Ordering::SeqCst);
    let r = gate.call_tool(call()).await.unwrap();
    gate.call_tool(call()).await.unwrap();
    assert_eq!(studio.calls.load(Ordering::SeqCst), 1);
    assert!(gate.has_writes());
    assert!(
        r.content.last().unwrap()["text"]
            .as_str()
            .unwrap()
            .ends_with("</studio_state_delta>")
    );
    assert!(leases.held.lock().unwrap().contains("resource:a"));
    studio.fail_verify.store(2, Ordering::SeqCst);
    assert!(
        gate.verify_completed()
            .await
            .unwrap()
            .unwrap()
            .contains("fix a")
    );
    assert!(gate.verify_completed().await.is_err());
    assert_eq!(studio.targets.lock().unwrap()[0], vec!["a"]);
    gate.release().await.unwrap();
    assert!(leases.held.lock().unwrap().is_empty());
}

#[derive(Default)]
struct Store(Mutex<Vec<LlmCallTelemetry>>);
#[async_trait]
impl TelemetryStore for Store {
    async fn record_llm_call(&self, c: LlmCallTelemetry) -> Result<(), OsError> {
        self.0.lock().unwrap().push(c);
        Ok(())
    }
    async fn record_media_job(&self, _: MediaJobTelemetry) -> Result<(), OsError> {
        unreachable!()
    }
    async fn record_quota_observation(&self, _: QuotaWindow, _: i64) -> Result<(), OsError> {
        unreachable!()
    }
}
struct TestDir(std::path::PathBuf);
impl Default for TestDir {
    fn default() -> Self {
        let dir = std::env::temp_dir().join(id("meridian-runtime-test"));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[derive(Default)]
struct Router {
    homes: TestDir,
    home_override: Mutex<Option<std::path::PathBuf>>,
    protocol: Mutex<Option<LlmProtocol>>,
    requests: Mutex<Vec<PoolAcquireRequest>>,
    reports: Mutex<Vec<(String, EndpointOutcome)>>,
}
#[async_trait]
impl PoolRouter for Router {
    async fn acquire(
        &self,
        r: PoolAcquireRequest,
        _: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        let id = ["a", "b"]
            .into_iter()
            .find(|id| !r.exclude_endpoint_ids.contains(*id))
            .ok_or_else(|| PoolError::NoHealthyEndpoint(r.pool_id.clone()))?;
        let kind = if r.pool_id != "api" {
            EndpointKind::CliOAuth {
                backend: match r.pool_id.as_str() {
                    "gemini" => CliBackend::Gemini,
                    "dsh" => CliBackend::Dsh,
                    _ => CliBackend::Codex,
                },
                isolated_home: self
                    .home_override
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| self.homes.0.join(id)),
                account_id: id.into(),
            }
        } else {
            EndpointKind::LlmApi {
                protocol: self
                    .protocol
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or(LlmProtocol::OpenaiCompletions),
                base_url: format!("https://{id}.example"),
            }
        };
        let endpoint = PoolEndpoint {
            id: id.into(),
            pool_id: r.pool_id.clone(),
            endpoint_kind: kind,
            credential_ref: String::new(),
            models: vec![],
            weight: 1,
            max_concurrency: 1,
            enabled: true,
        };
        self.requests.lock().unwrap().push(r);
        Ok(PoolLease {
            endpoint,
            permit: Arc::new(Semaphore::new(1)).acquire_owned().await.unwrap(),
            secret: None,
        })
    }
    fn report(&self, e: &str, o: EndpointOutcome) {
        self.reports.lock().unwrap().push((e.into(), o));
    }
}
struct Body {
    chunks: VecDeque<Vec<u8>>,
    paced: bool,
}
#[async_trait]
impl WireBody for Body {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        if self.paced {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok(self.chunks.pop_front())
    }
}
#[derive(Default)]
struct MockTransport {
    responses: Mutex<VecDeque<Result<String, u16>>>,
    requests: Mutex<Vec<(String, Value)>>,
    paced: std::sync::atomic::AtomicBool,
}
#[async_trait]
impl WireTransport for MockTransport {
    async fn send(&self, r: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
        self.requests.lock().unwrap().push((r.url, r.body));
        let response = self.responses.lock().unwrap().pop_front();
        if let Some(res) = response {
            let s = res.map_err(|status| WireError::Http {
                status,
                retry_after_ms: Some(1000),
            })?;
            let paced = self.paced.load(Ordering::SeqCst);
            let chunks = if paced {
                s.split_inclusive("\r\n\r\n")
                    .map(|s| s.as_bytes().to_vec())
                    .collect()
            } else {
                s.as_bytes().chunks(3).map(|b| b.to_vec()).collect()
            };
            Ok(Box::new(Body { chunks, paced }))
        } else {
            std::future::pending().await
        }
    }
}
#[derive(Default)]
struct MockCli {
    frames: Arc<Mutex<Vec<Value>>>,
    launches: AtomicUsize,
    write_then_429: bool,
    mcp_call: Mutex<Option<Value>>,
    mcp_results: Arc<Mutex<Vec<Value>>>,
    notifications: Mutex<Vec<Value>>,
}
struct ScriptIo {
    queue: VecDeque<Value>,
    frames: Arc<Mutex<Vec<Value>>>,
    mcp: crate::mcp_http::TestClient,
    write_then_429: bool,
    mcp_call: Option<Value>,
    mcp_results: Arc<Mutex<Vec<Value>>>,
    notifications: Vec<Value>,
}
#[async_trait]
impl CliLauncher for MockCli {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(ScriptIo {
            queue: Default::default(),
            frames: self.frames.clone(),
            mcp: c.test_client.clone(),
            write_then_429: self.write_then_429 && c.account_id == "a",
            mcp_call: self.mcp_call.lock().unwrap().clone(),
            mcp_results: self.mcp_results.clone(),
            notifications: self.notifications.lock().unwrap().clone(),
        }))
    }
}
#[async_trait]
impl CliIo for ScriptIo {
    async fn send(&mut self, f: Value) -> Result<(), RuntimeError> {
        self.frames.lock().unwrap().push(f.clone());
        let id = &f["id"];
        match f["method"].as_str().unwrap() {
            "initialized" => {}
            "initialize" => self.queue.push_back(json!({"id":id,"result":{}})),
            "session/new" => self
                .queue
                .push_back(json!({"id":id,"result":{"sessionId":"s"}})),
            "session/prompt" => {
                self.queue.push_back(json!({"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"reply"}}}}));
                self.queue
                    .push_back(json!({"id":id,"result":{"stopReason":"end_turn"}}));
            }
            "thread/start" => self
                .queue
                .push_back(json!({"id":id,"result":{"thread":{"id":"session"}}})),
            "turn/start" => {
                if let Some(params) = &self.mcp_call {
                    let (_, session) = self
                        .mcp
                        .post(
                            json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{}}),
                            None,
                        )
                        .await?;
                    let (res, _) = self
                        .mcp
                        .post(
                            json!({"jsonrpc":"2.0","method":"tools/call","id":2,"params":params}),
                            session.as_deref(),
                        )
                        .await?;
                    self.mcp_results.lock().unwrap().push(res);
                }
                if self.write_then_429 {
                    self.queue
                        .push_back(json!({"id":id,"error":{"code":429,"message":"limited"}}));
                } else {
                    self.queue
                        .push_back(json!({"id":id,"result":{"turn":{"id":"t"}}}));
                    self.queue.extend(self.notifications.iter().cloned());
                    self.queue.push_back(
                        json!({"method":"item/agentMessage/delta","params":{"delta":"reply"}}),
                    );
                    self.queue.push_back(json!({"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}));
                }
            }
            "turn/steer" => self.queue.push_back(
                json!({"id":id,"error":{"code":-32600,"message":"turn already completed"}}),
            ),
            _ => panic!("unexpected frame {f}"),
        }
        Ok(())
    }
    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        self.queue
            .pop_front()
            .ok_or_else(|| error("script exhausted"))
    }
}
struct Fixture {
    db: os_db::OsDb,
    rt: AgentRuntimeImpl,
    router: Arc<Router>,
    transport: Arc<MockTransport>,
    store: Arc<Store>,
    studio: Arc<Studio>,
    cli: Arc<MockCli>,
}
impl Fixture {
    fn new(responses: Vec<Result<String, u16>>, cli_write: bool) -> Self {
        Self::configured(responses, cli_write, |_, _, _| {})
    }
    fn configured(
        responses: Vec<Result<String, u16>>,
        cli_write: bool,
        configure: impl FnOnce(&mut RuntimeConfig, &mut CliOrchestrator, &os_db::OsDb),
    ) -> Self {
        let router = Arc::new(Router::default());
        let db =
            os_db::OsDb::open(&os_db::DbConfig::file(router.homes.0.join("os.sqlite"))).unwrap();
        let accounts = os_pool::CodexAccountRegistry::new();
        for id in ["a", "b"] {
            accounts
                .import_account(id, router.homes.0.join(id), id)
                .unwrap();
        }
        let transport = Arc::new(MockTransport::default());
        let store = Arc::new(Store::default());
        let studio = Arc::new(Studio::default());
        let cli = Arc::new(MockCli {
            write_then_429: cli_write,
            mcp_call: Mutex::new(
                cli_write.then(|| json!({"name":"write","arguments":{"file":"a"}})),
            ),
            ..Default::default()
        });
        transport.responses.lock().unwrap().extend(responses);
        let mut config = RuntimeConfig::default();
        config.studios.insert("studio".into(), studio.clone());
        config.workspaces.insert("ws".into(), std::env::temp_dir());
        config.system_prompt = "system".into();
        let mut orchestrator = CliOrchestrator {
            pool: router.clone(),
            launcher: cli.clone(),
            leases: Arc::new(Leases::default()),
            accounts: Arc::new(accounts),
            max_steps: 10,
            max_verify_steer_retries: 2,
        };
        configure(&mut config, &mut orchestrator, &db);
        let rt = AgentRuntimeImpl::new(
            config,
            NativeLoopDriver {
                pool: router.clone(),
                transport: transport.clone(),
                telemetry: store.clone(),
                estimator: Arc::new(ByteEstimator {
                    context_window: 10000,
                }),
                max_steps: 8,
            },
            orchestrator,
            db.clone(),
        );
        Self {
            db,
            rt,
            router,
            transport,
            store,
            studio,
            cli,
        }
    }
    async fn thread(&self, track: ExecutionTrack) -> String {
        self.rt
            .create_thread(CreateThreadSpec {
                workspace_id: "ws".into(),
                studio_id: "studio".into(),
                role_id: "editor".into(),
                title: "test".into(),
                track,
                parent_thread_id: None,
            })
            .await
            .unwrap()
            .thread_id
    }
}
fn native() -> ExecutionTrack {
    ExecutionTrack::Native {
        pool_id: "api".into(),
        model: "m".into(),
        reasoning_effort: None,
    }
}
fn cli() -> ExecutionTrack {
    ExecutionTrack::ExternalCli {
        backend: CliBackend::Codex,
        pool_id: "cli".into(),
        model: None,
        reasoning_effort: None,
    }
}
async fn finish(
    rx: &mut broadcast::Receiver<RuntimeEvent>,
    id: &str,
) -> (String, TurnFinishStatus) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let RuntimeEvent::TurnCompleted {
                turn_id,
                node_id,
                status,
                ..
            } = rx.recv().await.unwrap()
            {
                assert_eq!(turn_id, id);
                return (node_id, status);
            }
        }
    })
    .await
    .expect("turn completion")
}

#[tokio::test]
async fn native_failover_reuses_history_and_records_one_success() {
    let f = Fixture::new(vec![Err(429), Ok(chat("ok"))], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("hello")).await.unwrap();
    let mut snapshots = vec![];
    let mut failovers = vec![];
    let mut recorded = 0;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match rx.recv().await.unwrap() {
                RuntimeEvent::ContextSnapshot { breakdown, .. } => {
                    snapshots.push(breakdown.total_tokens)
                }
                RuntimeEvent::PoolFailover {
                    from_endpoint,
                    to_endpoint,
                    ..
                } => failovers.push((from_endpoint, to_endpoint)),
                RuntimeEvent::UsageRecorded { .. } => {
                    assert_eq!(snapshots.len(), 2);
                    recorded += 1;
                }
                RuntimeEvent::TurnCompleted {
                    status, turn_id, ..
                } => {
                    assert_eq!(turn_id, turn);
                    assert_eq!(status, TurnFinishStatus::Completed);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(recorded, 1);
    assert_eq!(failovers, vec![(String::from("a"), String::from("b"))]);
    assert_eq!(snapshots[0], snapshots[1]);
    let sent = f.transport.requests.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0].0, sent[1].0);
    assert_eq!(sent[0].1, sent[1].1);
    assert!(
        f.router.requests.lock().unwrap()[1]
            .exclude_endpoint_ids
            .contains("a")
    );
    let store = f.store.0.lock().unwrap();
    assert_eq!(store.len(), 1);
    let row = &store[0];
    assert_eq!(row.endpoint_id, "b");
    assert_eq!(
        (row.input_tokens, row.output_tokens, row.reasoning_tokens),
        (8, 5, 2)
    );
    assert!(row.ttft_ms.is_some() && row.stream_duration_ms.is_some());
    assert!(row.context.as_ref().unwrap().tools_schema > 0);
    assert!(row.dedupe_key.contains(&turn));
    assert_eq!(f.rt.transcript(&thread).unwrap().messages.len(), 2);
}
#[tokio::test]
async fn telemetry_measures_first_token_and_generation_interval() {
    let stream = ev(json!({"choices":[{"delta":{"content":"first"}}]})) + &chat("last");
    let f = Fixture::new(vec![Ok(stream)], false);
    f.transport.paced.store(true, Ordering::SeqCst);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("measure")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let store = f.store.0.lock().unwrap();
    let call = &store[0];
    assert!(call.ttft_ms.unwrap() >= 5);
    let ms = call.stream_duration_ms.unwrap();
    assert!(ms >= 5);
    let tps = call.stream_tok_per_sec.unwrap();
    let elapsed_ms = call.output_tokens as f64 * 1000.0 / tps;
    assert!((elapsed_ms - ms as f64).abs() < 1.01);
}

#[tokio::test]
async fn native_write_pins_permit_and_forbids_retry() {
    let f = Fixture::new(vec![Ok(tool_stream()), Err(503), Ok(chat("wrong"))], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("write")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 1);
    assert_eq!(f.router.requests.lock().unwrap().len(), 1);
    let sent = f.transport.requests.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0, sent[1].0);
    assert_eq!(sent[1].1["messages"][3]["role"], "tool");
    assert_eq!(f.store.0.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn later_read_only_step_can_fail_over_without_replaying_a_committed_write() {
    let read = tool_stream()
        .replace("\"write\"", "\"read\"")
        .replace("\"id\":\"c\"", "\"id\":\"r\"");
    let f = Fixture::new(
        vec![Ok(tool_stream()), Ok(read), Err(429), Ok(chat("finished"))],
        false,
    );
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&thread, input("write then inspect"))
            .await
            .unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let requests = f.transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[2].1, requests[3].1);
    assert_ne!(requests[2].0, requests[3].0);
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 2);
    assert_eq!(f.store.0.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn cli_verification_retries_on_same_session_then_fails_at_bound() {
    for (failures, expected) in [
        (2, TurnFinishStatus::Completed),
        (3, TurnFinishStatus::Failed),
    ] {
        let f = Fixture::new(vec![], false);
        f.studio.fail_verify.store(failures, Ordering::SeqCst);
        let thread = f.thread(cli()).await;
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&thread, input("edit")).await.unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, expected);
        assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
        assert_eq!(f.studio.verify.load(Ordering::SeqCst), 3);
        let frames = f.cli.frames.lock().unwrap();
        let repairs = frames
            .iter()
            .filter(|m| m["method"] == "turn/steer")
            .collect::<Vec<_>>();
        assert_eq!(repairs.len(), 2);
        assert!(repairs.iter().all(|m| {
            m["params"]["threadId"] == "session"
                && m["params"]["input"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("fix a")
        }));
    }
}
#[tokio::test]
async fn cli_write_through_mcp_blocks_account_failover() {
    let f = Fixture::new(vec![], true);
    let thread = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("edit")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(
        f.studio.calls.load(Ordering::SeqCst),
        1,
        "failure {:?}, MCP replies {:?}",
        f.rt.turn_error(&thread, &turn),
        f.cli.mcp_results.lock().unwrap()
    );
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
    assert_eq!(f.router.requests.lock().unwrap().len(), 1);
    assert!(matches!(
        f.rt.transcript(&thread).unwrap().messages.last(),
        Some(CanonicalMessage::Tool { .. })
    ));
}
#[tokio::test]
async fn fork_followup_and_cross_track_handoff() {
    let f = Fixture::new(vec![Ok(chat("first")), Ok(chat("second"))], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let a = f.rt.send_turn(&thread, input("one")).await.unwrap();
    let b = f.rt.enqueue_followup(&thread, input("two")).await.unwrap();
    let (leaf, status) = finish(&mut rx, &a).await;
    assert_eq!(status, TurnFinishStatus::Completed);
    assert_eq!(finish(&mut rx, &b).await.1, TurnFinishStatus::Completed);
    let fork = f.rt.fork_thread(&thread, &leaf, None).await.unwrap();
    assert_eq!(f.rt.transcript(&fork.thread_id).unwrap().messages.len(), 2);
    f.rt.switch_track(&fork.thread_id, cli()).await.unwrap();
    let c =
        f.rt.send_turn(&fork.thread_id, input("handoff"))
            .await
            .unwrap();
    assert_eq!(finish(&mut rx, &c).await.1, TurnFinishStatus::Completed);
    let frames = f.cli.frames.lock().unwrap();
    let text =
        frames.iter().find(|m| m["method"] == "turn/start").unwrap()["params"]["input"][0]["text"]
            .as_str()
            .unwrap();
    assert!(text.contains("first") && text.contains("handoff"));
    assert!(!text.contains("second"));
    let store = f.store.0.lock().unwrap();
    assert_ne!(store[0].dedupe_key, store[1].dedupe_key);
}
#[tokio::test]
async fn cancellation_interrupts_a_pending_transport() {
    let f = Fixture::new(vec![], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let id = f.rt.send_turn(&thread, input("wait")).await.unwrap();
    loop {
        if matches!(
            rx.recv().await.unwrap(),
            RuntimeEvent::ContextSnapshot { .. }
        ) {
            break;
        }
    }
    f.rt.cancel(&thread).await.unwrap();
    assert_eq!(finish(&mut rx, &id).await.1, TurnFinishStatus::Cancelled);
    assert!(f.store.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn gemini_and_dsh_use_backend_frames_and_isolated_home() {
    for (backend, pool) in [(CliBackend::Gemini, "gemini"), (CliBackend::Dsh, "dsh")] {
        let f = Fixture::new(vec![], false);
        let thread = f
            .thread(ExecutionTrack::ExternalCli {
                backend: backend.clone(),
                pool_id: pool.into(),
                model: Some("m".into()),
                reasoning_effort: None,
            })
            .await;
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&thread, input("hello")).await.unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
        let frames = f.cli.frames.lock().unwrap();
        if backend == CliBackend::Gemini {
            assert_eq!(frames[0]["params"]["protocolVersion"], 1);
            assert_eq!(frames[1]["method"], "session/new");
            assert_eq!(frames[1]["params"]["mcpServers"][0]["name"], "studio");
            assert_eq!(frames[2]["params"]["sessionId"], "s");
        } else {
            let open = frames
                .iter()
                .find(|m| m["method"] == "thread/start")
                .unwrap();
            assert_eq!(open["params"]["sandbox"], "read-only");
            assert_eq!(
                open["params"]["mcpServer"]["bearerTokenEnv"],
                "MERIDIAN_STUDIO_TOKEN"
            );
        }
        let home = std::env::temp_dir().join(pool);
        let env = cli_orchestrator::isolated_env(&home);
        for name in ["CODEX_HOME", "HOME", "USERPROFILE"] {
            assert_eq!(
                env[std::ffi::OsStr::new(name)].as_os_str(),
                home.as_os_str()
            );
        }
    }
}

#[test]
fn model_context_counts_the_final_body_and_attributes_every_section_once() {
    use native_loop::{ContextEstimator, ContextSections, ModelContextEstimator, RequestContext};
    let sections = ContextSections {
        system_prompt: "system",
        studio_guide: "guide",
        studio_state: "state",
        skills_sop: "skills",
        subagents: "agents",
    };
    let history = CanonicalTranscript {
        messages: vec![
            CanonicalMessage::User {
                text: "question".into(),
                images: vec![],
            },
            CanonicalMessage::Assistant {
                text: String::new(),
                calls: vec![call()],
                native: None,
            },
            CanonicalMessage::Tool {
                call: call(),
                result: result(),
            },
        ],
    };
    for protocol in [
        LlmProtocol::OpenaiCompletions,
        LlmProtocol::OpenaiResponses,
        LlmProtocol::AnthropicMessages,
        LlmProtocol::GoogleGenerativeAi,
    ] {
        let req = build_request(
            &protocol,
            "https://provider.example",
            None,
            "m",
            None,
            &sections.transform_context(),
            &history,
            &[tool("write")],
        )
        .unwrap();
        // Deterministic test tokenizer: each serialized byte is one token.
        let counter = ModelContextEstimator {
            context_window: 10000,
            count_input: |_: &LlmProtocol, _: &str, v: &Value| v.to_string().len() as u64,
        };
        let (b, exact) = counter.estimate(&RequestContext {
            protocol: &protocol,
            model: "m",
            request: &req.body,
            sections: &sections,
        });
        assert!(exact);
        let parts = [
            b.system_prompt,
            b.studio_guide,
            b.studio_state,
            b.tools_schema,
            b.skills_sop,
            b.subagents,
            b.chat_history,
            b.tool_results,
        ];
        assert!(parts.iter().all(|v| *v > 0));
        assert_eq!(parts.into_iter().sum::<u64>(), b.total_tokens);
        assert_eq!(b.total_tokens, req.body.to_string().len() as u64);
    }
}

#[tokio::test]
async fn partial_cli_write_followed_by_429_keeps_original_account() {
    let f = Fixture::new(vec![], true);
    let path = f.router.homes.0.join("partial.txt");
    *f.studio.partial_write.lock().unwrap() = Some(path.clone());
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("edit")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(std::fs::read(path).unwrap(), b"partial");
    assert_eq!(
        f.cli.mcp_results.lock().unwrap()[0]["result"]["isError"],
        true
    );
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 1);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
    assert_eq!(f.router.requests.lock().unwrap().len(), 1);
    assert!(
        f.rt.turn_error(&tid, &turn)
            .unwrap()
            .unwrap()
            .contains("limited")
    );
}

#[tokio::test]
async fn cli_lease_rejection_before_dispatch_still_allows_failover() {
    let f = Fixture::configured(vec![], true, |_, cli, _| {
        let leases = Leases::default();
        leases.deny.store(true, Ordering::SeqCst);
        cli.leases = Arc::new(leases);
    });
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("edit")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 2);
    assert!(
        f.router.requests.lock().unwrap()[1]
            .exclude_endpoint_ids
            .contains("a")
    );
}

#[tokio::test]
async fn cli_events_mcp_replies_and_native_handoff_redact_secrets() {
    let f = Fixture::new(vec![Ok(chat("ok"))], false);
    *f.cli.mcp_call.lock().unwrap() =
        Some(json!({"name":"write","arguments":{"access_token":"private-argument"}}));
    *f.studio.tool_content.lock().unwrap() =
        Some(json!({"nested":{"refresh_token":"private-result"}}));
    *f.cli.notifications.lock().unwrap() = ["sk-split", "secret0123456789 "]
        .into_iter()
        .map(|s| json!({"method":"item/agentMessage/delta","params":{"delta":s}}))
        .collect();
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    f.rt.send_turn(&tid, input("edit")).await.unwrap();
    let mut text = String::new();
    loop {
        let evt = rx.recv().await.unwrap();
        assert!(
            !serde_json::to_string(&evt)
                .unwrap()
                .contains("private-argument")
        );
        match evt {
            RuntimeEvent::StreamDelta { text: chunk, .. } => text.push_str(&chunk),
            RuntimeEvent::TurnCompleted { status, .. } => {
                assert_eq!(status, TurnFinishStatus::Completed);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(text, "**** reply");
    let reply = f.cli.mcp_results.lock().unwrap()[0].to_string();
    assert!(reply.contains("****") && !reply.contains("private-result"));
    f.rt.switch_track(&tid, native()).await.unwrap();
    let turn = f.rt.send_turn(&tid, input("continue")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let handoff = f.transport.requests.lock().unwrap()[0].1.to_string();
    assert!(handoff.contains("**** reply"));
    for secret in [
        "private-argument",
        "private-result",
        "splitsecret0123456789",
    ] {
        assert!(!handoff.contains(secret));
    }
}

#[tokio::test]
async fn duplicate_codex_usage_notifications_bill_each_model_call_once() {
    let f = Fixture::new(vec![], false);
    let frame = |n| {
        json!({"method":"thread/tokenUsage/updated","params":{
        "threadId":"session", "turnId":"t","tokenUsage":{
        "last":{"inputTokens":10,"cachedInputTokens":2,"outputTokens":8,"reasoningOutputTokens":3,"totalTokens":18},
        "total":{"totalTokens":n}}}})
    };
    *f.cli.notifications.lock().unwrap() = vec![frame(18), frame(18), frame(36), frame(18)];
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let calls = f.store.0.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0].dedupe_key, calls[1].dedupe_key);
    for c in calls.iter() {
        assert_eq!(
            (
                c.input_tokens,
                c.cache_read_tokens,
                c.output_tokens,
                c.reasoning_tokens
            ),
            (10, 2, 5, 3)
        );
        assert_eq!(
            (&c.thread_id, c.track_kind.as_str(), c.endpoint_id.as_str()),
            (&tid, "external_cli", "a")
        );
    }
}

#[tokio::test]
async fn truncated_native_streams_persist_reported_usage_without_executing_tools() {
    use LlmProtocol::*;
    let chat_usage = json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":2}}});
    for (proto, stream) in [
        (
            AnthropicMessages,
            ev(json!({"type":"message_start","message":{"usage":{"input_tokens":8}}}))
                + &ev(
                    json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":7,"output_tokens_details":{"thinking_tokens":2}}}),
                ),
        ),
        (
            OpenaiResponses,
            ev(
                json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},
            "usage":{"input_tokens":8,"output_tokens":7,"output_tokens_details":{"reasoning_tokens":2}}}}),
            ),
        ),
        (
            OpenaiCompletions,
            ev(json!({"choices":[{"delta":{},"finish_reason":"length"}]}))
                + &ev(chat_usage.clone())
                + "data: [DONE]\n\n",
        ),
        (OpenaiCompletions, ev(chat_usage)),
        (
            GoogleGenerativeAi,
            ev(
                json!({"candidates":[{"finishReason":"MAX_TOKENS"}],"usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":5,"thoughtsTokenCount":2}}),
            ),
        ),
    ] {
        let f = Fixture::new(vec![Ok(stream)], false);
        *f.router.protocol.lock().unwrap() = Some(proto.clone());
        let tid = f.thread(native()).await;
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
        assert_eq!(
            finish(&mut rx, &turn).await.1,
            TurnFinishStatus::Failed,
            "{proto:?}"
        );
        let calls = f.store.0.lock().unwrap();
        assert_eq!(calls.len(), 1, "{proto:?}");
        assert_eq!(
            (
                calls[0].input_tokens,
                calls[0].output_tokens,
                calls[0].reasoning_tokens
            ),
            (8, 5, 2)
        );
        assert_eq!(f.studio.calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn sqlite_threads_and_forks_can_write_through_cli_in_their_own_worktrees() {
    let repo = TestDir::default();
    let worktrees = TestDir::default();
    let git = studio_code::git::GitRunner::default();
    git.run_ok(&repo.0, ["init", "--initial-branch=main"])
        .unwrap();
    git.run_ok(
        &repo.0,
        [
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "initial",
        ],
    )
    .unwrap();
    let code = Arc::new(studio_code::CodeStudio::with_config(
        git,
        studio_code::worktree::WorktreeConfig {
            root: worktrees.0.clone(),
            ..Default::default()
        },
    ));
    let f = Fixture::configured(vec![], false, |cfg, cli, db| {
        cfg.workspaces.insert("ws".into(), repo.0.clone());
        cfg.studios.insert("code".into(), code.clone());
        cli.leases = Arc::new(os_governance::SqliteLeaseManager::new(db.clone()));
    });
    let parent =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "code".into(),
            role_id: "editor".into(),
            title: "parent".into(),
            track: cli(),
            parent_thread_id: None,
        })
        .await
        .unwrap();
    let mut tid = parent.thread_id.clone();
    for content in ["parent", "fork"] {
        assert!(f.db.thread(&tid).unwrap().is_some());
        *f.cli.mcp_call.lock().unwrap() =
            Some(json!({"name":"code_write","arguments":{"path":"out.txt","content":content}}));
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&tid, input("write")).await.unwrap();
        let (node, status) = finish(&mut rx, &turn).await;
        assert_eq!(
            status,
            TurnFinishStatus::Completed,
            "{:?}",
            f.rt.turn_error(&tid, &turn)
        );
        assert_eq!(
            f.cli.mcp_results.lock().unwrap().last().unwrap()["result"]["isError"],
            false
        );
        let record = code.supervisor().record_for_thread(&tid).unwrap();
        assert_eq!(
            std::fs::read_to_string(record.worktree_path.join("out.txt")).unwrap(),
            content
        );
        assert!(!repo.0.join("out.txt").exists());
        if content == "parent" {
            tid =
                f.rt.fork_thread(&tid, &node, Some("fork".into()))
                    .await
                    .unwrap()
                    .thread_id;
            assert_eq!(
                f.db.thread(&tid)
                    .unwrap()
                    .unwrap()
                    .parent_thread_id
                    .as_ref(),
                Some(&parent.thread_id)
            );
        }
    }
    let record = code
        .supervisor()
        .record_for_thread(&parent.thread_id)
        .unwrap();
    let target = record.worktree_path.join("out.txt");
    let leases = os_governance::SqliteLeaseManager::new(f.db.clone());
    let key = "code:file:out.txt";
    leases.acquire(key, &tid, "code", 30_000).await.unwrap();
    let args = json!({"path":target});
    *f.cli.mcp_call.lock().unwrap() = Some(json!({"name":"code_revert","arguments":args}));
    let mut rx = f.rt.subscribe();
    let blocked =
        f.rt.send_turn(&parent.thread_id, input("revert"))
            .await
            .unwrap();
    finish(&mut rx, &blocked).await;
    let reply = f.cli.mcp_results.lock().unwrap().last().unwrap().clone();
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("LEASE_CONFLICT")
    );
    f.rt.switch_track(&parent.thread_id, native())
        .await
        .unwrap();
    let revert = ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"r","function":{
        "name":"code_revert","arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]}),
    );
    f.transport.responses.lock().unwrap().extend([
        Ok(revert.clone()),
        Ok(chat("blocked")),
        Ok(revert),
        Ok(chat("restored")),
    ]);
    let blocked =
        f.rt.send_turn(&parent.thread_id, input("revert"))
            .await
            .unwrap();
    assert_eq!(
        finish(&mut rx, &blocked).await.1,
        TurnFinishStatus::Completed
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "parent");
    leases.release(key, &tid).await.unwrap();
    let allowed =
        f.rt.send_turn(&parent.thread_id, input("revert"))
            .await
            .unwrap();
    assert_eq!(
        finish(&mut rx, &allowed).await.1,
        TurnFinishStatus::Completed
    );
    assert!(!target.exists());
}

#[tokio::test]
async fn events_tool_payloads_and_cross_track_handoff_redact_split_secrets() {
    let secret = "sk-fakesecret0123456789";
    let credential = "opaque-test-credential";
    let mut stream = ev(
        json!({"choices":[{"delta":{"content":"answer sk-fake","reasoning_content":"think Bear"}}]}),
    );
    stream += &ev(
        json!({"choices":[{"delta":{"content":"secret0123456789.","reasoning_content":"er example-token."}}]}),
    );
    stream += &ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"write","arguments":json!({"file":"a","access_token":"short-private-value"}).to_string()}}]},"finish_reason":"tool_calls"}]}),
    );
    stream += "data: [DONE]\n\n";
    let f = Fixture::configured(vec![Ok(stream), Ok(chat("done"))], false, |cfg, _, _| {
        cfg.redaction_secrets.push(credential.to_owned().into());
    });
    *f.studio.tool_content.lock().unwrap() =
        Some(json!({"nested":{"refresh_token":"another-private-value"},"text":credential}));
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input(credential)).await.unwrap();
    let mut answer = String::new();
    let mut reasoning = String::new();
    loop {
        let event = rx.recv().await.unwrap();
        let serialized = serde_json::to_string(&event).unwrap();
        for raw in [
            secret,
            credential,
            "short-private-value",
            "another-private-value",
            "example-token",
        ] {
            assert!(!serialized.contains(raw));
        }
        match event {
            RuntimeEvent::StreamDelta {
                channel: DeltaChannel::Text,
                text,
                ..
            } => answer.push_str(&text),
            RuntimeEvent::StreamDelta {
                channel: DeltaChannel::Reasoning,
                text,
                ..
            } => reasoning.push_str(&text),
            RuntimeEvent::TurnCompleted {
                turn_id, status, ..
            } => {
                assert_eq!((turn_id, status), (turn, TurnFinishStatus::Completed));
                break;
            }
            _ => {}
        }
    }
    assert_eq!(answer, "answer ****.done");
    assert_eq!(reasoning, "think Bearer ****");
    let transcript = serde_json::to_string(&f.rt.transcript(&tid).unwrap()).unwrap();
    f.rt.switch_track(&tid, cli()).await.unwrap();
    let next = f.rt.send_turn(&tid, input("continue")).await.unwrap();
    assert_eq!(finish(&mut rx, &next).await.1, TurnFinishStatus::Completed);
    let frames = f.cli.frames.lock().unwrap();
    let handoff = frames.iter().find(|f| f["method"] == "turn/start").unwrap()["params"]["input"]
        [0]["text"]
        .as_str()
        .unwrap();
    for safe in [&transcript[..], handoff] {
        assert!(safe.contains("answer ****."));
        for raw in [
            secret,
            credential,
            "short-private-value",
            "another-private-value",
            "example-token",
        ] {
            assert!(!safe.contains(raw));
        }
    }
}

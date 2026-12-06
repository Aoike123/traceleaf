//! Stdio adapters for Codex app-server, Gemini ACP and the headless DSH JSON-RPC backend.
use crate::{
    mcp_http::{McpServer, secret},
    native_loop::{acquire_request, interruptible, outcome},
    runtime::Turn,
    scoped_mcp::ScopedMcpGate,
    *,
};
use async_trait::async_trait;
use os_governance::LeaseManager;
use os_pool::{CodexAccountRegistry, EndpointKind, EndpointOutcome, PoolRouter};
use os_studio_sdk::StudioPlugin;
use os_telemetry::TelemetryStore;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Instant,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

pub struct CliLaunch {
    #[cfg(test)]
    pub(crate) test_client: crate::mcp_http::TestClient,
    pub backend: CliBackend,
    pub home: PathBuf,
    pub account_id: String,
    pub accounts: Arc<CodexAccountRegistry>,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub gate_url: String,
    pub session_token: String,
}
impl CliLaunch {
    fn verified_home(&self) -> Result<PathBuf, RuntimeError> {
        if !self.home.is_absolute()
            || self
                .home
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(error(
                "CLI account home must be absolute and traversal-free",
            ));
        }
        let registered = self
            .accounts
            .verify_isolated_home_unique(&self.account_id)
            .map_err(error)?;
        let home = studio_code::path_guard::resolve_real_root(&self.home).map_err(error)?;
        let overlaps_account = self
            .accounts
            .accounts()
            .into_iter()
            .filter(|a| a.enabled && a.account_id != self.account_id)
            .filter_map(|a| a.isolated_home.canonicalize().ok())
            .any(|other| {
                studio_code::path_guard::is_within(&other, &home)
                    || studio_code::path_guard::is_within(&home, &other)
            });
        if home != registered
            || overlaps_account
            || home.parent().is_none()
            || ["HOME", "USERPROFILE"]
                .iter()
                .filter_map(std::env::var_os)
                .filter_map(|p| studio_code::path_guard::resolve_real_root(Path::new(&p)).ok())
                .any(|p| p == home)
        {
            return Err(error("CLI account home is not isolated"));
        }
        Ok(home)
    }
}
pub fn isolated_env(home: &Path) -> BTreeMap<OsString, OsString> {
    let mut env = BTreeMap::new();
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "ComSpec",
        "PATHEXT",
        "TMP",
        "TEMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "TERM",
    ] {
        if let Some(v) = std::env::var_os(key) {
            env.insert(key.into(), v);
        }
    }
    for key in [
        "HOME",
        "USERPROFILE",
        "CODEX_HOME",
        "GEMINI_CLI_HOME",
        "DSH_HOME",
    ] {
        env.insert(key.into(), home.into());
    }
    for (key, dir) in [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("APPDATA", "AppData/Roaming"),
        ("LOCALAPPDATA", "AppData/Local"),
    ] {
        env.insert(key.into(), home.join(dir).into_os_string());
    }
    env
}
#[async_trait]
pub trait CliIo: Send {
    async fn send(&mut self, frame: Value) -> Result<(), RuntimeError>;
    /// Must be cancellation-safe. A steer can interrupt the wait for a line.
    async fn recv(&mut self) -> Result<Value, RuntimeError>;
}
#[async_trait]
pub trait CliLauncher: Send + Sync {
    async fn launch(&self, config: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError>;
}
pub struct ProcessCliLauncher;
struct PolicyFile(PathBuf);
impl Drop for PolicyFile {
    fn drop(&mut self) {
        if let (Some(parent), Some(name)) =
            (self.0.parent(), self.0.file_name().and_then(|n| n.to_str()))
            && let Ok(path) = studio_code::path_guard::assert_within_root(parent, name)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}
struct ProcessIo {
    _child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    _policy: Option<PolicyFile>,
}
impl Drop for ProcessIo {
    fn drop(&mut self) {
        let _ = self._child.start_kill();
    }
}
#[async_trait]
impl CliIo for ProcessIo {
    async fn send(&mut self, frame: Value) -> Result<(), RuntimeError> {
        let mut bytes = serde_json::to_vec(&frame).map_err(error)?;
        bytes.push(b'\n');
        self.stdin.write_all(&bytes).await.map_err(error)?;
        self.stdin.flush().await.map_err(error)
    }
    async fn recv(&mut self) -> Result<Value, RuntimeError> {
        let line = self
            .stdout
            .next_line()
            .await
            .map_err(error)?
            .ok_or_else(|| error("CLI closed stdout"))?;
        serde_json::from_str(&line).map_err(error)
    }
}
#[async_trait]
impl CliLauncher for ProcessCliLauncher {
    async fn launch(&self, c: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
        let home = c.verified_home()?;
        let mut policy = None;
        let mut cmd = match c.backend {
            CliBackend::Codex => {
                let mut cmd = Command::new("codex");
                cmd.arg("app-server")
                    .args([
                        "-c",
                        "sandbox_mode=\"read-only\"",
                        "-c",
                        "approval_policy=\"never\"",
                    ])
                    .arg("-c")
                    .arg(format!(
                        "mcp_servers={{studio={{url={},bearer_token_env_var=\"MERIDIAN_STUDIO_TOKEN\",tool_timeout_sec=86400}}}}",
                        json!(c.gate_url)
                    ));
                cmd
            }
            CliBackend::Gemini => {
                let name = format!("{}.toml", id("studio-policy"));
                let path = home.join(&name);
                let rules = r#"[[rule]]
toolName = "*"
decision = "deny"
priority = 998

[[rule]]
mcpName = "studio"
decision = "allow"
priority = 999
"#;
                let mut policy_file =
                    studio_code::path_guard::create_workspace_file(&home, &name).map_err(error)?;
                policy = Some(PolicyFile(path.clone()));
                std::io::Write::write_all(&mut policy_file, rules.as_bytes()).map_err(error)?;
                let mut cmd = Command::new("gemini");
                cmd.args([
                    "--acp",
                    "--allowed-mcp-server-names",
                    "studio",
                    "--admin-policy",
                ])
                .arg(&path);
                if let Some(m) = &c.model {
                    cmd.arg("--model").arg(m);
                }
                cmd
            }
            CliBackend::Dsh => {
                let mut cmd = Command::new("dsh");
                cmd.args(["--stdio", "--sandbox", "read-only"]);
                cmd
            }
        };
        cmd.env_clear()
            .envs(isolated_env(&c.verified_home()?))
            .env("MERIDIAN_STUDIO_TOKEN", &c.session_token)
            .current_dir(&c.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(error)?;
        Ok(Box::new(ProcessIo {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()).lines(),
            _child: child,
            _policy: policy,
        }))
    }
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}
struct Handoff {
    text: String,
    images: Vec<Value>,
}
impl Handoff {
    fn new(
        history: &CanonicalTranscript,
        system: String,
        backend: &CliBackend,
    ) -> Result<Self, RuntimeError> {
        let mut transcript = history.handoff()?;
        let mut images = vec![];
        for msg in transcript["messages"].as_array_mut().unwrap() {
            if let Some(items) = msg.get_mut("images").and_then(Value::as_array_mut) {
                for image in items {
                    let mime = image["mime"].as_str().unwrap();
                    let data = image["base64"].as_str().unwrap();
                    images.push(if *backend == CliBackend::Gemini {
                        json!({"type":"image","mimeType":mime,"data":data})
                    } else {
                        json!({"type":"image","url":format!("data:{mime};base64,{data}")})
                    });
                    *image = json!({"attachment":images.len(),"mime":mime});
                }
            }
        }
        Ok(Self {
            text: format!("{system}\n{transcript}"),
            images,
        })
    }
}
fn prompt(backend: &CliBackend, id: u64, session: &str, text: &str, effort: Option<&str>) -> Value {
    match backend {
        CliBackend::Gemini => rpc(
            id,
            "session/prompt",
            json!({"sessionId":session,"prompt":[{"type":"text","text":text}]}),
        ),
        _ => {
            let mut p = json!({"threadId":session,"input":[{"type":"text","text":text}]});
            if let Some(e) = effort {
                p["effort"] = json!(e);
            }
            rpc(id, "turn/start", p)
        }
    }
}
fn steer(id: u64, session: &str, turn: &str, s: &str) -> Value {
    rpc(
        id,
        "turn/steer",
        json!({"threadId":session,"expectedTurnId":turn,"input":[{"type":"text","text":s}]}),
    )
}
#[derive(Debug)]
struct CliError {
    err: RuntimeError,
    status: Option<u16>,
}
impl From<RuntimeError> for CliError {
    fn from(err: RuntimeError) -> Self {
        Self { err, status: None }
    }
}
fn upstream(v: &Value) -> CliError {
    let code = [
        "/data/httpStatusCode",
        "/data/status",
        "/codexErrorInfo/httpConnectionFailed/httpStatusCode",
        "/codexErrorInfo/responseStreamDisconnected/httpStatusCode",
        "/status",
        "/code",
    ]
    .iter()
    .find_map(|p| v.pointer(p).and_then(Value::as_u64))
    .and_then(|n| u16::try_from(n).ok())
    .or_else(|| (v["codexErrorInfo"] == "usageLimitExceeded").then_some(429));
    CliError {
        status: code,
        err: error(v["message"].as_str().unwrap_or("CLI upstream failure")),
    }
}

pub struct CliOrchestrator {
    pub pool: Arc<dyn PoolRouter>,
    pub launcher: Arc<dyn CliLauncher>,
    pub leases: Arc<dyn LeaseManager>,
    pub accounts: Arc<CodexAccountRegistry>,
    pub max_steps: usize,
    pub max_verify_steer_retries: u8,
}
impl CliOrchestrator {
    pub(crate) async fn run(
        &self,
        turn: &mut Turn,
        studio: Arc<dyn StudioPlugin>,
        history: &mut CanonicalTranscript,
        telemetry: &dyn TelemetryStore,
        backend: &CliBackend,
        pool: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let mut excluded = HashSet::new();
        let mut failed = None;
        loop {
            let lease = interruptible(
                &turn.cancel,
                self.pool.acquire(
                    acquire_request(pool, model, turn, &excluded, false),
                    turn.cancel.clone(),
                ),
            )
            .await?;
            let ep = &lease.endpoint;
            if excluded.contains(&ep.id) {
                return Err(error("router returned excluded endpoint"));
            }
            let EndpointKind::CliOAuth {
                backend: kind,
                isolated_home,
                account_id,
            } = &ep.endpoint_kind
            else {
                return Err(error("CLI track requires OAuth endpoint"));
            };
            if kind != backend {
                excluded.insert(ep.id.clone());
                continue;
            }
            if let Some((from, reason)) = failed.take() {
                turn.failover(from, ep.id.clone(), reason);
            }
            turn.drain_steers(history);
            let token = secret()?;
            turn.redactor.add(&token);
            if let Some(s) = &lease.secret {
                turn.redactor.add(s);
            }
            for msg in &mut history.messages {
                turn.redactor.message(msg);
            }
            let cfg = ScopedMcpGateConfig {
                session_token: token.clone(),
                thread_id: turn.ctx.thread_id.clone(),
                studio_id: turn.ctx.studio_id.clone(),
                workspace_id: turn.ctx.workspace_id.clone(),
                max_verify_steer_retries: self.max_verify_steer_retries,
            };
            let gate = Arc::new(Mutex::new(ScopedMcpGate::new(
                cfg,
                turn.ctx.clone(),
                studio.clone(),
                self.leases.clone(),
                turn.allowlist.clone(),
                turn.events.clone(),
                turn.id.clone(),
                self.max_steps,
            )?));
            {
                let mut g = gate.lock().await;
                g.redactor = turn.redactor.clone();
                g.workspace = turn.workspace.clone();
            }
            let block = interruptible(&turn.cancel, studio.render_context(&turn.ctx)).await?;
            let input = Handoff::new(
                history,
                turn.redactor.text(
                    &turn
                        .sections(&block.guide, &block.state)
                        .transform_context(),
                ),
                backend,
            )?;
            let server = McpServer::start(gate.clone(), token.clone()).await?;
            let launch = CliLaunch {
                #[cfg(test)]
                test_client: server.test_client.clone(),
                backend: backend.clone(),
                home: isolated_home.clone(),
                account_id: account_id.clone(),
                accounts: self.accounts.clone(),
                cwd: turn.ctx.root_path.clone(),
                model: model.map(str::to_owned),
                gate_url: server.url.clone(),
                session_token: token,
            };
            let start = Instant::now();
            let mut steers = vec![];
            let result = async {
                launch.verified_home()?;
                let mut io = interruptible(&turn.cancel, self.launcher.launch(&launch)).await?;
                session(
                    &mut *io,
                    &launch,
                    turn,
                    &gate,
                    &input,
                    effort,
                    &mut steers,
                    telemetry,
                    pool,
                    &ep.id,
                )
                .await
            }
            .await;
            // Finish any admitted MCP write before deciding whether rerouting is safe.
            let server_closed = server.close().await;
            let mut g = gate.lock().await;
            let released = g.release().await;
            if let Err(e) = &result {
                if let Some(out) = e.status.and_then(|s| outcome(s, None)) {
                    self.pool.report(&ep.id, out);
                    if !g.has_writes() && released.is_ok() && server_closed.is_ok() {
                        for text in steers {
                            history.user(turn.redactor.text(&text));
                        }
                        excluded.insert(ep.id.clone());
                        failed = Some((ep.id.clone(), e.err.to_string()));
                        continue;
                    }
                }
            }
            for msg in &mut g.transcript.messages {
                turn.redactor.message(msg);
            }
            history.messages.append(&mut g.transcript.messages);
            server_closed?;
            released?;
            result.map_err(|e| e.err)?;
            self.pool.report(
                &ep.id,
                EndpointOutcome::Ok {
                    latency_ms: start.elapsed().as_millis() as u64,
                },
            );
            return Ok(());
        }
    }
}
struct SessionIo<'a> {
    raw: &'a mut dyn CliIo,
    cancel: tokio_util::sync::CancellationToken,
}
impl SessionIo<'_> {
    async fn send(&mut self, frame: Value) -> Result<(), RuntimeError> {
        interruptible(&self.cancel, self.raw.send(frame)).await
    }
}
async fn session(
    io: &mut dyn CliIo,
    c: &CliLaunch,
    t: &mut Turn,
    gate: &Mutex<ScopedMcpGate>,
    input: &Handoff,
    effort: Option<&str>,
    steers: &mut Vec<String>,
    telemetry: &dyn TelemetryStore,
    pool: &str,
    endpoint: &str,
) -> Result<(), CliError> {
    let mut io = SessionIo {
        raw: io,
        cancel: t.cancel.clone(),
    };
    let gem = c.backend == CliBackend::Gemini;
    let init = if gem {
        json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"meridian","version":"1"}})
    } else {
        json!({"clientInfo":{"name":"meridian","title":"Meridian","version":"1"},"capabilities":{}})
    };
    io.send(rpc(1, "initialize", init)).await?;
    let mut deltas = crate::redaction::DeltaStream::new(t);
    let mut recorded = HashSet::new();
    let mut model = c.model.clone().unwrap_or_else(|| "unknown".into());
    let mut sid = String::new();
    let mut tid = String::new();
    let mut next = 4;
    let mut prompt_id = 0;
    let mut pending = vec![];
    let mut steering = BTreeMap::<u64, String>::new();
    let mut verifying: Option<(u64, String)> = None;
    loop {
        let msg = tokio::select! {
            biased;
            _ = t.cancel.cancelled() => {
                let frame = if gem {
                    json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":sid}})
                } else {
                    rpc(next,"turn/interrupt",json!({"threadId":sid,"turnId":tid}))
                };
                let _ = tokio::time::timeout(std::time::Duration::from_millis(150), io.raw.send(frame)).await;
                return Err(error("turn cancelled").into());
            }
            Some(mut s)=t.steers.recv()=>{
                s.text = t.redactor.text(&s.text);
                steers.push(s.text.clone());
                gate.lock().await.user(s.text.clone());
                if !gem && !tid.is_empty() && verifying.is_none() {
                    io.send(steer(next,&sid,&tid,&s.text)).await?;
                    steering.insert(next,s.text);
                    next+=1;
                } else {
                    pending.push(s.text);
                }
                continue;
            }
            m = io.raw.recv() => m?
        };
        let id = msg["id"].as_u64();
        let method = msg["method"].as_str().unwrap_or("");
        let p = &msg["params"];
        let r = &msg["result"];
        if msg.get("method").is_some() && msg.get("id").is_some() {
            let response = if method == "session/request_permission" {
                let trusted = p
                    .pointer("/toolCall/_meta/gemini-cli/mcp/server_name")
                    .and_then(Value::as_str)
                    == Some("studio");
                let option = p["options"].as_array().and_then(|opts| {
                    opts.iter()
                        .find(|o| o["kind"] == if trusted { "allow_once" } else { "reject_once" })
                });
                let answer = option.map_or_else(
                    || json!({"outcome":"cancelled"}),
                    |o| json!({"outcome":"selected","optionId":o["optionId"]}),
                );
                json!({"jsonrpc":"2.0","id":msg["id"],"result":{"outcome":answer}})
            } else {
                json!({"jsonrpc":"2.0","id":msg["id"],"error":{"code":-32601,"message":"external action unavailable"}})
            };
            io.send(response).await?;
            continue;
        }
        if let Some(s) = id.and_then(|i| steering.remove(&i)) {
            if msg.get("error").is_some() {
                pending.push(s);
            }
            continue;
        }
        if let Some((req, s)) = &verifying {
            if id == Some(*req) {
                if msg.get("error").is_some() {
                    // Codex accepts steer only while a turn is active. Resume on the same thread.
                    prompt_id = next;
                    next += 1;
                    io.send(prompt(&c.backend, prompt_id, &sid, s, effort))
                        .await?;
                }
                verifying = None;
                continue;
            }
        }
        if let Some(e) = msg.get("error") {
            return Err(upstream(e));
        }
        if gem
            && id == Some(1)
            && r["authMethods"]
                .as_array()
                .is_some_and(|ms| ms.iter().any(|m| m["id"] == "oauth-personal"))
        {
            io.send(rpc(3, "authenticate", json!({"methodId":"oauth-personal"})))
                .await?;
            continue;
        }
        if id == Some(1) || (gem && id == Some(3)) {
            if !gem {
                io.send(json!({"jsonrpc":"2.0","method":"initialized"}))
                    .await?;
            }
            let frame = if gem {
                rpc(
                    2,
                    "session/new",
                    json!({"cwd":c.cwd,"mcpServers":[{"type":"http","name":"studio","url":c.gate_url,"headers":[{"name":"Authorization","value":format!("Bearer {}",c.session_token)}]}]}),
                )
            } else {
                let mut params = json!({"cwd":c.cwd,"sandbox":"read-only","approvalPolicy":"never","model":c.model});
                if c.backend == CliBackend::Dsh {
                    params["mcpServer"] =
                        json!({"url":c.gate_url,"bearerTokenEnv":"MERIDIAN_STUDIO_TOKEN"});
                }
                rpc(2, "thread/start", params)
            };
            io.send(frame).await?;
            continue;
        }
        if id == Some(2) {
            if let Some(selected) = r["model"].as_str() {
                model = selected.into();
            }
            sid = (if gem {
                r["sessionId"].as_str()
            } else {
                r.pointer("/thread/id").and_then(Value::as_str)
            })
            .ok_or_else(|| error("CLI did not return session ID"))?
            .into();
            let initial = if pending.is_empty() {
                input.text.clone()
            } else {
                format!(
                    "{}\n{}",
                    input.text,
                    std::mem::take(&mut pending).join("\n")
                )
            };
            prompt_id = next;
            next += 1;
            let mut frame = prompt(&c.backend, prompt_id, &sid, &initial, effort);
            let blocks = if gem { "prompt" } else { "input" };
            frame["params"][blocks]
                .as_array_mut()
                .unwrap()
                .extend(input.images.iter().cloned());
            io.send(frame).await?;
            continue;
        }
        if p["threadId"].as_str().is_some_and(|s| s != sid)
            || p["sessionId"].as_str().is_some_and(|s| s != sid)
        {
            continue;
        }
        if !gem && (id == Some(prompt_id) || method == "turn/started") {
            if let Some(v) = r
                .pointer("/turn/id")
                .or_else(|| p.pointer("/turn/id"))
                .and_then(Value::as_str)
            {
                tid = v.into();
                for s in pending.drain(..) {
                    io.send(steer(next, &sid, &tid, &s)).await?;
                    steering.insert(next, s);
                    next += 1;
                }
            }
        }
        if c.backend == CliBackend::Codex && method == "thread/tokenUsage/updated" {
            let remote_turn = p["turnId"]
                .as_str()
                .ok_or_else(|| error("missing usage turn ID"))?;
            if p["threadId"].as_str() != Some(&sid) || (!tid.is_empty() && remote_turn != tid) {
                continue;
            }
            let last = &p["tokenUsage"]["last"];
            let total = &p["tokenUsage"]["total"];
            if !last.is_object() {
                return Err(error("missing last call token usage").into());
            }
            let n = |field: &str| last[field].as_u64().unwrap_or_default();
            let reasoning = n("reasoningOutputTokens");
            let usage = wire::Usage {
                input: n("inputTokens"),
                cache_read: n("cachedInputTokens"),
                cache_write: n("cacheWriteInputTokens"),
                output: n("outputTokens").saturating_sub(reasoning),
                reasoning,
            };
            let cumulative = total["totalTokens"]
                .as_u64()
                .ok_or_else(|| error("missing cumulative token count"))?;
            let key = json!(["codex", endpoint, sid, remote_turn, cumulative]).to_string();
            if recorded.insert(key.clone()) {
                t.record_usage(
                    telemetry,
                    t.usage_call(key, "external_cli", pool, endpoint, &model, &usage),
                )
                .await?;
            }
            continue;
        }
        let delta = match method {
            "item/agentMessage/delta" => Some((DeltaChannel::Text, &p["delta"])),
            "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
                Some((DeltaChannel::Reasoning, &p["delta"]))
            }
            "session/update" => match p["update"]["sessionUpdate"].as_str() {
                Some("agent_message_chunk") => {
                    Some((DeltaChannel::Text, &p["update"]["content"]["text"]))
                }
                Some("agent_thought_chunk") => {
                    Some((DeltaChannel::Reasoning, &p["update"]["content"]["text"]))
                }
                _ => None,
            },
            _ => None,
        };
        if let Some((ch, Some(s))) = delta.map(|(ch, v)| (ch, v.as_str())) {
            if ch == DeltaChannel::Text {
                gate.lock().await.assistant_delta(s);
            }
            deltas.push(ch, s);
        }
        if method == "error" && p["willRetry"] != true {
            return Err(upstream(&p["error"]));
        }
        if method == "turn/completed"
            || method == "turn.completed"
            || (gem && id == Some(prompt_id) && prompt_id != 0)
        {
            if !gem
                && p.pointer("/turn/id")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !tid.is_empty() && tid != s)
            {
                continue;
            }
            if gem && r["stopReason"] != "end_turn" {
                return Err(error("Gemini prompt ended incompletely").into());
            }
            if let Some(s) = p
                .pointer("/turn/status")
                .or_else(|| p.get("status"))
                .and_then(Value::as_str)
            {
                if s != "completed" {
                    return Err(upstream(p.pointer("/turn/error").unwrap_or(&p["error"])));
                }
            }
            let mut g = gate.lock().await;
            let repair = interruptible(&t.cancel, g.verify_completed()).await?;
            if repair.is_none() && pending.is_empty() && steering.is_empty() {
                g.seal();
                return Ok(());
            }
            if let Some(s) = &repair {
                g.user(s.clone());
            }
            drop(g);
            if let Some(s) = repair {
                if !gem {
                    io.send(steer(next, &sid, &tid, &s)).await?;
                    verifying = Some((next, s));
                    next += 1;
                    tid.clear();
                    continue;
                }
                pending.push(s);
            }
            pending.extend(std::mem::take(&mut steering).into_values());
            if pending.is_empty() {
                return Ok(());
            }
            tid.clear();
            prompt_id = next;
            next += 1;
            io.send(prompt(
                &c.backend,
                prompt_id,
                &sid,
                &std::mem::take(&mut pending).join("\n"),
                effort,
            ))
            .await?;
        }
    }
}

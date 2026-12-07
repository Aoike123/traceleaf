//! Unified external CLI orchestrator across ACP (`agy`, `gemini`, custom ACP),
//! Codex (`codex app-server`), and DeepSeek Harness (`dsh`).

mod acp;
mod codex;
pub mod driver;
mod dsh;
mod launch;

pub use launch::{CliIo, CliLaunch, CliLauncher, ProcessCliLauncher, host_auth_env, isolated_env};

use crate::{
    mcp_http::{McpServer, secret},
    native_loop::{acquire_request, interruptible, outcome},
    runtime::Turn,
    scoped_mcp::ScopedMcpGate,
    *,
};
pub use driver::{CliDriverRegistry, CliFrameDriver, CliProtocolDriver};
use driver::{DriverAction, DriverSessionConfig, DriverState};
use futures_util::FutureExt;
use os_governance::LeaseManager;
use os_pool::{
    CliBackend, CodexAccountRegistry, EndpointKindFilter, EndpointOutcome, PoolRouter,
    ResolvedCliDriver,
};
use os_studio_sdk::StudioPlugin;
use os_telemetry::TelemetryStore;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};
use tokio::sync::Mutex;

struct Handoff {
    text: String,
    images: Vec<Value>,
}

impl Handoff {
    fn new(
        history: &CanonicalTranscript,
        system: String,
        driver: &dyn CliProtocolDriver,
    ) -> Result<Self, RuntimeError> {
        let mut transcript = history.handoff()?;
        let mut images = vec![];
        for msg in transcript["messages"].as_array_mut().unwrap() {
            if let Some(items) = msg.get_mut("images").and_then(Value::as_array_mut) {
                for image in items {
                    let mime = image["mime"].as_str().unwrap();
                    let data = image["base64"].as_str().unwrap();
                    images.push(driver.format_image(mime, data));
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

#[derive(Debug)]
pub struct CliError {
    pub err: RuntimeError,
    pub status: Option<u16>,
}

impl From<RuntimeError> for CliError {
    fn from(err: RuntimeError) -> Self {
        Self { err, status: None }
    }
}

pub(super) fn upstream(v: &Value) -> CliError {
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

fn default_isolated_home(driver_id: &str, endpoint_id: &str) -> PathBuf {
    let safe_ep: String = endpoint_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    std::env::temp_dir()
        .join("meridian-cli-homes")
        .join(driver_id)
        .join(safe_ep)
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
        drivers: &CliDriverRegistry,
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
                    acquire_request(pool, model, turn, &excluded, false, EndpointKindFilter::Cli),
                    turn.cancel.clone(),
                ),
            )
            .await?;
            let ep = &lease.endpoint;
            if excluded.contains(&ep.id) {
                return Err(error("router returned excluded endpoint"));
            }
            let Some(resolved) = ep.endpoint_kind.resolve_cli_driver() else {
                return Err(error("CLI track requires CliDriver or CliOAuth endpoint"));
            };
            if resolved.driver_id != backend.driver_id() {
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
            let driver = drivers
                .get(&resolved.protocol)
                .ok_or_else(|| error("unknown CLI protocol"))?;
            let block = interruptible(&turn.cancel, studio.render_context(&turn.ctx)).await?;
            let input = Handoff::new(
                history,
                turn.redactor.text(
                    &turn
                        .sections(&block.guide, &block.state)
                        .transform_context(),
                ),
                driver,
            )?;
            let mut server = McpServer::start(gate.clone(), token.clone(), &turn.cancel).await?;
            let home = resolved
                .isolated_home
                .clone()
                .unwrap_or_else(|| default_isolated_home(&resolved.driver_id, &ep.id));
            let account_id = resolved
                .account_id
                .clone()
                .unwrap_or_else(|| ep.id.clone());
            let launch = CliLaunch {
                #[cfg(test)]
                test_client: server.test_client.clone(),
                backend: backend.clone(),
                driver: resolved.clone(),
                home,
                account_id,
                accounts: self.accounts.clone(),
                cwd: turn.ctx.root_path.clone(),
                model: model.map(str::to_owned),
                gate_url: server.url.clone(),
                session_token: token,
                api_secret: lease.secret.clone(),
                resume_session_id: None,
            };
            let start = Instant::now();
            let mut steers = vec![];
            let cli_session = async {
                launch.verified_home()?;
                session(
                    self.launcher.as_ref(),
                    driver,
                    &launch,
                    &resolved,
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
            };
            let result = tokio::select! {
                biased;
                result = std::panic::AssertUnwindSafe(cli_session).catch_unwind() => result.unwrap_or_else(|_| {
                    server.cancel_calls();
                    Err(error("CLI session panicked").into())
                }),
                stopped = server.wait() => {
                    let err = stopped.err().unwrap_or_else(|| error("MCP server stopped during CLI session"));
                    Err(err.into())
                },
            };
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
    raw: Box<dyn CliIo>,
    cancel: &'a tokio_util::sync::CancellationToken,
}

impl SessionIo<'_> {
    async fn send(&mut self, frame: Value) -> Result<(), RuntimeError> {
        interruptible(self.cancel, self.raw.send(frame)).await
    }
}

#[allow(clippy::too_many_arguments)]
async fn session(
    launcher: &dyn CliLauncher,
    driver: &dyn CliProtocolDriver,
    base_launch: &CliLaunch,
    resolved: &ResolvedCliDriver,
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
        raw: interruptible(&t.cancel, launcher.launch(base_launch)).await?,
        cancel: &t.cancel,
    };
    let mut state = DriverState::new();
    let mut deltas = crate::redaction::DeltaStream::new(t);
    let mut recorded = HashSet::new();
    let mut model = base_launch.model.clone().unwrap_or_else(|| "unknown".into());
    let mut pending = vec![];
    let mut steering = BTreeMap::<u64, String>::new();
    let mut verifying: Option<(u64, String)> = None;

    if let Some(init_frame) = driver.initialize_frame() {
        io.send(init_frame).await?;
    } else {
        // Single-shot drivers (e.g. DSH headless --json) take the initial prompt immediately.
        let pid = state.alloc_id();
        state.prompt_id = pid;
        io.send(driver.prompt_frame(pid, "", &input.text, &input.images, effort))
            .await?;
    }

    let cfg = DriverSessionConfig {
        driver: resolved,
        cwd: &base_launch.cwd,
        model: base_launch.model.as_deref(),
        gate_url: &base_launch.gate_url,
        session_token: &base_launch.session_token,
        endpoint,
    };

    loop {
        let msg = tokio::select! {
            biased;
            _ = t.cancel.cancelled() => {
                if let Some(frame) = driver.cancel_frame(state.next_id, &state.session_id, &state.turn_id) {
                    let _ = tokio::time::timeout(std::time::Duration::from_millis(150), io.raw.send(frame)).await;
                }
                return Err(error("turn cancelled").into());
            }
            Some(mut s) = t.steers.recv() => {
                s.text = t.redactor.text(&s.text);
                steers.push(s.text.clone());
                gate.lock().await.user(s.text.clone());
                if !state.turn_id.is_empty() && verifying.is_none() {
                    let req_id = state.alloc_id();
                    if let Some(frame) = driver.steer_frame(req_id, &state.session_id, &state.turn_id, &s.text) {
                        io.send(frame).await?;
                        steering.insert(req_id, s.text);
                        continue;
                    }
                }
                pending.push(s.text);
                continue;
            }
            m = io.raw.recv() => m?
        };

        let verify_id = verifying.as_ref().map(|(id, _)| *id);
        let actions = driver.handle_frame(&msg, &cfg, &mut state, &steering, verify_id);

        for action in actions {
            match action {
                DriverAction::Send(frame) => {
                    io.send(frame).await?;
                }
                DriverAction::SessionReady {
                    session_id,
                    selected_model,
                } => {
                    if let Some(m) = selected_model {
                        model = m;
                    }
                    let initial = if pending.is_empty() {
                        input.text.clone()
                    } else {
                        format!(
                            "{}\n{}",
                            input.text,
                            std::mem::take(&mut pending).join("\n")
                        )
                    };
                    let pid = state.alloc_id();
                    state.prompt_id = pid;
                    io.send(driver.prompt_frame(pid, &session_id, &initial, &input.images, effort))
                        .await?;
                }
                DriverAction::TurnStarted => {
                    let mut remaining = std::mem::take(&mut pending);
                    let mut idx = 0;
                    while idx < remaining.len() {
                        let req_id = state.alloc_id();
                        if let Some(frame) = driver.steer_frame(
                            req_id,
                            &state.session_id,
                            &state.turn_id,
                            &remaining[idx],
                        ) {
                            io.send(frame).await?;
                            steering.insert(req_id, remaining[idx].clone());
                            idx += 1;
                        } else {
                            pending.extend(remaining.drain(idx..));
                            break;
                        }
                    }
                }
                DriverAction::SteerReply { request_id, ok } => {
                    if let Some(s) = steering.remove(&request_id)
                        && !ok
                    {
                        pending.push(s);
                    }
                }
                DriverAction::VerifyReply { ok, .. } => {
                    if let Some((_, s)) = verifying.take()
                        && !ok
                    {
                        let pid = state.alloc_id();
                        state.prompt_id = pid;
                        io.send(driver.prompt_frame(pid, &state.session_id, &s, &[], effort))
                            .await?;
                    }
                }
                DriverAction::Delta { channel, text } => {
                    if channel == DeltaChannel::Text {
                        gate.lock().await.assistant_delta(&text);
                    }
                    deltas.push(channel, &text);
                }
                DriverAction::Usage { key, usage } => {
                    if recorded.insert(key.clone()) {
                        t.record_usage(
                            telemetry,
                            t.usage_call(key, "external_cli", pool, endpoint, &model, &usage),
                        )
                        .await?;
                    }
                }
                DriverAction::Error(err) => {
                    return Err(err);
                }
                DriverAction::TurnCompleted => {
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
                        let req_id = state.alloc_id();
                        if let Some(frame) =
                            driver.steer_frame(req_id, &state.session_id, &state.turn_id, &s)
                        {
                            io.send(frame).await?;
                            verifying = Some((req_id, s));
                            state.turn_id.clear();
                            continue;
                        }
                        pending.push(s);
                    }
                    pending.extend(std::mem::take(&mut steering).into_values());
                    if pending.is_empty() {
                        return Ok(());
                    }
                    state.turn_id.clear();
                    let next_text = std::mem::take(&mut pending).join("\n");
                    if driver.single_shot() {
                        let relaunch = CliLaunch {
                            #[cfg(test)]
                            test_client: base_launch.test_client.clone(),
                            backend: base_launch.backend.clone(),
                            driver: base_launch.driver.clone(),
                            home: base_launch.home.clone(),
                            account_id: base_launch.account_id.clone(),
                            accounts: base_launch.accounts.clone(),
                            cwd: base_launch.cwd.clone(),
                            model: base_launch.model.clone(),
                            gate_url: base_launch.gate_url.clone(),
                            session_token: base_launch.session_token.clone(),
                            api_secret: base_launch.api_secret.clone(),
                            resume_session_id: (!state.session_id.is_empty())
                                .then(|| state.session_id.clone()),
                        };
                        io.raw = interruptible(&t.cancel, launcher.launch(&relaunch)).await?;
                    }
                    let pid = state.alloc_id();
                    state.prompt_id = pid;
                    io.send(driver.prompt_frame(pid, &state.session_id, &next_text, &[], effort))
                        .await?;
                }
            }
        }
    }
}

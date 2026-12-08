//! Unified external CLI orchestrator across ACP (`agy`, `gemini`, custom ACP),
//! Codex (`codex app-server`), and DeepSeek Harness (`dsh`).

mod acp;
mod codex;
pub mod driver;
mod dsh;
mod launch;

pub use launch::{
    CliIo, CliLaunch, CliLauncher, ProcessCliLauncher, host_auth_env, isolated_env,
    verify_probe_home,
};

use crate::{
    CanonicalTranscript, DeltaChannel, DriverFailure, RuntimeError, ScopedMcpGateConfig,
    TurnGuardrails, error,
    mcp_http::{McpServer, secret},
    native_loop::{acquire_request, interruptible, outcome},
    runtime::Turn,
    scoped_mcp::ScopedMcpGate,
};
pub use driver::{CliDriverRegistry, CliFrameDriver, CliProtocolDriver};
use driver::{DriverAction, DriverSessionConfig, DriverState};
use futures_util::FutureExt;
use os_governance::LeaseManager;
use os_pool::{
    CliBackend, CodexAccountRegistry, EndpointKindFilter, EndpointOutcome, PoolError, PoolRouter,
    QuotaGuardRegistry, QuotaWindowKind, ResolvedCliDriver,
};
use os_studio_sdk::StudioPlugin;
use os_telemetry::TelemetryStore;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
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
        system: &str,
        driver: &dyn CliProtocolDriver,
    ) -> Result<Self, RuntimeError> {
        let mut transcript = history.handoff()?;
        let mut images = vec![];
        let messages = transcript
            .get_mut("messages")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| error("handoff transcript missing messages array"))?;
        for msg in messages {
            if let Some(items) = msg.get_mut("images").and_then(Value::as_array_mut) {
                for image in items {
                    let mime = image
                        .get("mime")
                        .and_then(Value::as_str)
                        .ok_or_else(|| error("handoff image missing mime"))?;
                    let data = image
                        .get("base64")
                        .and_then(Value::as_str)
                        .ok_or_else(|| error("handoff image missing base64"))?;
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
    pub quota_exhausted: bool,
    pub resets_at_ms: Option<i64>,
    pub is_spawn_failure: bool,
}

impl From<RuntimeError> for CliError {
    fn from(err: RuntimeError) -> Self {
        Self {
            err,
            status: None,
            quota_exhausted: false,
            resets_at_ms: None,
            is_spawn_failure: false,
        }
    }
}

pub(super) fn upstream(v: &Value) -> CliError {
    let quota_exhausted = v["codexErrorInfo"] == "usageLimitExceeded"
        || v["code"] == "quota_exhausted"
        || v["error"]["code"] == "quota_exhausted";
    let resets_at_ms = [
        "/resets_at_ms",
        "/resetsAtMs",
        "/resetsAt",
        "/data/resets_at_ms",
        "/data/resetsAt",
    ]
    .iter()
    .find_map(|p| v.pointer(p).and_then(Value::as_i64));
    let code = [
        "/data/httpStatusCode",
        "/data/status",
        "/codexErrorInfo/httpConnectionFailed/httpStatusCode",
        "/codexErrorInfo/responseStreamDisconnected/httpStatusCode",
        "/error/httpStatusCode",
        "/error/status",
        "/status",
        "/code",
    ]
    .iter()
    .find_map(|p| v.pointer(p).and_then(Value::as_u64))
    .and_then(|n| u16::try_from(n).ok())
    .or_else(|| quota_exhausted.then_some(429));
    let message = v["message"]
        .as_str()
        .or_else(|| v.pointer("/error/message").and_then(Value::as_str))
        .unwrap_or("CLI upstream failure");
    CliError {
        status: code,
        quota_exhausted,
        resets_at_ms,
        is_spawn_failure: false,
        err: error(message),
    }
}

#[must_use]
pub fn default_isolated_home(
    data_dir: Option<&std::path::Path>,
    driver_id: &str,
    endpoint_id: &str,
) -> PathBuf {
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
    match data_dir {
        Some(dir) => dir.join("cli-homes").join(safe_ep),
        None => std::env::temp_dir()
            .join("meridian-cli-homes")
            .join(driver_id)
            .join(safe_ep),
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

pub(crate) struct CliRunRequest<'a> {
    pub(crate) turn: &'a mut Turn,
    pub(crate) studio: Arc<dyn StudioPlugin>,
    pub(crate) drivers: &'a CliDriverRegistry,
    pub(crate) history: &'a mut CanonicalTranscript,
    pub(crate) telemetry: &'a dyn TelemetryStore,
    pub(crate) backend: Option<&'a CliBackend>,
    pub(crate) pool: &'a str,
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    pub(crate) guardrails: TurnGuardrails,
    pub(crate) data_dir: Option<&'a std::path::Path>,
    pub(crate) preferred_endpoint_id: Option<&'a str>,
    pub(crate) initial_excluded: Option<&'a HashSet<String>>,
    pub(crate) has_written: Arc<AtomicBool>,
    pub(crate) quota_guards: Option<&'a QuotaGuardRegistry>,
    pub(crate) adaptive_single_pool: bool,
}

impl CliOrchestrator {
    pub(crate) async fn run_classified(&self, req: CliRunRequest<'_>) -> Result<(), DriverFailure> {
        let CliRunRequest {
            turn,
            studio,
            drivers,
            history,
            telemetry,
            backend,
            pool,
            model,
            effort,
            guardrails,
            data_dir,
            preferred_endpoint_id,
            initial_excluded,
            has_written,
            quota_guards,
            adaptive_single_pool,
        } = req;
        let mut excluded = initial_excluded.cloned().unwrap_or_default();
        let mut failed = None;
        let mut first_attempt = true;
        loop {
            let preferred = if first_attempt {
                preferred_endpoint_id
            } else {
                None
            };
            first_attempt = false;
            let acquire_res = tokio::select! {
                biased;
                _ = turn.cancel.cancelled() => return Err(DriverFailure::Terminal(error("turn cancelled"))),
                res = self.pool.acquire_preferred(
                    acquire_request(pool, model, turn, &excluded, false, EndpointKindFilter::Cli),
                    preferred,
                    turn.cancel.clone(),
                ) => res,
            };
            let lease = match acquire_res {
                Ok(lease) => lease,
                Err(PoolError::NoHealthyEndpoint(msg))
                    if adaptive_single_pool
                        && guardrails.auto_substitute
                        && !has_written.load(Ordering::Acquire) =>
                {
                    return Err(DriverFailure::ClaimFailed {
                        reason: format!("no healthy CLI endpoint in `{msg}`"),
                        error: RuntimeError::Pool(PoolError::NoHealthyEndpoint(msg)),
                    });
                }
                Err(err) => return Err(DriverFailure::Terminal(RuntimeError::Pool(err))),
            };
            let ep = &lease.endpoint;
            turn.last_endpoint_id = Some(ep.id.clone());
            if excluded.contains(&ep.id) {
                return Err(DriverFailure::Terminal(error(
                    "router returned excluded endpoint",
                )));
            }
            let Some(resolved) = ep.endpoint_kind.resolve_cli_driver() else {
                return Err(DriverFailure::Terminal(error(
                    "CLI track requires CliDriver or CliOAuth endpoint",
                )));
            };
            if !adaptive_single_pool
                && let Some(expected_backend) = backend
                && resolved.driver_id != expected_backend.driver_id()
            {
                excluded.insert(ep.id.clone());
                continue;
            }
            let effective_backend = backend
                .filter(|_| !adaptive_single_pool)
                .cloned()
                .unwrap_or_else(|| CliBackend::from_driver_id(&resolved.driver_id));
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
            let gate = Arc::new(Mutex::new(
                ScopedMcpGate::new(
                    cfg,
                    turn.ctx.clone(),
                    studio.clone(),
                    self.leases.clone(),
                    turn.allowlist.clone(),
                    turn.events.clone(),
                    turn.id.clone(),
                    self.max_steps,
                )?
                .with_write_flag(has_written.clone()),
            ));
            {
                let mut g = gate.lock().await;
                g.redactor = turn.redactor.clone();
                g.workspace = turn.workspace.clone();
            }
            let driver = drivers
                .resolve(&resolved.protocol, &resolved.driver_id)
                .ok_or_else(|| RuntimeError::Protocol("unknown CLI protocol".into()))?;
            let block = interruptible(&turn.cancel, studio.render_context(&turn.ctx)).await?;
            let input = Handoff::new(
                history,
                &turn.redactor.text(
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
                .unwrap_or_else(|| default_isolated_home(data_dir, &resolved.driver_id, &ep.id));
            let account_id = resolved.account_id.clone().unwrap_or_else(|| ep.id.clone());
            let launch = CliLaunch {
                #[cfg(test)]
                test_client: server.test_client.clone(),
                backend: effective_backend,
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
                guardrails,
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
                result = std::panic::AssertUnwindSafe(cli_session).catch_unwind() => result.unwrap_or_else(|payload| {
                    server.cancel_calls();
                    Err(crate::runtime::format_panic_error("CLI session panicked", payload).into())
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
            let wrote_already = g.has_writes() || has_written.load(Ordering::Acquire);
            if let Err(e) = &result
                && let Some(action) = self
                    .classify_cli_failure(
                        e,
                        pool,
                        &lease,
                        model,
                        &excluded,
                        quota_guards,
                        guardrails.auto_substitute,
                        wrote_already,
                        turn,
                        released.is_ok() && server_closed.is_ok(),
                        adaptive_single_pool,
                    )
                    .await
            {
                for text in steers {
                    history.user(turn.redactor.text(&text));
                }
                match action {
                    CliFailureAction::ReturnRotatable(failure) => return Err(failure),
                    CliFailureAction::RotateWithinPool(reason) => {
                        excluded.insert(ep.id.clone());
                        failed = Some((ep.id.clone(), reason));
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
            result.map_err(|e| DriverFailure::Terminal(e.err))?;
            self.pool.report_for_lease(
                &lease,
                EndpointOutcome::Ok {
                    latency_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
                },
            );
            return Ok(());
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "evaluates CLI failure outcome and cross-pool rotation eligibility"
    )]
    async fn classify_cli_failure(
        &self,
        e: &CliError,
        pool: &str,
        lease: &os_pool::PoolLease,
        model: Option<&str>,
        excluded: &HashSet<String>,
        quota_guards: Option<&QuotaGuardRegistry>,
        auto_substitute: bool,
        wrote_already: bool,
        turn: &Turn,
        cleanup_ok: bool,
        adaptive_single_pool: bool,
    ) -> Option<CliFailureAction> {
        let endpoint_id = lease.endpoint.id.as_str();
        let outcome_to_report = if e.quota_exhausted {
            Some(EndpointOutcome::QuotaExhausted {
                resets_at_ms: e.resets_at_ms,
                window: QuotaWindowKind::FiveHour,
            })
        } else if let Some(out) = e.status.and_then(|s| outcome(s, None)) {
            Some(out)
        } else if e.is_spawn_failure && !turn.cancel.is_cancelled() {
            Some(EndpointOutcome::ServerError { status: 503 })
        } else {
            None
        }?;

        let is_rate_limit_429 = matches!(outcome_to_report, EndpointOutcome::RateLimited { .. });
        let is_quota = matches!(outcome_to_report, EndpointOutcome::QuotaExhausted { .. });
        self.pool.report_for_lease(lease, outcome_to_report);
        if let Some(guards) = quota_guards {
            if is_quota {
                guards.mark_exhausted(pool, e.resets_at_ms, QuotaWindowKind::FiveHour);
            } else if is_rate_limit_429 {
                let mut check_excluded = excluded.clone();
                check_excluded.insert(endpoint_id.to_owned());
                let no_more_in_pool = matches!(
                    self.pool
                        .resolve_adaptive_candidate_for_thread_async(
                            &[pool.to_owned()],
                            None,
                            model,
                            &check_excluded,
                            None,
                            None,
                            Some(&turn.ctx.thread_id),
                            false,
                        )
                        .await,
                    Err(PoolError::NoHealthyEndpoint(_))
                );
                if no_more_in_pool {
                    guards.mark_exhausted(pool, e.resets_at_ms, QuotaWindowKind::Unknown);
                }
            }
        }
        if auto_substitute && !wrote_already && !turn.cancel.is_cancelled() && cleanup_ok {
            let reason = e.err.to_string();
            if adaptive_single_pool {
                return Some(CliFailureAction::ReturnRotatable(
                    DriverFailure::Attempted {
                        endpoint_id: endpoint_id.to_owned(),
                        error: error(reason.clone()),
                        reason,
                    },
                ));
            }
            return Some(CliFailureAction::RotateWithinPool(reason));
        }
        None
    }
}

enum CliFailureAction {
    ReturnRotatable(DriverFailure),
    RotateWithinPool(String),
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

#[expect(
    clippy::too_many_arguments,
    reason = "runs external CLI stdio session loop"
)]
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
    let cli_io = interruptible(&t.cancel, launcher.launch(base_launch))
        .await
        .map_err(|err| CliError {
            err,
            status: None,
            quota_exhausted: false,
            resets_at_ms: None,
            is_spawn_failure: !t.cancel.is_cancelled(),
        })?;
    let mut io = SessionIo {
        raw: cli_io,
        cancel: &t.cancel,
    };
    let mut state = DriverState::new();
    let mut deltas = crate::redaction::DeltaStream::new(t);
    let mut recorded = HashSet::new();
    let mut model = base_launch
        .model
        .clone()
        .unwrap_or_else(|| "unknown".into());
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
                gate.lock().await.user(&s.text);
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
                        state.turn_id.clear();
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
                    let repair = loop {
                        let snap = {
                            let g = gate.lock().await;
                            g.begin_verify()?
                        };
                        let issues = interruptible(&t.cancel, async {
                            Ok::<_, RuntimeError>(
                                snap.studio
                                    .verify_edits(&snap.ctx, &snap.targets)
                                    .await
                                    .unwrap_or_else(|e| vec![e.to_string()]),
                            )
                        })
                        .await?;
                        let mut g = gate.lock().await;
                        match g.commit_verify(snap.generation, issues) {
                            Ok(repair) => {
                                if repair.is_none() && pending.is_empty() && steering.is_empty() {
                                    g.seal();
                                    return Ok(());
                                }
                                if let Some(s) = &repair {
                                    g.user(s);
                                }
                                break repair;
                            }
                            Err(RuntimeError::Conflict(_))
                                if !g.is_sealed() && !g.is_lease_lost() =>
                            {
                                // Concurrent MCP gate activity invalidated the snapshot; re-verify.
                                continue;
                            }
                            Err(err) => return Err(err.into()),
                        }
                    };
                    if let Some(s) = repair {
                        let req_id = state.alloc_id();
                        if let Some(frame) =
                            driver.steer_frame(req_id, &state.session_id, &state.turn_id, &s)
                        {
                            io.send(frame).await?;
                            verifying = Some((req_id, s));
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
                            resume_session_id: (!state.session_id.is_empty())
                                .then(|| state.session_id.clone()),
                            ..base_launch.clone()
                        };
                        io.raw = interruptible(&t.cancel, launcher.launch(&relaunch))
                            .await
                            .map_err(|err| CliError {
                                err,
                                status: None,
                                quota_exhausted: false,
                                resets_at_ms: None,
                                is_spawn_failure: !t.cancel.is_cancelled(),
                            })?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CanonicalMessage, wire::ImageInput};

    #[test]
    fn handoff_handles_valid_images_and_rejects_malformed_transcript_without_panicking() {
        let driver = CliDriverRegistry::default();
        let acp = driver.get(&os_pool::CliProtocol::Acp).unwrap();

        let history = CanonicalTranscript {
            messages: vec![CanonicalMessage::User {
                text: "look".into(),
                images: vec![ImageInput {
                    mime: "image/png".into(),
                    base64: "AAAA".into(),
                }],
            }],
        };
        let handoff = Handoff::new(&history, "sys", acp).unwrap();
        assert_eq!(handoff.images.len(), 1);
        assert!(handoff.text.contains("sys"));
        assert!(handoff.text.contains("\"attachment\":1"));
    }
}

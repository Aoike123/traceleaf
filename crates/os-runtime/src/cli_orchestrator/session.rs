use super::*;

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
pub(super) async fn session(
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

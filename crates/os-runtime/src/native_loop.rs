//! Direct API turns share one transcript and keep the selected endpoint after a tool writes.

use crate::{
    CanonicalMessage, CanonicalTranscript, DriverFailure, RuntimeError, RuntimeEvent, error,
    now_ms,
    runtime::Turn,
    scoped_mcp::{
        WriteLeaseSession, combined_writer_cancel, validate_and_compile_tool_schemas,
        validate_compiled_arguments,
    },
    wire::{
        SseParser, StreamOutput, Usage, WireError, WireProtocolRegistry, WireRequest,
        WireTransport, build_request_with_registry,
    },
};
use futures_util::FutureExt;
use os_pool::{
    EndpointKind, EndpointKindFilter, EndpointOutcome, LlmProtocol, PoolAcquireRequest, PoolError,
    PoolRouter, QuotaGuardRegistry, QuotaWindowKind, RoutingStrategy,
};
use os_studio_sdk::{
    CompiledToolSchema, StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult,
};
use os_telemetry::TelemetryStore;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub use crate::context::{
    ByteEstimator, ContextEstimator, ContextSections, ModelContextEstimator, RequestContext,
};

pub(crate) fn acquire_request(
    pool: &str,
    model: Option<&str>,
    turn: &Turn,
    excluded: &HashSet<String>,
    vision: bool,
    required_kind: EndpointKindFilter,
) -> PoolAcquireRequest {
    PoolAcquireRequest {
        pool_id: pool.into(),
        required_kind: Some(required_kind),
        model: model.map(str::to_owned),
        thread_id: Some(turn.ctx.thread_id.clone()),
        require_vision: vision,
        strategy: RoutingStrategy::StickyPriority,
        exclude_endpoint_ids: excluded.clone(),
    }
}
pub(crate) fn outcome(status: u16, retry_after_ms: Option<u64>) -> Option<EndpointOutcome> {
    match status {
        401 | 403 => Some(EndpointOutcome::AuthInvalid {
            reason: format!("HTTP {status}"),
        }),
        429 => Some(EndpointOutcome::RateLimited { retry_after_ms }),
        500..=599 => Some(EndpointOutcome::ServerError { status }),
        _ => None,
    }
}
pub(crate) async fn interruptible<T, E: std::fmt::Display>(
    cancel: &CancellationToken,
    f: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, RuntimeError> {
    tokio::select! {biased; _=cancel.cancelled()=>Err(error("turn cancelled")),v=f=>v.map_err(error)}
}

pub(crate) async fn call_tool_cancellable(
    studio: &dyn StudioPlugin,
    ctx: &StudioSessionCtx,
    call: &ToolCall,
    cancel: &CancellationToken,
) -> Result<ToolResult, RuntimeError> {
    if cancel.is_cancelled() {
        return Err(error("turn cancelled"));
    }
    let running = studio.call_tool(ctx, call.clone());
    tokio::pin!(running);
    tokio::select! {
        biased;
        result = &mut running => result.map_err(error),
        _ = cancel.cancelled() => {
            // A blocking writer can outlive its Rust future. Keep polling it, and keep
            // the leases heartbeating, even if the cancellation hook itself fails or panics.
            let hook = std::panic::AssertUnwindSafe(studio.cancel_tool(ctx, &call.call_id));
            let running = std::panic::AssertUnwindSafe(running);
            let (cancelled, result) = tokio::join!(hook.catch_unwind(), running.catch_unwind());
            cancelled
                .map_err(|payload| crate::runtime::format_panic_error("studio cancellation panicked", payload))?
                .map_err(error)?;
            // A write may already have committed or released its workspace before cancellation.
            result
                .map_err(|payload| crate::runtime::format_panic_error("studio tool panicked during cancellation", payload))?
                .map_err(error)
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct PinnedEndpointSnapshot {
    endpoint_id: String,
    generation: u64,
    credential_digest: String,
    origin: Option<String>,
}

pub struct NativeLoopDriver {
    pub pool: Arc<dyn PoolRouter>,
    pub transport: Arc<dyn WireTransport>,
    pub telemetry: Arc<dyn TelemetryStore>,
    pub estimator: Arc<dyn ContextEstimator>,
    pub max_steps: usize,
}
struct TimedStream {
    output: Result<StreamOutput, WireError>,
    usage: Option<Usage>,
    first: Option<Duration>,
    duration: Option<Duration>,
}
pub(crate) struct NativeRunRequest<'a> {
    pub(crate) turn: &'a mut Turn,
    pub(crate) studio: Arc<dyn StudioPlugin>,
    pub(crate) lease_manager: &'a Arc<dyn os_governance::LeaseManager>,
    pub(crate) history: &'a mut CanonicalTranscript,
    pub(crate) pool_id: &'a str,
    pub(crate) model: &'a str,
    pub(crate) effort: Option<&'a str>,
    pub(crate) auto_substitute: bool,
    pub(crate) preferred_endpoint_id: Option<&'a str>,
    pub(crate) initial_excluded: Option<&'a HashSet<String>>,
    pub(crate) has_written: Arc<AtomicBool>,
    pub(crate) quota_guards: Option<&'a QuotaGuardRegistry>,
    pub(crate) adaptive_single_pool: bool,
    pub(crate) wire_protocols: Option<&'a WireProtocolRegistry>,
}

impl NativeLoopDriver {
    async fn stream(
        &self,
        r: WireRequest,
        p: LlmProtocol,
        turn: &Turn,
        start: Instant,
        wire_protocols: Option<&WireProtocolRegistry>,
    ) -> TimedStream {
        let mut parser = SseParser::with_registry(p, wire_protocols);
        let mut first = None;
        let mut last = None;
        let mut deltas = crate::redaction::DeltaStream::new(turn);
        let mut emit = |ch, text: &str| deltas.push(ch, text);
        let read = async {
            let mut body = self.transport.send(r).await?;
            while let Some(chunk) = body.next_chunk().await? {
                let received = Instant::now();
                let before = parser.generated_events();
                let pushed = parser.push(&chunk, &mut emit);
                if parser.generated_events() != before {
                    first.get_or_insert(received);
                    last = Some(received);
                }
                pushed?;
                if parser.terminal {
                    break;
                }
            }
            parser.finish(&mut emit)
        };
        let output = tokio::select! {
            biased;
            _ = turn.cancel.cancelled() => Err(WireError::Protocol("turn cancelled".into())),
            result = read => result,
        };
        let usage = match &output {
            Ok(out) => {
                if first.is_none() && (!out.text.is_empty() || !out.calls.is_empty()) {
                    first = Some(Instant::now());
                    last = first;
                }
                Some(out.usage.clone())
            }
            Err(_) => parser.received_usage(),
        };
        TimedStream {
            output,
            usage,
            first: first.map(|t| t - start),
            duration: first.zip(last).map(|(first, last)| last - first),
        }
    }

    pub(crate) async fn run_classified(
        &self,
        req: NativeRunRequest<'_>,
    ) -> Result<(), DriverFailure> {
        let NativeRunRequest {
            turn,
            studio,
            lease_manager,
            history,
            pool_id,
            model,
            effort,
            auto_substitute,
            preferred_endpoint_id,
            initial_excluded,
            has_written,
            quota_guards,
            adaptive_single_pool,
            wire_protocols,
        } = req;
        let mut pinned_snapshot: Option<PinnedEndpointSnapshot> = None;
        let mut uncertain_write = false;
        let mut step_endpoint_id: Option<String> = None;
        // Tool results and text steers cannot introduce new user images during this turn.
        let vision = history
            .messages
            .iter()
            .any(|m| matches!(m,CanonicalMessage::User{images,..} if !images.is_empty()));
        let mut first_attempt = true;
        for step in 0..self.max_steps {
            turn.drain_steers(history);
            let block = interruptible(&turn.cancel, studio.render_context(&turn.ctx)).await?;
            let loaded_tools = interruptible(&turn.cancel, studio.list_tools(&turn.ctx)).await?;
            let compiled_schemas = validate_and_compile_tool_schemas(&loaded_tools)
                .map_err(DriverFailure::Terminal)?;
            let tools: Vec<ToolDef> = loaded_tools
                .into_iter()
                .filter(|d| turn.allowed(&d.name))
                .collect();
            let mut excluded = initial_excluded.cloned().unwrap_or_default();
            let mut failed = None;
            let (lease_snapshot, output) = loop {
                let model_filter = (!model.trim().is_empty()).then_some(model);
                let preferred = pinned_snapshot
                    .as_ref()
                    .map(|snap| snap.endpoint_id.as_str())
                    .or(if first_attempt {
                        preferred_endpoint_id
                    } else {
                        None
                    });
                first_attempt = false;
                let acquire_res = tokio::select! {
                    biased;
                    _ = turn.cancel.cancelled() => return Err(DriverFailure::Terminal(error("turn cancelled"))),
                    res = self.pool.acquire_preferred(
                        acquire_request(
                            pool_id,
                            model_filter,
                            turn,
                            &excluded,
                            vision,
                            EndpointKindFilter::LlmApi,
                        ),
                        preferred,
                        turn.cancel.clone(),
                    ) => res,
                };
                let lease = match acquire_res {
                    Ok(lease) => lease,
                    Err(PoolError::NoHealthyEndpoint(msg))
                        if adaptive_single_pool
                            && auto_substitute
                            && !has_written.load(Ordering::Acquire)
                            && pinned_snapshot.is_none() =>
                    {
                        return Err(DriverFailure::ClaimFailed {
                            reason: format!("no healthy endpoint in `{msg}`"),
                            error: error(PoolError::NoHealthyEndpoint(msg)),
                        });
                    }
                    Err(err) => return Err(DriverFailure::Terminal(error(err))),
                };
                let ep = lease.endpoint();
                if let Some(snap) = &pinned_snapshot
                    && (ep.id != snap.endpoint_id
                        || lease.generation() != snap.generation
                        || lease.credential_digest() != snap.credential_digest
                        || lease.origin() != snap.origin.as_deref())
                {
                    return Err(DriverFailure::Terminal(error(
                        "endpoint binding mutated after studio write",
                    )));
                }
                if excluded.contains(&ep.id) {
                    return Err(DriverFailure::Terminal(error(
                        "router returned excluded endpoint",
                    )));
                }
                let EndpointKind::LlmApi { protocol, base_url } = &ep.endpoint_kind else {
                    return Err(DriverFailure::Terminal(error(
                        "native track requires an API endpoint",
                    )));
                };
                let current_snapshot = PinnedEndpointSnapshot {
                    endpoint_id: ep.id.clone(),
                    generation: lease.generation(),
                    credential_digest: lease.credential_digest().to_owned(),
                    origin: lease.origin().map(str::to_owned),
                };
                if failed.is_some()
                    || step_endpoint_id
                        .as_deref()
                        .is_some_and(|prev| prev != ep.id.as_str())
                    || turn
                        .last_endpoint_id
                        .as_deref()
                        .is_some_and(|prev| prev != ep.id.as_str())
                {
                    history.strip_native_blocks();
                }
                step_endpoint_id = Some(ep.id.clone());
                turn.last_endpoint_id = Some(ep.id.clone());
                if let Some((from, reason)) = failed.take() {
                    turn.failover(from, ep.id.clone(), reason);
                }
                if let Some(secret) = lease.secret_str() {
                    turn.redactor.add(secret);
                    for message in &mut history.messages {
                        turn.redactor.message(message);
                    }
                }
                let effective_model = if model.trim().is_empty() {
                    ep.models
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "gpt-5.4".into())
                } else {
                    model.to_owned()
                };
                let sections = turn.sections(&block.guide, &block.state);
                let system = turn.redactor.text(&sections.transform_context());
                let req = build_request_with_registry(
                    wire_protocols,
                    protocol,
                    base_url,
                    lease.secret_str(),
                    &effective_model,
                    effort,
                    &system,
                    history,
                    &tools,
                )?;
                let (context, exact) = self.estimator.estimate_with_registry(
                    &RequestContext {
                        protocol,
                        model: &effective_model,
                        request: &req.body,
                        sections: &sections,
                    },
                    wire_protocols,
                );
                turn.emit(RuntimeEvent::ContextSnapshot {
                    thread_id: turn.ctx.thread_id.clone(),
                    turn_id: turn.id.clone(),
                    exact,
                    breakdown: context.clone(),
                });
                let start = Instant::now();
                let endpoint_id = ep.id.clone();
                let stream = self
                    .stream(req, protocol.clone(), turn, start, wire_protocols)
                    .await;
                if let Some(u) = &stream.usage {
                    self.record_stream_usage(
                        turn,
                        step,
                        pool_id,
                        &endpoint_id,
                        &effective_model,
                        u,
                        context,
                        &stream,
                        start,
                    )
                    .await?;
                }
                let wrote_already =
                    has_written.load(Ordering::Acquire) || pinned_snapshot.is_some();
                match stream.output {
                    Ok(output) => {
                        self.pool.report_for_lease(
                            &lease,
                            EndpointOutcome::Ok {
                                latency_ms: u64::try_from(start.elapsed().as_millis())
                                    .unwrap_or(u64::MAX),
                            },
                        );
                        drop(lease);
                        break (current_snapshot, output);
                    }
                    Err(WireError::QuotaExhausted {
                        resets_at_ms,
                        window,
                    }) => {
                        self.pool.report_for_lease(
                            &lease,
                            EndpointOutcome::QuotaExhausted {
                                resets_at_ms,
                                window,
                            },
                        );
                        drop(lease);
                        if let Some(guards) = quota_guards {
                            guards.mark_exhausted(pool_id, resets_at_ms, window);
                        }
                        if !auto_substitute {
                            return Err(DriverFailure::Terminal(error(
                                "quota exhausted: automatic substitution disabled",
                            )));
                        }
                        if wrote_already {
                            return Err(DriverFailure::Terminal(error(
                                "quota exhausted after studio write; endpoint pinned",
                            )));
                        }
                        if adaptive_single_pool {
                            return Err(DriverFailure::Attempted {
                                endpoint_id,
                                reason: "quota exhausted".into(),
                                error: error("upstream quota exhausted"),
                            });
                        }
                        excluded.insert(endpoint_id.clone());
                        failed = Some((endpoint_id, "quota exhausted".into()));
                    }
                    Err(WireError::Http {
                        status,
                        retry_after_ms,
                    }) => {
                        let Some(endpoint_outcome) = outcome(status, retry_after_ms) else {
                            drop(lease);
                            return Err(DriverFailure::Terminal(error(WireError::Http {
                                status,
                                retry_after_ms,
                            })));
                        };
                        self.pool.report_for_lease(&lease, endpoint_outcome);
                        drop(lease);
                        if !auto_substitute {
                            return Err(DriverFailure::Terminal(error(format!(
                                "HTTP {status}: automatic substitution disabled"
                            ))));
                        }
                        if wrote_already {
                            return Err(DriverFailure::Terminal(error(format!(
                                "HTTP {status} after studio write; endpoint pinned"
                            ))));
                        }
                        excluded.insert(endpoint_id.clone());
                        if status == 429
                            && let Some(guards) = quota_guards
                        {
                            let mut check_excluded = excluded.clone();
                            check_excluded.insert(endpoint_id.clone());
                            let no_more_in_pool = matches!(
                                self.pool
                                    .resolve_adaptive_candidate_for_thread_async(
                                        &[pool_id.to_owned()],
                                        None,
                                        model_filter,
                                        &check_excluded,
                                        None,
                                        None,
                                        Some(&turn.ctx.thread_id),
                                        vision,
                                    )
                                    .await,
                                Err(PoolError::NoHealthyEndpoint(_))
                            );
                            if no_more_in_pool {
                                let resets = retry_after_ms.map(|ms| {
                                    now_ms().saturating_add(i64::try_from(ms).unwrap_or(i64::MAX))
                                });
                                guards.mark_exhausted(pool_id, resets, QuotaWindowKind::Unknown);
                            }
                        }
                        if adaptive_single_pool {
                            return Err(DriverFailure::Attempted {
                                endpoint_id,
                                reason: format!("HTTP {status}"),
                                error: error(WireError::Http {
                                    status,
                                    retry_after_ms,
                                }),
                            });
                        }
                        failed = Some((endpoint_id, format!("HTTP {status}")));
                    }
                    Err(WireError::Protocol(msg)) => {
                        let is_pre_stream = stream.first.is_none();
                        if !turn.cancel.is_cancelled() && is_pre_stream && !wrote_already {
                            self.pool.report_for_lease(
                                &lease,
                                EndpointOutcome::ServerError { status: 502 },
                            );
                            drop(lease);
                            if auto_substitute && adaptive_single_pool {
                                return Err(DriverFailure::Attempted {
                                    endpoint_id,
                                    reason: msg.clone(),
                                    error: error(WireError::Protocol(msg)),
                                });
                            }
                        } else {
                            drop(lease);
                        }
                        return Err(DriverFailure::Terminal(error(WireError::Protocol(msg))));
                    }
                }
            };
            let StreamOutput {
                text,
                calls,
                native,
                ..
            } = output;
            let mut assistant = CanonicalMessage::Assistant {
                text,
                calls: calls.clone(),
                native,
            };
            turn.redactor.message(&mut assistant);
            history.messages.push(assistant);
            let had_tools = !calls.is_empty();
            let leases = WriteLeaseSession::new(lease_manager.clone(), &turn.ctx);
            let batch = run_tools(
                turn,
                &studio,
                &leases,
                history,
                &tools,
                &compiled_schemas,
                calls,
                &has_written,
                &mut uncertain_write,
            )
            .await;
            leases.release().await?;
            let wrote = batch?;
            if leases.lost_lease.is_cancelled() {
                return Err(DriverFailure::Terminal(RuntimeError::Conflict(
                    "studio lease expired".into(),
                )));
            }
            if turn.cancel.is_cancelled() {
                return Err(DriverFailure::Terminal(error("turn cancelled")));
            }
            if !had_tools && !turn.drain_steers(history) {
                return Ok(());
            }
            if wrote || !auto_substitute {
                pinned_snapshot.get_or_insert(lease_snapshot);
            }
        }
        Err(DriverFailure::Terminal(error("native step limit reached")))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "records per-attempt stream telemetry cleanly"
    )]
    async fn record_stream_usage(
        &self,
        turn: &Turn,
        step: usize,
        pool_id: &str,
        endpoint_id: &str,
        effective_model: &str,
        usage: &Usage,
        context: os_telemetry::ContextBreakdown,
        stream: &TimedStream,
        start: Instant,
    ) -> Result<(), RuntimeError> {
        // Each attempted endpoint can independently report billable usage.
        let key = format!("{}:{}:{step}:{endpoint_id}", turn.ctx.thread_id, turn.id);
        let mut call = turn.usage_call(key, "native", pool_id, endpoint_id, effective_model, usage);
        call.context = Some(context);
        call.ttft_ms = stream
            .first
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        call.stream_duration_ms = stream
            .duration
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        call.stream_tok_per_sec = stream
            .duration
            .filter(|d| !d.is_zero())
            .map(|d| usage.output as f64 / d.as_secs_f64());
        call.created_at_ms -= i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
        turn.record_usage(&*self.telemetry, call).await
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "executes tool batch with shared write and uncertainty flags"
)]
async fn run_tools(
    turn: &mut Turn,
    studio: &Arc<dyn StudioPlugin>,
    leases: &WriteLeaseSession,
    history: &mut CanonicalTranscript,
    tools: &[ToolDef],
    compiled_schemas: &HashMap<String, CompiledToolSchema>,
    calls: Vec<ToolCall>,
    has_written: &Arc<AtomicBool>,
    uncertain_write: &mut bool,
) -> Result<bool, RuntimeError> {
    if calls.is_empty() {
        return Ok(false);
    }
    let mut definitions = HashMap::with_capacity(tools.len());
    for def in tools {
        definitions.entry(def.name.as_str()).or_insert(def);
    }
    let mut wrote = false;
    let mut panic_error: Option<RuntimeError> = None;
    for call in calls {
        let begin = Instant::now();
        turn.tool_started(&call);
        let def = definitions.get(call.name.as_str()).copied();
        let compiled = compiled_schemas.get(call.name.as_str());
        let result = if panic_error.is_some() {
            Err(error("tool skipped after a studio panic"))
        } else {
            let invoke = invoke_tool(
                turn,
                studio,
                leases,
                def,
                compiled,
                &call,
                &mut wrote,
                has_written,
                *uncertain_write,
            );
            std::panic::AssertUnwindSafe(invoke)
                .catch_unwind()
                .await
                .unwrap_or_else(|payload| {
                    let err = crate::runtime::format_panic_error("studio tool panicked", payload);
                    let redacted = error(turn.redactor.text(&err.to_string()));
                    panic_error = Some(error(redacted.to_string()));
                    Err(redacted)
                })
        };
        if let Some(binding) = &turn.workspace
            && result.as_ref().is_ok_and(|r| r.workspace_released)
        {
            binding.tool_returned().await;
        }
        let r = result.unwrap_or_else(|e| ToolResult {
            ok: false,
            content: vec![serde_json::json!({"type":"text","text":e.to_string()})],
            ..Default::default()
        });
        turn.tool_finished(&call, &r, begin);
        if !r.wrote_targets.is_empty() {
            wrote = true;
            has_written.store(true, Ordering::Release);
        }
        if def.is_some_and(|d| d.is_write) && !r.ok && r.wrote_targets.is_empty() {
            *uncertain_write = true;
        }
        history.messages.push(CanonicalMessage::Tool {
            call: turn.redactor.call(&call),
            result: turn.redactor.result(r),
        });
    }
    if let Some(err) = panic_error {
        Err(err)
    } else {
        Ok(wrote)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "invokes one tool call with write-lease and uncertainty enforcement"
)]
async fn invoke_tool(
    turn: &mut Turn,
    studio: &Arc<dyn StudioPlugin>,
    leases: &WriteLeaseSession,
    definition: Option<&ToolDef>,
    compiled: Option<&CompiledToolSchema>,
    call: &ToolCall,
    wrote: &mut bool,
    has_written: &Arc<AtomicBool>,
    uncertain_write: bool,
) -> Result<ToolResult, RuntimeError> {
    if turn.cancel.is_cancelled() {
        return Err(error("turn cancelled"));
    }
    let def = definition.ok_or_else(|| error("tool outside role/studio allowlist"))?;
    let schema = compiled.ok_or_else(|| error("tool outside role/studio allowlist"))?;
    validate_compiled_arguments(schema, &call.arguments)?;
    if !def.is_write {
        if matches!(call.name.as_str(), "os_delegate" | "os_delegate_start") {
            *wrote = true;
            has_written.store(true, Ordering::Release);
        }
        return call_tool_cancellable(&**studio, &turn.ctx, call, &turn.cancel).await;
    }
    if uncertain_write {
        return Err(error("write tools blocked after uncertain write failure"));
    }
    if leases.lost_lease.is_cancelled() {
        return Err(RuntimeError::Conflict("studio lease expired".into()));
    }
    if let Some(binding) = &turn.workspace {
        binding.bind(&mut turn.ctx, &**studio).await?;
    }
    leases
        .acquire(studio.resolve_lease_keys(&call.name, &call.arguments))
        .await?;
    if turn.cancel.is_cancelled() {
        return Err(error("turn cancelled"));
    }
    if leases.lost_lease.is_cancelled() {
        return Err(RuntimeError::Conflict("studio lease expired".into()));
    }
    *wrote = true;
    has_written.store(true, Ordering::Release);

    // Bind `WriteLeaseRetainer` and lease-loss cancellation to the actual executing writer task
    // so neither turn timeout nor lease expiry can leave an orphaned active writer running.
    let studio_task = studio.clone();
    let ctx_task = turn.ctx.clone();
    let call_task = call.clone();
    let (cancel_task, cancel_bridge) = combined_writer_cancel(&turn.cancel, &leases.lost_lease);
    let retainer = leases.retainer();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let res = std::panic::AssertUnwindSafe(call_tool_cancellable(
            &*studio_task,
            &ctx_task,
            &call_task,
            &cancel_task,
        ))
        .catch_unwind()
        .await;
        retainer.release_if_orphaned().await;
        let _ = done_tx.send(res);
    });
    let res = done_rx.await;
    cancel_bridge.abort();
    match res {
        Ok(Ok(res)) => res,
        Ok(Err(payload)) => std::panic::resume_unwind(payload),
        Err(_) => Err(error("write tool task aborted")),
    }
}

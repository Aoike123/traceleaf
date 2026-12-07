//! Direct API turns share one transcript and keep the selected endpoint after a tool writes.

use crate::scoped_mcp::WriteLeases;
use crate::{runtime::Turn, wire::*, *};
use futures_util::FutureExt;
use os_pool::{
    EndpointKind, EndpointKindFilter, EndpointOutcome, LlmProtocol, PoolAcquireRequest, PoolRouter,
    RoutingStrategy,
};
use os_studio_sdk::{StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult};
use os_telemetry::TelemetryStore;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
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
    pub(crate) studio: &'a dyn StudioPlugin,
    pub(crate) lease_manager: &'a Arc<dyn os_governance::LeaseManager>,
    pub(crate) history: &'a mut CanonicalTranscript,
    pub(crate) pool_id: &'a str,
    pub(crate) model: &'a str,
    pub(crate) effort: Option<&'a str>,
    pub(crate) auto_substitute: bool,
}

impl NativeLoopDriver {
    async fn stream(
        &self,
        r: WireRequest,
        p: LlmProtocol,
        turn: &Turn,
        start: Instant,
    ) -> TimedStream {
        let mut parser = SseParser::new(p);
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

    pub(crate) async fn run(&self, req: NativeRunRequest<'_>) -> Result<(), RuntimeError> {
        let NativeRunRequest {
            turn,
            studio,
            lease_manager,
            history,
            pool_id,
            model,
            effort,
            auto_substitute,
        } = req;
        let mut pinned_endpoint_id: Option<String> = None;
        // Tool results and text steers cannot introduce new user images during this turn.
        let vision = history
            .messages
            .iter()
            .any(|m| matches!(m,CanonicalMessage::User{images,..} if !images.is_empty()));
        for step in 0..self.max_steps {
            turn.drain_steers(history);
            let block = interruptible(&turn.cancel, studio.render_context(&turn.ctx)).await?;
            let tools: Vec<ToolDef> = interruptible(&turn.cancel, studio.list_tools(&turn.ctx))
                .await?
                .into_iter()
                .filter(|d| turn.allowed(&d.name))
                .collect();
            let mut excluded = HashSet::new();
            let mut failed = None;
            let (endpoint_id, output) = loop {
                let lease = interruptible(
                    &turn.cancel,
                    self.pool.acquire(
                        acquire_request(
                            pool_id,
                            Some(model),
                            turn,
                            &excluded,
                            vision,
                            EndpointKindFilter::LlmApi,
                        ),
                        turn.cancel.clone(),
                    ),
                )
                .await?;
                let ep = &lease.endpoint;
                if pinned_endpoint_id.as_ref().is_some_and(|id| id != &ep.id) {
                    return Err(error("cannot change endpoint during a pinned turn"));
                }
                if excluded.contains(&ep.id) {
                    return Err(error("router returned excluded endpoint"));
                }
                let EndpointKind::LlmApi { protocol, base_url } = &ep.endpoint_kind else {
                    return Err(error("native track requires an API endpoint"));
                };
                if let Some((from, reason)) = failed.take() {
                    turn.failover(from, ep.id.clone(), reason);
                }
                if let Some(secret) = &lease.secret {
                    turn.redactor.add(secret.as_str());
                    for message in &mut history.messages {
                        turn.redactor.message(message);
                    }
                }
                let sections = turn.sections(&block.guide, &block.state);
                let system = turn.redactor.text(&sections.transform_context());
                let req = build_request(
                    protocol,
                    base_url,
                    lease.secret.as_ref().map(|s| s.as_str()),
                    model,
                    effort,
                    &system,
                    history,
                    &tools,
                )?;
                let (context, exact) = self.estimator.estimate(&RequestContext {
                    protocol,
                    model,
                    request: &req.body,
                    sections: &sections,
                });
                turn.emit(RuntimeEvent::ContextSnapshot {
                    thread_id: turn.ctx.thread_id.clone(),
                    turn_id: turn.id.clone(),
                    exact,
                    breakdown: context.clone(),
                });
                let start = Instant::now();
                let endpoint_id = ep.id.clone();
                let stream = self.stream(req, protocol.clone(), turn, start).await;
                drop(lease);
                if let Some(u) = &stream.usage {
                    // Each attempted endpoint can independently report billable usage.
                    let key = format!("{}:{}:{step}:{endpoint_id}", turn.ctx.thread_id, turn.id);
                    let mut call = turn.usage_call(key, "native", pool_id, &endpoint_id, model, u);
                    call.context = Some(context);
                    call.ttft_ms = stream.first.map(|d| d.as_millis() as u64);
                    call.stream_duration_ms = stream.duration.map(|d| d.as_millis() as u64);
                    call.stream_tok_per_sec = stream
                        .duration
                        .filter(|d| !d.is_zero())
                        .map(|d| u.output as f64 / d.as_secs_f64());
                    call.created_at_ms -= start.elapsed().as_millis() as i64;
                    turn.record_usage(&*self.telemetry, call).await?;
                }
                match stream.output {
                    Ok(output) => {
                        self.pool.report(
                            &endpoint_id,
                            EndpointOutcome::Ok {
                                latency_ms: start.elapsed().as_millis() as u64,
                            },
                        );
                        break (endpoint_id, output);
                    }
                    Err(WireError::Http {
                        status,
                        retry_after_ms,
                    }) => {
                        let Some(endpoint_outcome) = outcome(status, retry_after_ms) else {
                            return Err(error(WireError::Http {
                                status,
                                retry_after_ms,
                            }));
                        };
                        self.pool.report(&endpoint_id, endpoint_outcome);
                        if !auto_substitute {
                            return Err(error(format!(
                                "HTTP {status}: automatic substitution disabled"
                            )));
                        }
                        if pinned_endpoint_id.is_some() {
                            return Err(error(format!(
                                "HTTP {status} after studio write; endpoint pinned"
                            )));
                        }
                        excluded.insert(endpoint_id.clone());
                        failed = Some((endpoint_id, format!("HTTP {status}")));
                    }
                    Err(e) => return Err(error(e)),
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
            let mut leases = WriteLeases::new(lease_manager.clone(), &turn.ctx);
            let batch = run_tools(turn, studio, &mut leases, history, &tools, calls).await;
            leases.release().await?;
            let wrote = batch?;
            if leases.lost_lease.is_cancelled() {
                return Err(error("studio lease expired"));
            }
            if turn.cancel.is_cancelled() {
                return Err(error("turn cancelled"));
            }
            if !had_tools && !turn.drain_steers(history) {
                return Ok(());
            }
            if wrote || !auto_substitute {
                pinned_endpoint_id = Some(endpoint_id);
            }
        }
        Err(error("native step limit reached"))
    }
}

async fn run_tools(
    turn: &mut Turn,
    studio: &dyn StudioPlugin,
    leases: &mut WriteLeases,
    history: &mut CanonicalTranscript,
    tools: &[ToolDef],
    calls: Vec<ToolCall>,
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
        let result = if panic_error.is_some() {
            Err(error("tool skipped after a studio panic"))
        } else {
            let invoke = invoke_tool(
                turn,
                studio,
                leases,
                definitions.get(call.name.as_str()).copied(),
                &call,
                &mut wrote,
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
        wrote |= !r.wrote_targets.is_empty();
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

async fn invoke_tool(
    turn: &mut Turn,
    studio: &dyn StudioPlugin,
    leases: &mut WriteLeases,
    definition: Option<&ToolDef>,
    call: &ToolCall,
    wrote: &mut bool,
) -> Result<ToolResult, RuntimeError> {
    if turn.cancel.is_cancelled() {
        return Err(error("turn cancelled"));
    }
    let def = definition.ok_or_else(|| error("tool outside role/studio allowlist"))?;
    if !def.is_write {
        if matches!(call.name.as_str(), "os_delegate" | "os_delegate_start") {
            *wrote = true;
        }
        return call_tool_cancellable(studio, &turn.ctx, call, &turn.cancel).await;
    }
    crate::scoped_mcp::validate_arguments(def, &call.arguments)?;
    if let Some(binding) = &turn.workspace {
        binding.bind(&mut turn.ctx, studio).await?;
    }
    leases
        .acquire(studio.resolve_lease_keys(&call.name, &call.arguments))
        .await?;
    if turn.cancel.is_cancelled() {
        return Err(error("turn cancelled"));
    }
    *wrote = true;
    call_tool_cancellable(studio, &turn.ctx, call, &turn.cancel).await
}

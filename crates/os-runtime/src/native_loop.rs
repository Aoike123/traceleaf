//! Direct API turns share one transcript and keep the selected endpoint after a tool writes.

use crate::{runtime::Turn, wire::*, *};
use os_pool::{
    EndpointKind, EndpointOutcome, LlmProtocol, PoolAcquireRequest, PoolLease, PoolRouter,
    RoutingStrategy,
};
use os_studio_sdk::{StudioPlugin, ToolDef, ToolResult};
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
) -> PoolAcquireRequest {
    PoolAcquireRequest {
        pool_id: pool.into(),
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

    pub(crate) async fn run(
        &self,
        turn: &mut Turn,
        studio: &dyn StudioPlugin,
        lease_manager: &Arc<dyn os_governance::LeaseManager>,
        history: &mut CanonicalTranscript,
        pool_id: &str,
        model: &str,
        effort: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let mut pinned: Option<PoolLease> = None;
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
            let was_pinned = pinned.is_some();
            let (lease, output) = loop {
                let lease = if let Some(l) = pinned.take() {
                    l
                } else {
                    interruptible(
                        &turn.cancel,
                        self.pool.acquire(
                            acquire_request(pool_id, Some(model), turn, &excluded, vision),
                            turn.cancel.clone(),
                        ),
                    )
                    .await?
                };
                let ep = &lease.endpoint;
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
                let stream = self.stream(req, protocol.clone(), turn, start).await;
                if let Some(u) = &stream.usage {
                    // Each attempted endpoint can independently report billable usage.
                    let key = format!("{}:{}:{step}:{}", turn.ctx.thread_id, turn.id, ep.id);
                    let mut call = turn.usage_call(key, "native", pool_id, &ep.id, model, u);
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
                            &ep.id,
                            EndpointOutcome::Ok {
                                latency_ms: start.elapsed().as_millis() as u64,
                            },
                        );
                        break (lease, output);
                    }
                    Err(WireError::Http {
                        status,
                        retry_after_ms,
                    }) if outcome(status, retry_after_ms).is_some() => {
                        self.pool
                            .report(&ep.id, outcome(status, retry_after_ms).unwrap());
                        if was_pinned {
                            return Err(error(format!(
                                "HTTP {status} after studio write; endpoint pinned"
                            )));
                        }
                        excluded.insert(ep.id.clone());
                        failed = Some((ep.id.clone(), format!("HTTP {status}")));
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
            let mut definitions = HashMap::new();
            if had_tools {
                definitions.reserve(tools.len());
                for definition in &tools {
                    // Preserve the first advertised definition for duplicate tool names.
                    definitions
                        .entry(definition.name.as_str())
                        .or_insert(definition);
                }
            }
            // This request has completed on the required endpoint. Only writes
            // performed by its tool batch can pin the next request.
            let mut wrote = false;
            let mut leases = crate::scoped_mcp::WriteLeases::new(lease_manager.clone(), &turn.ctx);
            for c in calls {
                let begin = Instant::now();
                turn.tool_started(&c);
                let result = if turn.cancel.is_cancelled() {
                    Err("cancelled".to_string())
                } else if let Some(def) = definitions.get(c.name.as_str()).copied() {
                    if def.is_write {
                        async {
                            crate::scoped_mcp::validate_arguments(def, &c.arguments)?;
                            if let Some(binding) = &turn.workspace {
                                binding.bind(&mut turn.ctx, studio).await?;
                            }
                            leases
                                .acquire(studio.resolve_lease_keys(&c.name, &c.arguments))
                                .await?;
                            if turn.cancel.is_cancelled() {
                                return Err(error("turn cancelled"));
                            }
                            wrote = true;
                            let result =
                                studio.call_tool(&turn.ctx, c.clone()).await.map_err(error);
                            if let Some(binding) = &turn.workspace {
                                binding.tool_returned(&c).await;
                            }
                            result
                        }
                        .await
                        .map_err(|e| e.to_string())
                    } else {
                        interruptible(&turn.cancel, studio.call_tool(&turn.ctx, c.clone()))
                            .await
                            .map_err(|e| e.to_string())
                    }
                } else {
                    Err("tool outside role/studio allowlist".to_owned())
                };
                let r = result.unwrap_or_else(|msg| ToolResult {
                    ok: false,
                    content: vec![serde_json::json!({"type":"text","text":msg})],
                    wrote_targets: vec![],
                });
                turn.tool_finished(&c, &r, begin);
                wrote |= !r.wrote_targets.is_empty();
                history.messages.push(CanonicalMessage::Tool {
                    call: turn.redactor.call(&c),
                    result: turn.redactor.result(r),
                });
            }
            leases.release().await?;
            if leases.lost_lease.is_cancelled() {
                return Err(error("studio lease expired"));
            }
            if turn.cancel.is_cancelled() {
                return Err(error("turn cancelled"));
            }
            if !had_tools && !turn.drain_steers(history) {
                return Ok(());
            }
            if wrote {
                pinned = Some(lease);
            }
        }
        Err(error("native step limit reached"))
    }
}

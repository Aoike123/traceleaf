use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use os_core::id::next_id;
use os_core::net::parse_outbound_url;
use os_core::time::now_ms;
use os_pool::{
    DEFAULT_SUBMIT_LEASE_TTL_MS, DispatchClaimDecision, DispatchIntentOptions, DispatchLedgerEntry,
    DispatchSlotDecision, EndpointKind, EndpointKindFilter, EndpointOutcome, ManagedPoolRouter,
    NewDispatchIntent, PoolAcquireRequest, PoolLease, ResumePollLeaseDecision, RoutingStrategy,
};
use os_studio_sdk::{StudioError, StudioSessionCtx, ToolCall, ToolResult};
use os_telemetry::{MediaJobTelemetry, TelemetryStore};
use serde_json::{Value, json};
use studio_video::tools::{
    atomic_write_workspace_bytes, ensure_distinct_voice_audio_paths, hash::sha256_hex,
    resolve_safe_workspace_path,
};
use studio_video_drivers::{
    Credentials, DriverError, HttpClient, JobState, MediaDriver, MediaDriverResult, Operation,
    RemoteJob,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::tools::arg_str_opt;

use super::driver::{MediaGenContext, canonical_media_driver_id, resolve_candidate_pools};
use super::request::{
    DriverRequestBuild, MediaTargets, build_driver_request, validate_and_extract_targets,
    validate_provider_options,
};
use super::voice::{
    commit_voice_synthesis_with_guard, replace_audio_extension, validate_effective_speech_format,
};

/// Safety margin added on top of HTTP submit/poll deadlines for durable dispatch leases.
///
/// Prevents a slow upstream request well within `HttpConfig` timeouts from prematurely
/// expiring its ledger lease before the active heartbeat renews it.
const LEASE_DEADLINE_MARGIN_MS: i64 = 15_000;

fn compute_submit_lease_ttl_ms(media_ctx: &MediaGenContext) -> i64 {
    #[cfg(test)]
    if let Some(override_ms) = media_ctx.submit_lease_ttl_override_ms {
        return override_ms.max(20);
    }
    let deadline_ms = i64::try_from(
        media_ctx
            .http_config
            .request_timeout
            .saturating_add(media_ctx.http_config.connect_timeout)
            .as_millis(),
    )
    .unwrap_or(i64::MAX);
    deadline_ms
        .saturating_add(LEASE_DEADLINE_MARGIN_MS)
        .max(DEFAULT_SUBMIT_LEASE_TTL_MS)
}

fn compute_poll_lease_ttl_ms(media_ctx: &MediaGenContext) -> i64 {
    #[cfg(test)]
    if let Some(override_ms) = media_ctx.submit_lease_ttl_override_ms {
        return override_ms.max(20);
    }
    let poll_ms = i64::try_from(media_ctx.http_config.poll_timeout.as_millis()).unwrap_or(i64::MAX);
    poll_ms
        .saturating_add(LEASE_DEADLINE_MARGIN_MS)
        .max(DEFAULT_SUBMIT_LEASE_TTL_MS)
}

struct LeaseHeartbeatGuard {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl LeaseHeartbeatGuard {
    fn spawn(
        pool_router: Arc<ManagedPoolRouter>,
        job_id: String,
        dispatch_epoch: i64,
        owner_lease_id: String,
        extend_ttl_ms: i64,
    ) -> Self {
        let cancel = CancellationToken::new();
        let cancel_task = cancel.clone();
        let interval_ms = u64::try_from((extend_ttl_ms / 3).clamp(25, 10_000)).unwrap_or(25);
        let task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(interval_ms));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = cancel_task.cancelled() => break,
                    _ = ticker.tick() => {
                        match pool_router.renew_dispatch_lease(
                            &job_id,
                            dispatch_epoch,
                            &owner_lease_id,
                            extend_ttl_ms,
                        ) {
                            Ok(true) => {}
                            Ok(false) | Err(_) => break,
                        }
                    }
                }
            }
        });
        Self { cancel, task }
    }
}

impl Drop for LeaseHeartbeatGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.task.abort();
    }
}

fn replay_tool_result(
    entry: &DispatchLedgerEntry,
    request_fingerprint: &str,
) -> Result<ToolResult, StudioError> {
    if let Some(stored_fp) = entry.request_fingerprint()
        && stored_fp != request_fingerprint
    {
        return Err(StudioError::Validation(format!(
            "idempotency_key parameters do not match completed job `{}`",
            entry.job_id
        )));
    }
    let payload = json!({
        "job_id": entry.job_id,
        "status": "completed",
        "driver_id": canonical_media_driver_id(&entry.driver_id),
        "pool_id": entry.pool_id,
        "endpoint_id": entry.endpoint_id,
        "output_rel_path": entry.output_rel_path,
        "remote_job_id": entry.remote_job_id,
        "replayed": true,
    });
    Ok(ToolResult {
        ok: true,
        content: vec![payload],
        wrote_targets: Vec::new(),
        workspace_released: false,
    })
}

/// Maximum number of terminal retry slots probed per deterministic request key.
///
/// Prevents infinite scans over `job_dispatch_ledger` while supporting repeated
/// regenerations or pre-submit failover attempts on the same target arguments.
const MAX_DISPATCH_ATTEMPT_PROBES: usize = 1024;

struct LeaseTransport {
    driver: Arc<dyn MediaDriver>,
    canonical_driver_id: String,
    endpoint_id: String,
    endpoint_pool_id: String,
    endpoint_generation: u64,
    effective_model: String,
    http: HttpClient,
}

fn canonicalize_json_value(value: &Value, strip_top_level_transient: bool) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                if strip_top_level_transient
                    && matches!(
                        k.as_str(),
                        "idempotency_key"
                            | "expected_doc_rev"
                            | "doc_rev"
                            | "request_id"
                            | "call_id"
                            | "timestamp"
                            | "created_at"
                            | "created_at_ms"
                    )
                {
                    continue;
                }
                sorted.insert(k.clone(), canonicalize_json_value(v, false));
            }
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| canonicalize_json_value(item, false))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn routing_strategy_label(strategy: RoutingStrategy) -> &'static str {
    match strategy {
        RoutingStrategy::StickyPriority => "sticky_priority",
        RoutingStrategy::MostRemaining => "most_remaining",
        RoutingStrategy::ExpiringSoon => "expiring_soon",
        RoutingStrategy::WeightedRoundRobin => "weighted_round_robin",
        RoutingStrategy::LowestLatency => "lowest_latency",
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "captures every canonical identity and parameter axis for request fingerprinting"
)]
fn compute_base_request_key_and_fingerprint(
    thread_id: Option<&str>,
    workspace_id: &str,
    studio_id: &str,
    operation: Operation,
    requested_driver: Option<&str>,
    explicit_pool: Option<&str>,
    pool_strategy: RoutingStrategy,
    targets: &MediaTargets,
    requested_model: Option<&str>,
    args: &Value,
) -> (String, bool, String) {
    let canonical_req_driver = requested_driver
        .map(canonical_media_driver_id)
        .unwrap_or("");
    let canonical_params = canonicalize_json_value(args, true);
    let params_hash = sha256_hex(canonical_params.to_string().as_bytes());
    let fingerprint_payload = json!([
        thread_id.unwrap_or(""),
        workspace_id,
        studio_id,
        operation.tool(),
        canonical_req_driver,
        explicit_pool.map(str::trim).unwrap_or(""),
        routing_strategy_label(pool_strategy),
        requested_model.unwrap_or(""),
        targets.target_rel,
        targets.sentence_id.as_deref().unwrap_or(""),
        targets.timbre_id.as_deref().unwrap_or(""),
        targets.prompt_or_text,
        params_hash,
    ]);
    let request_fingerprint = sha256_hex(fingerprint_payload.to_string().as_bytes());

    if let Some(idem) = arg_str_opt(args, "idempotency_key") {
        let digest = sha256_hex(idem.trim().as_bytes());
        return (
            format!(
                "idem:{workspace_id}:{studio_id}:{}:{}:{digest}",
                thread_id.unwrap_or(""),
                operation.tool()
            ),
            true,
            request_fingerprint,
        );
    }

    (
        format!("rk:{request_fingerprint}"),
        false,
        request_fingerprint,
    )
}

fn encode_remote_job_token(job: &RemoteJob) -> String {
    if job.handle == job.id {
        job.id.clone()
    } else {
        json!({ "id": job.id, "handle": job.handle }).to_string()
    }
}

fn decode_remote_job_token(stored: &str, operation: Operation) -> RemoteJob {
    if stored.starts_with('{')
        && let Ok(parsed) = serde_json::from_str::<Value>(stored)
        && let Some(id) = parsed.get("id").and_then(Value::as_str)
        && let Some(handle) = parsed.get("handle").and_then(Value::as_str)
    {
        return RemoteJob {
            id: id.to_string(),
            handle: handle.to_string(),
            operation,
        };
    }
    RemoteJob {
        id: stored.to_string(),
        handle: stored.to_string(),
        operation,
    }
}

fn format_canonical_origin(raw_url: &str) -> Result<String, StudioError> {
    let parsed =
        parse_outbound_url(raw_url).map_err(|err| StudioError::Message(err.to_string()))?;
    let is_default = matches!(
        (parsed.scheme.as_str(), parsed.port),
        ("http", 80) | ("https", 443)
    );
    let host = if parsed.host.contains(':') && !parsed.host.starts_with('[') {
        format!("[{}]", parsed.host)
    } else {
        parsed.host
    };
    if is_default {
        Ok(format!("{}://{host}", parsed.scheme))
    } else {
        Ok(format!("{}://{host}:{}", parsed.scheme, parsed.port))
    }
}

/// Derives driver, canonical origin, and credentials exclusively from `lease`.
///
/// Rejects any caller-supplied `requested_driver` that disagrees with the leased
/// endpoint's driver BEFORE reading `lease.secret()` or building [`HttpClient`].
fn resolve_lease_transport(
    lease: &PoolLease,
    requested_driver: Option<&str>,
    requested_model: Option<&str>,
    operation: Operation,
    media_ctx: &MediaGenContext,
) -> Result<LeaseTransport, StudioError> {
    let endpoint = lease.endpoint();
    let endpoint_id = endpoint.id.clone();
    let endpoint_pool_id = endpoint.pool_id.clone();
    let (ep_driver_id, ep_base_url) = match &endpoint.endpoint_kind {
        EndpointKind::MediaDriver {
            driver_id,
            base_url,
        } => (driver_id.clone(), base_url.clone()),
        _ => {
            return Err(StudioError::Message(format!(
                "endpoint `{endpoint_id}` is not a MediaDriver"
            )));
        }
    };

    let canonical_driver_id = canonical_media_driver_id(&ep_driver_id);
    if let Some(req_driver) = requested_driver {
        let canonical_requested = canonical_media_driver_id(req_driver);
        if canonical_requested != canonical_driver_id {
            return Err(StudioError::Validation(format!(
                "requested driver `{req_driver}` does not match leased endpoint `{endpoint_id}` driver `{ep_driver_id}`"
            )));
        }
    }

    let Some(driver) = media_ctx.driver_registry.get_arc(canonical_driver_id) else {
        return Err(StudioError::Validation(format!(
            "unknown media driver `{ep_driver_id}`"
        )));
    };

    let base_url = ep_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| driver.default_base_url(operation));

    if let Some(lease_origin) = lease.origin() {
        let resolved_origin = format_canonical_origin(base_url)?;
        if resolved_origin != lease_origin {
            return Err(StudioError::Validation(format!(
                "resolved endpoint origin `{resolved_origin}` mismatches lease origin `{lease_origin}`"
            )));
        }
    }

    let effective_model = requested_model
        .map(str::to_string)
        .or_else(|| endpoint.models.first().cloned())
        .or_else(|| {
            driver
                .descriptor()
                .default_models
                .get(operation.category())
                .and_then(|models| models.first().cloned())
        })
        .unwrap_or_default();

    let secret = lease.secret_str().unwrap_or_default().to_owned();
    let http = HttpClient::new(
        base_url,
        Credentials::bearer(Zeroizing::new(secret)),
        media_ctx.http_config.clone(),
    )
    .map_err(|err| StudioError::Message(err.to_string()))?;

    Ok(LeaseTransport {
        driver,
        canonical_driver_id: canonical_driver_id.to_string(),
        endpoint_id,
        endpoint_pool_id,
        endpoint_generation: lease.generation(),
        effective_model,
        http,
    })
}

async fn download_asset(
    media_ctx: &MediaGenContext,
    url: &str,
) -> Result<(Option<String>, Vec<u8>), DriverError> {
    #[cfg(test)]
    if let Some(downloader) = &media_ctx.asset_downloader {
        return downloader.download(url, &media_ctx.http_config).await;
    }
    HttpClient::download_asset_url(url, &media_ctx.http_config).await
}

pub(crate) async fn execute_media_tool(
    ctx: &StudioSessionCtx,
    call: &ToolCall,
    media_ctx: &MediaGenContext,
) -> Result<ToolResult, StudioError> {
    let pool_router = media_ctx.pool_router.as_ref().ok_or_else(|| {
        StudioError::Message("media pool router is not wired into VideoStudioBridge".into())
    })?;
    let telemetry = media_ctx.telemetry.as_ref().ok_or_else(|| {
        StudioError::Message("telemetry store is not wired into VideoStudioBridge".into())
    })?;

    let operation = match call.name.as_str() {
        "vw_generate_image" => Operation::Image,
        "vw_generate_video" => Operation::Video,
        "vw_synthesize_voice" => Operation::Speech,
        other => {
            return Err(StudioError::Validation(format!(
                "unsupported media generation tool: {other}"
            )));
        }
    };

    let args = &call.arguments;
    validate_provider_options(args)?;
    let workspace_id = if ctx.workspace_id.trim().is_empty() {
        "ws_default"
    } else {
        ctx.workspace_id.as_str()
    };
    let studio_id = if ctx.studio_id.trim().is_empty() {
        "video"
    } else {
        ctx.studio_id.as_str()
    };
    let thread_id = (!ctx.thread_id.trim().is_empty()).then(|| ctx.thread_id.clone());
    let pack = if operation == Operation::Speech {
        "voice"
    } else {
        "generation"
    };

    let targets = validate_and_extract_targets(ctx, operation, args)?;

    let explicit_pool = arg_str_opt(args, "pool_id");
    let requested_driver = arg_str_opt(args, "driver_id");
    let requested_model = arg_str_opt(args, "model");
    let pool_strategy = RoutingStrategy::StickyPriority;

    let (base_request_key, explicit_idempotency, request_fingerprint) =
        compute_base_request_key_and_fingerprint(
            thread_id.as_deref(),
            workspace_id,
            studio_id,
            operation,
            requested_driver.as_deref(),
            explicit_pool.as_deref(),
            pool_strategy,
            &targets,
            requested_model.as_deref(),
            args,
        );

    match pool_router
        .probe_dispatch_slot(
            &base_request_key,
            explicit_idempotency,
            MAX_DISPATCH_ATTEMPT_PROBES,
        )
        .map_err(|err| StudioError::Message(err.to_string()))?
    {
        DispatchSlotDecision::Resume { entry } => {
            return resume_accepted_dispatch(
                ctx,
                media_ctx,
                pool_router,
                telemetry,
                operation,
                workspace_id,
                studio_id,
                thread_id,
                pack,
                &targets,
                &request_fingerprint,
                requested_driver.as_deref(),
                requested_model.as_deref(),
                entry,
            )
            .await;
        }
        DispatchSlotDecision::Replay { entry } => {
            return replay_tool_result(&entry, &request_fingerprint);
        }
        DispatchSlotDecision::InProgress { job_id, .. } => {
            return Err(StudioError::Message(format!(
                "media job already submitting (job_id={job_id})"
            )));
        }
        DispatchSlotDecision::FrozenAmbiguous { job_id, reason } => {
            return Err(StudioError::Message(format!(
                "media generation frozen fail-closed (job_id={job_id}): {reason}"
            )));
        }
        DispatchSlotDecision::Fresh { .. } => {}
    }

    let candidate_pools = resolve_candidate_pools(
        pool_router,
        explicit_pool.as_deref(),
        requested_driver.as_deref(),
        requested_model.as_deref(),
    )?;

    let submit_lease_ttl_ms = compute_submit_lease_ttl_ms(media_ctx);
    let poll_lease_ttl_ms = compute_poll_lease_ttl_ms(media_ctx);
    let mut excluded_endpoints = HashSet::new();
    let mut min_retry_slot: Option<usize> = None;

    'pool_loop: for pool_id in &candidate_pools {
        loop {
            let job_id = next_id("mjob");
            let dispatch_epoch = 1i64;
            let created_at_ms = now_ms();
            let acquire_req = PoolAcquireRequest {
                pool_id: pool_id.clone(),
                required_kind: Some(EndpointKindFilter::MediaDriver),
                model: requested_model.clone(),
                thread_id: thread_id.clone(),
                require_vision: false,
                strategy: pool_strategy,
                exclude_endpoint_ids: excluded_endpoints.clone(),
            };
            let lease = match pool_router
                .acquire_for_job(acquire_req, &job_id, CancellationToken::new())
                .await
            {
                Ok(lease) => lease,
                Err(os_pool::PoolError::NoHealthyEndpoint(_)) => continue 'pool_loop,
                Err(err) => return Err(StudioError::Message(err.to_string())),
            };

            let transport = match resolve_lease_transport(
                &lease,
                requested_driver.as_deref(),
                requested_model.as_deref(),
                operation,
                media_ctx,
            ) {
                Ok(t) => t,
                Err(err) => {
                    drop(lease);
                    return Err(err);
                }
            };

            let job_record = MediaJobTelemetry {
                job_id: job_id.clone(),
                workspace_id: workspace_id.to_string(),
                studio_id: studio_id.to_string(),
                thread_id: thread_id.clone(),
                deliverable_id: None,
                node_id: None,
                pack: pack.to_string(),
                operation: operation.tool().to_string(),
                pool_id: transport.endpoint_pool_id.clone(),
                endpoint_id: transport.endpoint_id.clone(),
                driver_id: transport.canonical_driver_id.to_string(),
                model: (!transport.effective_model.is_empty())
                    .then(|| transport.effective_model.clone()),
                status: "running".to_string(),
                duration_ms: None,
                cost_usd: None,
                output_rel_path: Some(targets.target_rel.clone()),
                created_at_ms,
                finished_at_ms: None,
            };

            let request = match build_driver_request(DriverRequestBuild {
                ctx,
                operation,
                canonical_driver_id: &transport.canonical_driver_id,
                driver_descriptor: transport.driver.descriptor(),
                model: (!transport.effective_model.is_empty())
                    .then_some(transport.effective_model.as_str()),
                args,
                timbre_id: targets.timbre_id.as_deref(),
                prompt_or_text: &targets.prompt_or_text,
                voice_resolver: media_ctx.voice_resolver.as_ref(),
            })
            .await
            {
                Ok(req) => req,
                Err(err) => {
                    drop(lease);
                    return Err(err);
                }
            };

            if operation == Operation::Speech
                && let Err(err) =
                    validate_effective_speech_format(&request, transport.driver.as_ref())
            {
                drop(lease);
                return Err(err);
            }

            let protocol_transform_version = transport.driver.protocol_transform_version();
            let owner_lease_id = next_id("dlease");
            let (ledger_entry, claimed_attempt_index) = match pool_router
                .claim_dispatch_slot_and_intent(
                    &base_request_key,
                    explicit_idempotency,
                    MAX_DISPATCH_ATTEMPT_PROBES,
                    min_retry_slot,
                    NewDispatchIntent {
                        job_id: job_id.clone(),
                        request_key: None,
                        dispatch_epoch,
                        pool_id: transport.endpoint_pool_id.clone(),
                        endpoint_id: transport.endpoint_id.clone(),
                        endpoint_generation: transport.endpoint_generation,
                        driver_id: transport.canonical_driver_id.to_string(),
                        output_rel_path: Some(targets.target_rel.clone()),
                    },
                    DispatchIntentOptions {
                        owner_lease_id: Some(owner_lease_id.clone()),
                        lease_ttl_ms: Some(submit_lease_ttl_ms),
                        request_fingerprint: Some(request_fingerprint.clone()),
                    },
                    protocol_transform_version.as_deref(),
                )
                .map_err(|err| StudioError::Message(err.to_string()))?
            {
                DispatchClaimDecision::Claimed {
                    entry,
                    attempt_index,
                } => (entry, attempt_index),
                DispatchClaimDecision::Resume { entry } => {
                    drop(lease);
                    return resume_accepted_dispatch(
                        ctx,
                        media_ctx,
                        pool_router,
                        telemetry,
                        operation,
                        workspace_id,
                        studio_id,
                        thread_id,
                        pack,
                        &targets,
                        &request_fingerprint,
                        requested_driver.as_deref(),
                        requested_model.as_deref(),
                        entry,
                    )
                    .await;
                }
                DispatchClaimDecision::Replay { entry } => {
                    drop(lease);
                    return replay_tool_result(&entry, &request_fingerprint);
                }
                DispatchClaimDecision::InProgress {
                    job_id: active_id, ..
                } => {
                    drop(lease);
                    return Err(StudioError::Message(format!(
                        "media job already submitting (job_id={active_id})"
                    )));
                }
                DispatchClaimDecision::FrozenAmbiguous {
                    job_id: frozen_id,
                    reason,
                } => {
                    drop(lease);
                    return Err(StudioError::Message(format!(
                        "media generation frozen fail-closed (job_id={frozen_id}): {reason}"
                    )));
                }
                DispatchClaimDecision::ConcurrentTakeover { job_id: winner_id } => {
                    drop(lease);
                    return Err(StudioError::Message(format!(
                        "media job already handled concurrently (job_id={winner_id})"
                    )));
                }
            };

            telemetry
                .record_media_job(job_record.clone())
                .await
                .map_err(|err| StudioError::Message(err.to_string()))?;

            let lease_token = ledger_entry
                .owner_lease_id()
                .map(str::to_owned)
                .unwrap_or(owner_lease_id);

            let call_started = Instant::now();
            let submit_heartbeat = LeaseHeartbeatGuard::spawn(
                Arc::clone(pool_router),
                job_id.clone(),
                dispatch_epoch,
                lease_token.clone(),
                submit_lease_ttl_ms,
            );
            let submit_outcome = transport.driver.submit(&transport.http, &request).await;
            drop(submit_heartbeat);

            let mut accepted_remote_job = false;
            let outcome = match submit_outcome {
                Ok(submitted) => {
                    if let Some(remote_job) = submitted.remote_job(operation) {
                        let token = encode_remote_job_token(&remote_job);
                        if let Err(err) = pool_router.record_dispatch_accepted_with_poll_lease(
                            &job_id,
                            dispatch_epoch,
                            Some(lease_token.as_str()),
                            &token,
                            Some(poll_lease_ttl_ms),
                        ) {
                            let _ = pool_router.preserve_late_dispatch_confirmation(
                                &job_id,
                                dispatch_epoch,
                                &token,
                            );
                            let latency_ms = u64::try_from(call_started.elapsed().as_millis())
                                .unwrap_or(u64::MAX);
                            drop(lease);
                            return Err(fail_closed_ambiguous(
                                pool_router,
                                telemetry,
                                job_record,
                                &job_id,
                                dispatch_epoch,
                                Some(lease_token.as_str()),
                                latency_ms,
                                format!("failed to persist accepted remote job handle (remote_job_id={token}): {err}"),
                            )
                            .await);
                        }
                        accepted_remote_job = true;
                        if submitted.state.terminal() {
                            Ok(submitted)
                        } else {
                            let poll_heartbeat = LeaseHeartbeatGuard::spawn(
                                Arc::clone(pool_router),
                                job_id.clone(),
                                dispatch_epoch,
                                lease_token.clone(),
                                poll_lease_ttl_ms,
                            );
                            let waited = transport.driver.wait(&transport.http, &remote_job).await;
                            drop(poll_heartbeat);
                            match waited {
                                Ok(mut waited) => {
                                    waited.warnings.splice(0..0, submitted.warnings);
                                    Ok(waited)
                                }
                                Err(err) => Err(err),
                            }
                        }
                    } else if submitted.state.terminal() {
                        Ok(submitted)
                    } else {
                        Err(DriverError::Ambiguous {
                            message: "accepted job lacks a polling handle".into(),
                            remote_job_id: submitted.remote_job_id.clone(),
                            after_write: false,
                        })
                    }
                }
                Err(err) => Err(err),
            };
            let latency_ms = u64::try_from(call_started.elapsed().as_millis()).unwrap_or(u64::MAX);
            drop(lease);

            match outcome {
                Ok(result) => {
                    return commit_media_result(
                        ctx,
                        media_ctx,
                        pool_router,
                        telemetry,
                        operation,
                        &targets,
                        transport,
                        job_id,
                        dispatch_epoch,
                        Some(lease_token),
                        job_record,
                        latency_ms,
                        result,
                    )
                    .await;
                }
                Err(DriverError::Retryable { message }) if !accepted_remote_job => {
                    let _ = message;
                    pool_router
                        .try_record_outcome_for_dispatch_with_lease(
                            &job_id,
                            dispatch_epoch,
                            Some(lease_token.as_str()),
                            EndpointOutcome::ServerError { status: 503 },
                        )
                        .map_err(|err| StudioError::Message(err.to_string()))?;
                    record_failed_job(telemetry, job_record, latency_ms).await;
                    excluded_endpoints.insert(transport.endpoint_id);
                    min_retry_slot = Some(claimed_attempt_index + 1);
                    continue;
                }
                Err(DriverError::Retryable { message }) => {
                    return Err(fail_closed_ambiguous(
                        pool_router,
                        telemetry,
                        job_record,
                        &job_id,
                        dispatch_epoch,
                        Some(lease_token.as_str()),
                        latency_ms,
                        format!("polling failed after remote job acceptance: {message}"),
                    )
                    .await);
                }
                Err(DriverError::Ambiguous {
                    message,
                    remote_job_id,
                    ..
                }) => {
                    if !accepted_remote_job
                        && let Some(rid) = remote_job_id.as_deref().filter(|s| !s.trim().is_empty())
                        && let Err(err) = pool_router.record_dispatch_accepted_with_lease(
                            &job_id,
                            dispatch_epoch,
                            Some(lease_token.as_str()),
                            rid,
                        )
                    {
                        let _ = pool_router.preserve_late_dispatch_confirmation(
                            &job_id,
                            dispatch_epoch,
                            rid,
                        );
                        return Err(fail_closed_ambiguous(
                            pool_router,
                            telemetry,
                            job_record,
                            &job_id,
                            dispatch_epoch,
                            Some(lease_token.as_str()),
                            latency_ms,
                            format!("{message} (remote_job_id={rid}; failed to persist remote handle: {err})"),
                        )
                        .await);
                    }
                    let detail = match remote_job_id {
                        Some(ref rid) => format!("{message} (remote_job_id={rid})"),
                        None => message.clone(),
                    };
                    return Err(fail_closed_ambiguous(
                        pool_router,
                        telemetry,
                        job_record,
                        &job_id,
                        dispatch_epoch,
                        Some(lease_token.as_str()),
                        latency_ms,
                        detail,
                    )
                    .await);
                }
                Err(DriverError::Permanent { message }) if !accepted_remote_job => {
                    if message.contains("HTTP 401") || message.contains("HTTP 403") {
                        pool_router
                            .try_record_outcome_for_dispatch_with_lease(
                                &job_id,
                                dispatch_epoch,
                                Some(lease_token.as_str()),
                                EndpointOutcome::AuthInvalid {
                                    reason: message.clone(),
                                },
                            )
                            .map_err(|err| StudioError::Message(err.to_string()))?;
                    } else if message.contains("provider returned HTTP ") {
                        pool_router
                            .try_record_outcome_for_dispatch_with_lease(
                                &job_id,
                                dispatch_epoch,
                                Some(lease_token.as_str()),
                                EndpointOutcome::ServerError { status: 400 },
                            )
                            .map_err(|err| StudioError::Message(err.to_string()))?;
                    } else {
                        pool_router
                            .mark_dispatch_failed_if_submitting_with_lease(
                                &job_id,
                                dispatch_epoch,
                                Some(lease_token.as_str()),
                            )
                            .map_err(|err| StudioError::Message(err.to_string()))?;
                    }
                    record_failed_job(telemetry, job_record, latency_ms).await;
                    return Err(StudioError::Message(message));
                }
                Err(DriverError::Permanent { message }) => {
                    return Err(fail_closed_ambiguous(
                        pool_router,
                        telemetry,
                        job_record,
                        &job_id,
                        dispatch_epoch,
                        Some(lease_token.as_str()),
                        latency_ms,
                        message,
                    )
                    .await);
                }
            }
        }
    }

    Err(StudioError::Message(format!(
        "no healthy MediaDriver endpoint available in pools {:?}",
        candidate_pools
    )))
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper passing already-validated dispatch context"
)]
async fn resume_accepted_dispatch(
    ctx: &StudioSessionCtx,
    media_ctx: &MediaGenContext,
    pool_router: &Arc<ManagedPoolRouter>,
    telemetry: &Arc<dyn TelemetryStore>,
    operation: Operation,
    workspace_id: &str,
    studio_id: &str,
    thread_id: Option<String>,
    pack: &str,
    targets: &MediaTargets,
    request_fingerprint: &str,
    requested_driver: Option<&str>,
    requested_model: Option<&str>,
    entry: DispatchLedgerEntry,
) -> Result<ToolResult, StudioError> {
    if let Some(stored_fp) = entry.request_fingerprint()
        && stored_fp != request_fingerprint
    {
        return Err(StudioError::Validation(format!(
            "idempotency_key parameters do not match persisted job `{}`",
            entry.job_id
        )));
    }

    let persisted_targets = if let Some(persisted_out) = entry.output_rel_path.as_deref() {
        let resolved_persisted = resolve_safe_workspace_path(&ctx.root_path, persisted_out)
            .map_err(|err| StudioError::Validation(err.to_string()))?;
        if targets.explicit_output_rel && targets.target_rel != resolved_persisted.rel_path {
            return Err(StudioError::Validation(format!(
                "resume output_rel_path `{}` does not match persisted job target `{}`",
                targets.target_rel, resolved_persisted.rel_path
            )));
        }
        MediaTargets {
            prompt_or_text: targets.prompt_or_text.clone(),
            target_rel: resolved_persisted.rel_path,
            voice_path: targets.voice_path.clone(),
            sentence_id: targets.sentence_id.clone(),
            voice_snapshot: targets.voice_snapshot.clone(),
            timbre_id: targets.timbre_id.clone(),
            explicit_output_rel: true,
            other_sentence_audio_files: targets.other_sentence_audio_files.clone(),
        }
    } else {
        targets.clone()
    };

    if let Some(req_driver) = requested_driver
        && canonical_media_driver_id(req_driver) != canonical_media_driver_id(&entry.driver_id)
    {
        return Err(StudioError::Validation(format!(
            "requested driver `{req_driver}` does not match persisted dispatch driver `{}`",
            entry.driver_id
        )));
    }

    let remote_token = entry.remote_job_id.clone().ok_or_else(|| {
        StudioError::Message(format!(
            "persisted dispatch `{}` lacks remote_job_id",
            entry.job_id
        ))
    })?;
    let remote_job = decode_remote_job_token(&remote_token, operation);

    let lease = pool_router
        .acquire_preferred(
            PoolAcquireRequest {
                pool_id: entry.pool_id.clone(),
                required_kind: Some(EndpointKindFilter::MediaDriver),
                model: requested_model.map(str::to_string),
                thread_id: thread_id.clone(),
                require_vision: false,
                strategy: RoutingStrategy::StickyPriority,
                exclude_endpoint_ids: HashSet::new(),
            },
            Some(&entry.endpoint_id),
            CancellationToken::new(),
        )
        .await
        .map_err(|err| StudioError::Message(err.to_string()))?;

    if lease.endpoint_id() != entry.endpoint_id {
        drop(lease);
        return Err(StudioError::Message(format!(
            "cannot resume accepted dispatch `{}`: original endpoint `{}` is unavailable",
            entry.job_id, entry.endpoint_id
        )));
    }
    let current_generation = lease.generation();
    if current_generation != entry.endpoint_generation {
        drop(lease);
        let job_record = MediaJobTelemetry {
            job_id: entry.job_id.clone(),
            workspace_id: workspace_id.to_string(),
            studio_id: studio_id.to_string(),
            thread_id,
            deliverable_id: None,
            node_id: None,
            pack: pack.to_string(),
            operation: operation.tool().to_string(),
            pool_id: entry.pool_id.clone(),
            endpoint_id: entry.endpoint_id.clone(),
            driver_id: canonical_media_driver_id(&entry.driver_id).to_string(),
            model: requested_model.map(str::to_string),
            status: "running".to_string(),
            duration_ms: None,
            cost_usd: None,
            output_rel_path: Some(persisted_targets.target_rel.clone()),
            created_at_ms: entry.created_at_ms,
            finished_at_ms: None,
        };
        let owner_lease_id = entry.owner_lease_id().map(str::to_owned);
        return Err(fail_closed_ambiguous(
            pool_router,
            telemetry,
            job_record,
            &entry.job_id,
            entry.dispatch_epoch,
            owner_lease_id.as_deref(),
            0,
            format!(
                "cannot resume accepted dispatch `{}`: endpoint `{}` generation changed from {} to {}",
                entry.job_id, entry.endpoint_id, entry.endpoint_generation, current_generation
            ),
        )
        .await);
    }

    let transport = match resolve_lease_transport(
        &lease,
        requested_driver.or(Some(entry.driver_id.as_str())),
        requested_model,
        operation,
        media_ctx,
    ) {
        Ok(t) => t,
        Err(err) => {
            drop(lease);
            return Err(err);
        }
    };

    if let Some(persisted_ver) = entry.protocol_transform_version() {
        let current_ver = transport.driver.protocol_transform_version();
        if current_ver.as_deref() != Some(persisted_ver) {
            drop(lease);
            return Err(StudioError::Validation(format!(
                "cannot resume dispatch `{}`: driver transform version `{}` mismatches persisted `{persisted_ver}`",
                entry.job_id,
                current_ver.as_deref().unwrap_or("none")
            )));
        }
    }

    let poll_lease_ttl_ms = compute_poll_lease_ttl_ms(media_ctx);
    let claimed_entry = match pool_router
        .claim_resume_poll_lease(&entry.job_id, entry.dispatch_epoch, poll_lease_ttl_ms)
        .map_err(|err| StudioError::Message(err.to_string()))?
    {
        ResumePollLeaseDecision::Claimed { entry: claimed } => claimed,
        ResumePollLeaseDecision::InProgress { job_id, .. } => {
            drop(lease);
            return Err(StudioError::Message(format!(
                "media job resume already in progress (job_id={job_id})"
            )));
        }
        ResumePollLeaseDecision::NotResumable(reason) => {
            drop(lease);
            return Err(StudioError::Message(format!(
                "cannot resume dispatch `{}`: {reason}",
                entry.job_id
            )));
        }
    };
    let dispatch_epoch = claimed_entry.dispatch_epoch;
    let owner_lease_id = claimed_entry.owner_lease_id().map(str::to_owned);

    let job_record = MediaJobTelemetry {
        job_id: entry.job_id.clone(),
        workspace_id: workspace_id.to_string(),
        studio_id: studio_id.to_string(),
        thread_id,
        deliverable_id: None,
        node_id: None,
        pack: pack.to_string(),
        operation: operation.tool().to_string(),
        pool_id: transport.endpoint_pool_id.clone(),
        endpoint_id: transport.endpoint_id.clone(),
        driver_id: transport.canonical_driver_id.to_string(),
        model: (!transport.effective_model.is_empty()).then(|| transport.effective_model.clone()),
        status: "running".to_string(),
        duration_ms: None,
        cost_usd: None,
        output_rel_path: Some(persisted_targets.target_rel.clone()),
        created_at_ms: entry.created_at_ms,
        finished_at_ms: None,
    };

    let call_started = Instant::now();
    let heartbeat = owner_lease_id.clone().map(|lid| {
        LeaseHeartbeatGuard::spawn(
            Arc::clone(pool_router),
            entry.job_id.clone(),
            dispatch_epoch,
            lid,
            poll_lease_ttl_ms,
        )
    });
    let outcome = transport.driver.wait(&transport.http, &remote_job).await;
    drop(heartbeat);
    let latency_ms = u64::try_from(call_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    drop(lease);

    match outcome {
        Ok(result) => {
            commit_media_result(
                ctx,
                media_ctx,
                pool_router,
                telemetry,
                operation,
                &persisted_targets,
                transport,
                entry.job_id,
                dispatch_epoch,
                owner_lease_id,
                job_record,
                latency_ms,
                result,
            )
            .await
        }
        Err(DriverError::Ambiguous { message, .. })
        | Err(DriverError::Retryable { message })
        | Err(DriverError::Permanent { message }) => Err(fail_closed_ambiguous(
            pool_router,
            telemetry,
            job_record,
            &entry.job_id,
            dispatch_epoch,
            owner_lease_id.as_deref(),
            latency_ms,
            format!(
                "resume wait failed (remote_job_id={}): {message}",
                remote_job.id
            ),
        )
        .await),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper committing verified driver assets"
)]
async fn commit_media_result(
    ctx: &StudioSessionCtx,
    media_ctx: &MediaGenContext,
    pool_router: &Arc<ManagedPoolRouter>,
    telemetry: &Arc<dyn TelemetryStore>,
    operation: Operation,
    targets: &MediaTargets,
    transport: LeaseTransport,
    job_id: String,
    dispatch_epoch: i64,
    owner_lease_id: Option<String>,
    mut job_record: MediaJobTelemetry,
    latency_ms: u64,
    result: MediaDriverResult,
) -> Result<ToolResult, StudioError> {
    if matches!(result.state, JobState::Failed | JobState::Canceled) || result.assets.is_empty() {
        let detail = result.error.unwrap_or_else(|| {
            format!("media driver finished in {:?} without assets", result.state)
        });
        pool_router
            .try_record_outcome_for_dispatch_with_lease(
                &job_id,
                dispatch_epoch,
                owner_lease_id.as_deref(),
                EndpointOutcome::ServerError { status: 500 },
            )
            .map_err(|err| StudioError::Message(err.to_string()))?;
        record_failed_job(telemetry, job_record, latency_ms).await;
        return Err(StudioError::Message(detail));
    }

    let asset = &result.assets[0];
    let bytes = if let Some(inline) = asset.data.clone() {
        inline
    } else if let Some(url) = asset.url.as_deref() {
        match download_asset(media_ctx, url).await {
            Ok((_mime, bytes)) => bytes,
            Err(err) => {
                let detail = match result.remote_job_id.as_deref() {
                    Some(rid) => format!(
                        "asset download failed after remote generation succeeded (remote_job_id={rid}): {err}"
                    ),
                    None => {
                        format!("asset download failed after remote generation succeeded: {err}")
                    }
                };
                return Err(fail_closed_ambiguous(
                    pool_router,
                    telemetry,
                    job_record,
                    &job_id,
                    dispatch_epoch,
                    owner_lease_id.as_deref(),
                    latency_ms,
                    detail,
                )
                .await);
            }
        }
    } else {
        let detail = match result.remote_job_id.as_deref() {
            Some(rid) => format!(
                "generated asset contained neither inline data nor URL (remote_job_id={rid})"
            ),
            None => "generated asset contained neither inline data nor URL".to_string(),
        };
        return Err(fail_closed_ambiguous(
            pool_router,
            telemetry,
            job_record,
            &job_id,
            dispatch_epoch,
            owner_lease_id.as_deref(),
            latency_ms,
            detail,
        )
        .await);
    };

    let final_output_rel = if operation == Operation::Speech
        && !targets.explicit_output_rel
        && let Some(ext) = asset.ext.as_deref()
    {
        let candidate = replace_audio_extension(&targets.target_rel, ext);
        match resolve_safe_workspace_path(&ctx.root_path, &candidate) {
            Ok(resolved) => resolved.rel_path,
            Err(err) => {
                record_failed_job(telemetry, job_record, latency_ms).await;
                return Err(StudioError::Validation(err.to_string()));
            }
        }
    } else {
        targets.target_rel.clone()
    };

    if operation == Operation::Speech
        && targets
            .other_sentence_audio_files
            .contains(&final_output_rel)
    {
        record_failed_job(telemetry, job_record, latency_ms).await;
        return Err(StudioError::Validation(format!(
            "audio output `{final_output_rel}` is already bound to another sentence"
        )));
    }

    let owns_lease = pool_router
        .verify_dispatch_lease_owner(&job_id, dispatch_epoch, owner_lease_id.as_deref())
        .map_err(|err| StudioError::Message(err.to_string()))?;
    if !owns_lease {
        if let Some(rid) = result.remote_job_id.as_deref() {
            let _ = pool_router.preserve_late_dispatch_confirmation(&job_id, dispatch_epoch, rid);
        }
        return Err(StudioError::Message(format!(
            "dispatch `{job_id}` lost poll/publish ownership before workspace write"
        )));
    }

    let (saved_rel, sha256, wrote_targets, speech_meta) = if operation == Operation::Speech {
        let voice_rel = targets
            .voice_path
            .as_deref()
            .ok_or_else(|| StudioError::Validation("missing voice file path".into()))?;
        let sid = targets
            .sentence_id
            .as_deref()
            .ok_or_else(|| StudioError::Validation("missing sentence_id".into()))?;
        let snapshot = targets
            .voice_snapshot
            .as_ref()
            .ok_or_else(|| StudioError::Validation("missing voice sentence snapshot".into()))?;

        if let Err(err) =
            ensure_distinct_voice_audio_paths(&ctx.root_path, voice_rel, &final_output_rel)
        {
            record_failed_job(telemetry, job_record, latency_ms).await;
            return Err(StudioError::Validation(err.to_string()));
        }

        let commit = match commit_voice_synthesis_with_guard(
            &ctx.root_path,
            voice_rel,
            sid,
            &final_output_rel,
            &bytes,
            snapshot,
        ) {
            Ok(c) => c,
            Err(err) => {
                record_failed_job(telemetry, job_record, latency_ms).await;
                return Err(err);
            }
        };
        let wrote = vec![commit.audio_rel_path.clone(), voice_rel.to_string()];
        (
            commit.audio_rel_path,
            commit.sha256,
            wrote,
            Some((
                voice_rel.to_string(),
                sid.to_string(),
                commit.duration_sec,
                commit.document,
                commit.doc_rev,
            )),
        )
    } else {
        let (saved_rel, sha256) =
            match atomic_write_workspace_bytes(&ctx.root_path, &final_output_rel, &bytes) {
                Ok(saved) => saved,
                Err(err) => {
                    record_failed_job(telemetry, job_record, latency_ms).await;
                    return Err(StudioError::Message(err.to_string()));
                }
            };
        let wrote = vec![saved_rel.clone()];
        (saved_rel, sha256, wrote, None)
    };

    let mut payload = json!({
        "job_id": job_id,
        "status": "completed",
        "driver_id": transport.canonical_driver_id,
        "pool_id": transport.endpoint_pool_id,
        "endpoint_id": transport.endpoint_id,
        "model": transport.effective_model,
        "output_rel_path": saved_rel,
        "bytes": bytes.len(),
        "sha256": sha256,
        "remote_job_id": result.remote_job_id,
    });

    if let Some((voice_rel, sid, duration_sec, voice_doc, doc_rev)) = speech_meta {
        payload["voice_path"] = json!(voice_rel);
        payload["sentence_id"] = json!(sid);
        payload["duration_sec"] = json!(duration_sec);
        payload["voice_document"] = voice_doc;
        payload["doc_rev"] = json!(doc_rev);
    }

    pool_router
        .record_dispatch_completed_with_lease(
            &job_id,
            dispatch_epoch,
            owner_lease_id.as_deref(),
            Some(&saved_rel),
        )
        .map_err(|err| StudioError::Message(err.to_string()))?;
    pool_router
        .try_record_outcome_for_dispatch_with_lease(
            &job_id,
            dispatch_epoch,
            owner_lease_id.as_deref(),
            EndpointOutcome::Ok { latency_ms },
        )
        .map_err(|err| StudioError::Message(err.to_string()))?;

    job_record.status = "completed".to_string();
    job_record.output_rel_path = Some(saved_rel);
    job_record.duration_ms = Some(latency_ms);
    job_record.finished_at_ms = Some(now_ms());
    telemetry
        .record_media_job(job_record)
        .await
        .map_err(|err| StudioError::Message(err.to_string()))?;

    Ok(ToolResult {
        ok: true,
        content: vec![payload],
        wrote_targets,
        workspace_released: false,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper recording fail-closed ambiguous outcome"
)]
async fn fail_closed_ambiguous(
    pool_router: &Arc<ManagedPoolRouter>,
    telemetry: &Arc<dyn TelemetryStore>,
    mut job_record: MediaJobTelemetry,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    latency_ms: u64,
    detail: String,
) -> StudioError {
    if let Err(err) = pool_router.try_record_outcome_for_dispatch_with_lease(
        job_id,
        dispatch_epoch,
        owner_lease_id,
        EndpointOutcome::Ambiguous {
            job_id: job_id.to_string(),
            detail: detail.clone(),
        },
    ) {
        return StudioError::Message(format!(
            "media generation entered ambiguous fail-closed state (job_id={job_id}) and failed to persist ambiguity: {err} ({detail})"
        ));
    }
    job_record.status = "ambiguous".to_string();
    job_record.duration_ms = Some(latency_ms);
    job_record.finished_at_ms = Some(now_ms());
    let _ = telemetry.record_media_job(job_record).await;
    StudioError::Message(format!(
        "media generation entered ambiguous fail-closed state (job_id={job_id}): {detail}"
    ))
}

async fn record_failed_job(
    telemetry: &Arc<dyn TelemetryStore>,
    mut job_record: MediaJobTelemetry,
    latency_ms: u64,
) {
    job_record.status = "failed".to_string();
    job_record.duration_ms = Some(latency_ms);
    job_record.finished_at_ms = Some(now_ms());
    let _ = telemetry.record_media_job(job_record).await;
}

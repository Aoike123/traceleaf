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

mod identity;
mod lease;
mod publish;
mod resume;
use identity::*;
use lease::*;
use publish::*;
use resume::resume_accepted_dispatch;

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

    let mut targets = validate_and_extract_targets(ctx, operation, args)?;

    let explicit_pool = arg_str_opt(args, "pool_id");
    let requested_driver = arg_str_opt(args, "driver_id");
    let requested_model = arg_str_opt(args, "model");
    let pool_strategy = RoutingStrategy::StickyPriority;

    let identity = |targets: &MediaTargets| {
        compute_base_request_key_and_fingerprint(
            thread_id.as_deref(),
            workspace_id,
            studio_id,
            operation,
            requested_driver.as_deref(),
            explicit_pool.as_deref(),
            pool_strategy,
            targets,
            requested_model.as_deref(),
            args,
        )
    };
    let PreparedDispatch {
        base_request_key,
        explicit_idempotency,
        request_fingerprint,
        decision,
    } = prepare_dispatch(ctx, args, pool_router, &mut targets, identity)?;
    match decision {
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
                args.get("provider_options"),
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
    let mut last_rejection = None;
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

            let binding = transport
                .driver
                .poll_binding(&transport.http, args.get("provider_options"))
                .map_err(|e| StudioError::Validation(e.to_string()))?;
            let protocol_transform_version = binding
                .as_ref()
                .map(|b| b.version.clone())
                .or_else(|| transport.driver.protocol_transform_version());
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
                        args.get("provider_options"),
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
            let heartbeat = LeaseHeartbeatGuard::spawn(
                Arc::clone(pool_router),
                job_id.clone(),
                dispatch_epoch,
                lease_token.clone(),
                submit_lease_ttl_ms.min(poll_lease_ttl_ms),
            );
            let submit_outcome = transport.driver.submit(&transport.http, &request).await;
            let mut accepted_remote_job = false;
            let outcome = match submit_outcome {
                Ok(submitted) => {
                    if let Some(remote_job) = submitted.remote_job(operation) {
                        let token = if binding.is_some() {
                            remote_job.id.clone()
                        } else {
                            encode_remote_job_token(&remote_job)
                        };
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
                            let waited = transport.driver.wait(&transport.http, &remote_job).await;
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
                        lease_token,
                        heartbeat,
                        job_record,
                        latency_ms,
                        result,
                    )
                    .await;
                }
                Err(DriverError::ConfirmedRejected { message }) if !accepted_remote_job => {
                    let released = pool_router
                        .mark_dispatch_confirmed_rejected_with_lease(
                            &job_id,
                            dispatch_epoch,
                            &lease_token,
                        )
                        .map_err(|e| StudioError::Message(e.to_string()))?;
                    if !released {
                        return Err(fail_closed_ambiguous(
                            pool_router,
                            telemetry,
                            job_record,
                            &job_id,
                            dispatch_epoch,
                            Some(&lease_token),
                            latency_ms,
                            message,
                        )
                        .await);
                    }
                    record_failed_job(telemetry, job_record, latency_ms).await;
                    excluded_endpoints.insert(transport.endpoint_id);
                    min_retry_slot = Some(claimed_attempt_index + 1);
                    last_rejection = Some(message);
                    continue;
                }
                Err(DriverError::Ambiguous {
                    message,
                    remote_job_id,
                    ..
                }) => {
                    if !accepted_remote_job
                        && let Some(rid) = remote_job_id.as_deref().filter(|s| !s.trim().is_empty())
                        && let Err(err) = pool_router.record_dispatch_accepted_with_poll_lease(
                            &job_id,
                            dispatch_epoch,
                            Some(lease_token.as_str()),
                            rid,
                            Some(poll_lease_ttl_ms),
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
                Err(
                    DriverError::Permanent { message }
                    | DriverError::Retryable { message }
                    | DriverError::ConfirmedRejected { message },
                ) => {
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

    Err(StudioError::Message(last_rejection.unwrap_or_else(|| {
        format!(
            "no healthy MediaDriver endpoint available in pools {:?}",
            candidate_pools
        )
    })))
}

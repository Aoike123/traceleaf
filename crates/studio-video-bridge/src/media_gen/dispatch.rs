use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use os_core::id::next_id;
use os_core::time::now_ms;
use os_pool::{
    EndpointKind, EndpointKindFilter, EndpointOutcome, PoolAcquireRequest, RoutingStrategy,
};
use os_studio_sdk::{StudioError, StudioSessionCtx, ToolCall, ToolResult};
use os_telemetry::{MediaJobTelemetry, TelemetryStore};
use serde_json::json;
use studio_video::tools::{atomic_write_workspace_bytes, resolve_safe_workspace_path};
use studio_video_drivers::{
    Credentials, DriverError, HttpClient, JobState, Operation, driver_by_id,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::tools::arg_str_opt;

use super::driver::{MediaGenContext, canonical_media_driver_id, resolve_candidate_pools};
use super::request::{
    DriverRequestBuild, MediaTargets, build_driver_request, validate_and_extract_targets,
};
use super::voice::{finalize_voice_update, replace_audio_extension};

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

    let MediaTargets {
        prompt_or_text,
        target_rel,
        voice_path,
        sentence_id,
        timbre_id,
        explicit_output_rel,
        other_sentence_audio_files,
    } = validate_and_extract_targets(ctx, operation, args)?;

    let explicit_pool = arg_str_opt(args, "pool_id");
    let requested_driver = arg_str_opt(args, "driver_id");
    let requested_model = arg_str_opt(args, "model");
    let candidate_pools = resolve_candidate_pools(
        pool_router,
        explicit_pool.as_deref(),
        requested_driver.as_deref(),
        requested_model.as_deref(),
    )?;

    let mut excluded_endpoints = HashSet::new();

    'pool_loop: for pool_id in &candidate_pools {
        loop {
            let job_id = next_id("mjob");
            let created_at_ms = now_ms();
            let acquire_req = PoolAcquireRequest {
                pool_id: pool_id.clone(),
                required_kind: Some(EndpointKindFilter::MediaDriver),
                model: requested_model.clone(),
                thread_id: thread_id.clone(),
                require_vision: false,
                strategy: RoutingStrategy::StickyPriority,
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

            let endpoint_id = lease.endpoint.id.clone();
            let endpoint_pool_id = lease.endpoint.pool_id.clone();
            let (ep_driver_id, ep_base_url) = match &lease.endpoint.endpoint_kind {
                EndpointKind::MediaDriver {
                    driver_id,
                    base_url,
                } => (driver_id.clone(), base_url.clone()),
                _ => {
                    drop(lease);
                    return Err(StudioError::Message(format!(
                        "endpoint `{endpoint_id}` is not a MediaDriver"
                    )));
                }
            };

            let raw_driver_id = requested_driver.as_deref().unwrap_or(ep_driver_id.as_str());
            let canonical_driver_id = canonical_media_driver_id(raw_driver_id);
            let Some(driver) = driver_by_id(canonical_driver_id) else {
                drop(lease);
                return Err(StudioError::Validation(format!(
                    "unknown media driver `{raw_driver_id}`"
                )));
            };

            let effective_model = requested_model
                .clone()
                .or_else(|| lease.endpoint.models.first().cloned())
                .or_else(|| {
                    driver
                        .descriptor()
                        .default_models
                        .get(operation.category())
                        .and_then(|models| models.first().cloned())
                })
                .unwrap_or_default();

            let mut job_record = MediaJobTelemetry {
                job_id: job_id.clone(),
                workspace_id: workspace_id.to_string(),
                studio_id: studio_id.to_string(),
                thread_id: thread_id.clone(),
                deliverable_id: None,
                node_id: None,
                pack: pack.to_string(),
                operation: operation.tool().to_string(),
                pool_id: endpoint_pool_id.clone(),
                endpoint_id: endpoint_id.clone(),
                driver_id: canonical_driver_id.to_string(),
                model: (!effective_model.is_empty()).then(|| effective_model.clone()),
                status: "running".to_string(),
                duration_ms: None,
                cost_usd: None,
                output_rel_path: Some(target_rel.clone()),
                created_at_ms,
                finished_at_ms: None,
            };
            telemetry
                .record_media_job(job_record.clone())
                .await
                .map_err(|err| StudioError::Message(err.to_string()))?;

            let request = match build_driver_request(DriverRequestBuild {
                ctx,
                operation,
                canonical_driver_id,
                model: (!effective_model.is_empty()).then_some(effective_model.as_str()),
                args,
                timbre_id: timbre_id.as_deref(),
                prompt_or_text: &prompt_or_text,
                voice_resolver: media_ctx.voice_resolver.as_ref(),
            })
            .await
            {
                Ok(req) => req,
                Err(err) => {
                    job_record.status = "failed".to_string();
                    job_record.finished_at_ms = Some(now_ms());
                    let _ = telemetry.record_media_job(job_record).await;
                    drop(lease);
                    return Err(err);
                }
            };

            let base_url = ep_base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| driver.default_base_url(operation));
            let secret = lease
                .secret
                .as_ref()
                .map(|s| s.as_str().to_string())
                .unwrap_or_default();
            let http = match HttpClient::new(
                base_url,
                Credentials::bearer(Zeroizing::new(secret)),
                media_ctx.http_config.clone(),
            ) {
                Ok(client) => client,
                Err(err) => {
                    job_record.status = "failed".to_string();
                    job_record.finished_at_ms = Some(now_ms());
                    let _ = telemetry.record_media_job(job_record).await;
                    drop(lease);
                    return Err(StudioError::Message(err.to_string()));
                }
            };

            let call_started = Instant::now();
            let outcome = driver.execute(&http, &request).await;
            let latency_ms = u64::try_from(call_started.elapsed().as_millis()).unwrap_or(u64::MAX);
            drop(lease);

            match outcome {
                Ok(result) => {
                    if matches!(result.state, JobState::Failed | JobState::Canceled)
                        || result.assets.is_empty()
                    {
                        let detail = result.error.unwrap_or_else(|| {
                            format!("media driver finished in {:?} without assets", result.state)
                        });
                        job_record.status = "failed".to_string();
                        job_record.duration_ms = Some(latency_ms);
                        job_record.finished_at_ms = Some(now_ms());
                        let _ = telemetry.record_media_job(job_record).await;
                        return Err(StudioError::Message(detail));
                    }

                    let asset = &result.assets[0];
                    let bytes = if let Some(inline) = asset.data.clone() {
                        inline
                    } else if let Some(url) = asset.url.as_deref() {
                        match HttpClient::download_asset_url(url, &media_ctx.http_config).await {
                            Ok((_mime, bytes)) => bytes,
                            Err(err) => {
                                let detail = match result.remote_job_id.as_deref() {
                                    Some(rid) => format!(
                                        "asset download failed after remote generation succeeded (remote_job_id={rid}): {err}"
                                    ),
                                    None => format!(
                                        "asset download failed after remote generation succeeded: {err}"
                                    ),
                                };
                                pool_router.report(
                                    &endpoint_id,
                                    EndpointOutcome::Ambiguous {
                                        job_id: job_id.clone(),
                                        detail: detail.clone(),
                                    },
                                );
                                job_record.status = "ambiguous".to_string();
                                job_record.duration_ms = Some(latency_ms);
                                job_record.finished_at_ms = Some(now_ms());
                                let _ = telemetry.record_media_job(job_record).await;
                                return Err(StudioError::Message(detail));
                            }
                        }
                    } else {
                        let detail = match result.remote_job_id.as_deref() {
                            Some(rid) => format!(
                                "generated asset contained neither inline data nor URL (remote_job_id={rid})"
                            ),
                            None => {
                                "generated asset contained neither inline data nor URL".to_string()
                            }
                        };
                        pool_router.report(
                            &endpoint_id,
                            EndpointOutcome::Ambiguous {
                                job_id: job_id.clone(),
                                detail: detail.clone(),
                            },
                        );
                        job_record.status = "ambiguous".to_string();
                        job_record.duration_ms = Some(latency_ms);
                        job_record.finished_at_ms = Some(now_ms());
                        let _ = telemetry.record_media_job(job_record).await;
                        return Err(StudioError::Message(detail));
                    };

                    let final_output_rel = if operation == Operation::Speech
                        && !explicit_output_rel
                        && let Some(ext) = asset.ext.as_deref()
                    {
                        let candidate = replace_audio_extension(&target_rel, ext);
                        match resolve_safe_workspace_path(&ctx.root_path, &candidate) {
                            Ok(resolved) => resolved.rel_path,
                            Err(err) => {
                                record_failed_job(telemetry, job_record, latency_ms).await;
                                return Err(StudioError::Validation(err.to_string()));
                            }
                        }
                    } else {
                        target_rel.clone()
                    };

                    if operation == Operation::Speech
                        && other_sentence_audio_files.contains(&final_output_rel)
                    {
                        record_failed_job(telemetry, job_record, latency_ms).await;
                        return Err(StudioError::Validation(format!(
                            "audio output `{final_output_rel}` is already bound to another sentence"
                        )));
                    }

                    let (saved_rel, sha256) = match atomic_write_workspace_bytes(
                        &ctx.root_path,
                        &final_output_rel,
                        &bytes,
                    ) {
                        Ok(saved) => saved,
                        Err(err) => {
                            record_failed_job(telemetry, job_record, latency_ms).await;
                            return Err(StudioError::Message(err.to_string()));
                        }
                    };

                    let mut wrote_targets = vec![saved_rel.clone()];
                    let mut payload = json!({
                        "job_id": job_id,
                        "status": "completed",
                        "driver_id": canonical_driver_id,
                        "pool_id": endpoint_pool_id,
                        "endpoint_id": endpoint_id,
                        "model": effective_model,
                        "output_rel_path": saved_rel,
                        "bytes": bytes.len(),
                        "sha256": sha256,
                        "remote_job_id": result.remote_job_id,
                    });

                    if operation == Operation::Speech {
                        let voice_rel = voice_path.as_deref().ok_or_else(|| {
                            StudioError::Validation("missing voice file path".into())
                        })?;
                        let sid = sentence_id
                            .as_deref()
                            .ok_or_else(|| StudioError::Validation("missing sentence_id".into()))?;
                        let (duration_sec, voice_doc) = match finalize_voice_update(
                            &ctx.root_path,
                            voice_rel,
                            sid,
                            &saved_rel,
                            &sha256,
                            &bytes,
                        ) {
                            Ok(res) => res,
                            Err(err) => {
                                record_failed_job(telemetry, job_record, latency_ms).await;
                                return Err(err);
                            }
                        };
                        wrote_targets.push(voice_rel.to_string());
                        payload["voice_path"] = json!(voice_rel);
                        payload["sentence_id"] = json!(sid);
                        payload["duration_sec"] = json!(duration_sec);
                        payload["voice_document"] = voice_doc;
                    }

                    pool_router.report(&endpoint_id, EndpointOutcome::Ok { latency_ms });
                    job_record.status = "completed".to_string();
                    job_record.output_rel_path = Some(saved_rel);
                    job_record.duration_ms = Some(latency_ms);
                    job_record.finished_at_ms = Some(now_ms());
                    telemetry
                        .record_media_job(job_record)
                        .await
                        .map_err(|err| StudioError::Message(err.to_string()))?;

                    return Ok(ToolResult {
                        ok: true,
                        content: vec![payload],
                        wrote_targets,
                        workspace_released: false,
                    });
                }
                Err(DriverError::Retryable { .. }) => {
                    pool_router.report(&endpoint_id, EndpointOutcome::ServerError { status: 503 });
                    job_record.status = "failed".to_string();
                    job_record.duration_ms = Some(latency_ms);
                    job_record.finished_at_ms = Some(now_ms());
                    let _ = telemetry.record_media_job(job_record).await;
                    excluded_endpoints.insert(endpoint_id);
                    continue;
                }
                Err(DriverError::Ambiguous {
                    message,
                    remote_job_id,
                    ..
                }) => {
                    let detail = match remote_job_id {
                        Some(ref rid) => format!("{message} (remote_job_id={rid})"),
                        None => message.clone(),
                    };
                    pool_router.report(
                        &endpoint_id,
                        EndpointOutcome::Ambiguous {
                            job_id: job_id.clone(),
                            detail: detail.clone(),
                        },
                    );
                    job_record.status = "ambiguous".to_string();
                    job_record.duration_ms = Some(latency_ms);
                    job_record.finished_at_ms = Some(now_ms());
                    let _ = telemetry.record_media_job(job_record).await;
                    return Err(StudioError::Message(format!(
                        "media generation entered ambiguous fail-closed state (job_id={job_id}): {detail}"
                    )));
                }
                Err(DriverError::Permanent { message }) => {
                    job_record.status = "failed".to_string();
                    job_record.duration_ms = Some(latency_ms);
                    job_record.finished_at_ms = Some(now_ms());
                    let _ = telemetry.record_media_job(job_record).await;
                    return Err(StudioError::Message(message));
                }
            }
        }
    }

    Err(StudioError::Message(format!(
        "no healthy MediaDriver endpoint available in pools {:?}",
        candidate_pools
    )))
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

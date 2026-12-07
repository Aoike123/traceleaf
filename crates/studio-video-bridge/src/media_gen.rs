// Rust guideline compliant 2026-10-09

//! Native media generation tool execution (`vw_generate_image`, `vw_generate_video`, `vw_synthesize_voice`)
//! backed by `os-pool` leases, `studio-video-drivers` HTTP execution, and `os-telemetry` persistence.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use os_core::id::next_id;
use os_core::time::now_ms;
use os_pool::{
    EndpointKind, EndpointKindFilter, EndpointOutcome, ManagedPoolRouter, PoolAcquireRequest,
    RoutingStrategy,
};
use os_studio_sdk::{StudioError, StudioSessionCtx, ToolCall, ToolResult};
use os_telemetry::{MediaJobTelemetry, TelemetryStore};
use serde_json::{Map, Value, json};
use studio_video::tools::{
    atomic_write_workspace_bytes, hash::sha256_hex, inspect_audio_duration,
    inspect_audio_sample_rate, resolve_safe_workspace_path, validate_voice,
    write_voice_synthesis_update,
};
use studio_video_drivers::{
    Credentials, DriverError, HttpClient, HttpConfig, JobState, MediaDriverRequest, Operation,
    base64_util, driver_by_id,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::tools::{arg_str, arg_str_opt};

/// Resolved voice timbre audio sample supplied by the host vault/asset store.
#[derive(Clone, Debug)]
pub struct VoiceAssetSample {
    pub mime: String,
    pub data: Vec<u8>,
    pub transcript: Option<String>,
    pub preset_id: Option<String>,
}

/// Host resolver translating abstract `VoiceTimbreId` tokens (`m_...`) into managed audio samples.
#[async_trait]
pub trait VoiceAssetResolver: Send + Sync {
    async fn resolve_voice_timbre(
        &self,
        voice_timbre_id: &str,
    ) -> Result<VoiceAssetSample, StudioError>;
}

/// Host runtime collaborators for `ToolKind::MediaGen`.
#[derive(Clone, Default)]
pub(crate) struct MediaGenContext {
    pub pool_router: Option<Arc<ManagedPoolRouter>>,
    pub telemetry: Option<Arc<dyn TelemetryStore>>,
    pub voice_resolver: Option<Arc<dyn VoiceAssetResolver>>,
    pub http_config: HttpConfig,
}

/// Canonicalizes legacy or UI driver identifiers to `studio-video-drivers` IDs.
pub(crate) fn canonical_media_driver_id(raw: &str) -> &str {
    match raw.trim() {
        "image_api" | "video_gen_api" | "voice_tts_api" | "openai" => "openai-compatible",
        other => other,
    }
}

pub(crate) async fn probe_media_endpoint(
    driver_id: &str,
    base_url: Option<&str>,
    secret: Option<&str>,
    http_config: &HttpConfig,
) -> Result<(u16, String), StudioError> {
    let canonical = canonical_media_driver_id(driver_id);
    let driver = driver_by_id(canonical)
        .ok_or_else(|| StudioError::Validation(format!("unknown media driver: {driver_id}")))?;
    let resolved_url = base_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| driver.default_base_url(Operation::Image));
    let credentials = Credentials::bearer(Zeroizing::new(secret.unwrap_or_default().to_string()));
    HttpClient::probe_endpoint(resolved_url, credentials, http_config.clone())
        .await
        .map_err(|err| StudioError::Message(err.to_string()))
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
                        let Some(duration_sec) = inspect_audio_duration(&bytes) else {
                            record_failed_job(telemetry, job_record, latency_ms).await;
                            return Err(StudioError::Message(
                                "synthesized audio is not a recognized WAV or MP3 stream; cannot compute real duration"
                                    .to_string(),
                            ));
                        };
                        let sample_rate = inspect_audio_sample_rate(&bytes);
                        let voice_rel = voice_path.as_deref().ok_or_else(|| {
                            StudioError::Validation("missing voice file path".into())
                        })?;
                        let sid = sentence_id
                            .as_deref()
                            .ok_or_else(|| StudioError::Validation("missing sentence_id".into()))?;
                        let voice_doc = match write_voice_synthesis_update(
                            &ctx.root_path,
                            voice_rel,
                            sid,
                            &saved_rel,
                            duration_sec,
                            &sha256,
                            sample_rate,
                        ) {
                            Ok(doc) => doc,
                            Err(err) => {
                                record_failed_job(telemetry, job_record, latency_ms).await;
                                return Err(StudioError::Validation(err.to_string()));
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

struct MediaTargets {
    prompt_or_text: String,
    target_rel: String,
    voice_path: Option<String>,
    sentence_id: Option<String>,
    timbre_id: Option<String>,
    explicit_output_rel: bool,
    other_sentence_audio_files: HashSet<String>,
}

fn validate_and_extract_targets(
    ctx: &StudioSessionCtx,
    operation: Operation,
    args: &Value,
) -> Result<MediaTargets, StudioError> {
    if operation != Operation::Speech {
        let prompt = arg_str(args, "prompt").map_err(StudioError::Validation)?;
        let out_rel = arg_str(args, "output_rel_path").map_err(StudioError::Validation)?;
        let resolved = resolve_safe_workspace_path(&ctx.root_path, &out_rel)
            .map_err(|err| StudioError::Validation(err.to_string()))?;
        return Ok(MediaTargets {
            prompt_or_text: prompt,
            target_rel: resolved.rel_path,
            voice_path: None,
            sentence_id: None,
            timbre_id: None,
            explicit_output_rel: true,
            other_sentence_audio_files: HashSet::new(),
        });
    }

    let path = arg_str(args, "path").map_err(StudioError::Validation)?;
    let voice_target = resolve_safe_workspace_path(&ctx.root_path, &path)
        .map_err(|err| StudioError::Validation(err.to_string()))?;
    if !voice_target.rel_path.ends_with(".voice.json") {
        return Err(StudioError::Validation(
            "vw_synthesize_voice `path` must end with `.voice.json`".into(),
        ));
    }
    if !voice_target.abs_path.is_file() {
        return Err(StudioError::Validation(format!(
            "voice script `{}` does not exist",
            voice_target.rel_path
        )));
    }
    let sentence_id = arg_str(args, "sentence_id").map_err(StudioError::Validation)?;
    let text = arg_str(args, "text").map_err(StudioError::Validation)?;

    let explicit_out = arg_str_opt(args, "output_rel_path");
    let explicit_output_rel = explicit_out.is_some();
    let out_rel = match explicit_out {
        Some(rel) => rel,
        None => default_voice_audio_rel_path(&voice_target.rel_path, &sentence_id, args),
    };
    let out_target = resolve_safe_workspace_path(&ctx.root_path, &out_rel)
        .map_err(|err| StudioError::Validation(err.to_string()))?;

    let raw = std::fs::read_to_string(&voice_target.abs_path).map_err(|err| {
        StudioError::Validation(format!("read {}: {err}", voice_target.abs_path.display()))
    })?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    let parsed: Value = serde_json::from_str(trimmed).map_err(|err| {
        StudioError::Validation(format!("parse {}: {err}", voice_target.abs_path.display()))
    })?;
    validate_voice(&parsed).map_err(|err| StudioError::Validation(err.to_string()))?;

    let sentences = parsed["sentences"]
        .as_array()
        .ok_or_else(|| StudioError::Validation("expected voice sentences array".into()))?;
    let target_sentence = sentences
        .iter()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(sentence_id.as_str()))
        .ok_or_else(|| {
            StudioError::Validation(format!(
                "sentence `{sentence_id}` not found in {}",
                voice_target.rel_path
            ))
        })?;

    let mut timbre_id = arg_str_opt(args, "voice_timbre_id");
    if timbre_id.is_none() {
        timbre_id = target_sentence
            .get("voice")
            .and_then(Value::as_str)
            .or_else(|| parsed.get("voice").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }

    let mut other_sentence_audio_files = HashSet::new();
    for entry in sentences {
        let sid = entry.get("id").and_then(Value::as_str).unwrap_or_default();
        let existing_file = entry
            .pointer("/audio/file")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !existing_file.is_empty() && sid != sentence_id {
            if existing_file == out_target.rel_path {
                return Err(StudioError::Validation(format!(
                    "audio output `{}` is already bound to sentence `{sid}`",
                    out_target.rel_path
                )));
            }
            other_sentence_audio_files.insert(existing_file.to_string());
        }
    }

    Ok(MediaTargets {
        prompt_or_text: text,
        target_rel: out_target.rel_path,
        voice_path: Some(voice_target.rel_path),
        sentence_id: Some(sentence_id),
        timbre_id,
        explicit_output_rel,
        other_sentence_audio_files,
    })
}

fn default_voice_audio_rel_path(voice_rel: &str, sentence_id: &str, args: &Value) -> String {
    let ext = args
        .get("format")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| matches!(*s, "wav" | "mp3" | "ogg" | "flac" | "opus" | "aac"))
        .unwrap_or("wav");
    let safe_sid: String = sentence_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let path = Path::new(voice_rel);
    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .filter(|s| !s.is_empty() && s != ".");
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("voice.voice.json");
    let stem = file_name.strip_suffix(".voice.json").unwrap_or(file_name);
    match parent {
        Some(dir) => format!("{dir}/{stem}_audio/{safe_sid}.{ext}"),
        None => format!("{stem}_audio/{safe_sid}.{ext}"),
    }
}

fn replace_audio_extension(rel_path: &str, new_ext_with_dot: &str) -> String {
    let ext = new_ext_with_dot.trim_start_matches('.');
    if ext.is_empty() {
        return rel_path.to_string();
    }
    match rel_path.rsplit_once('.') {
        Some((stem, _)) => format!("{stem}.{ext}"),
        None => format!("{rel_path}.{ext}"),
    }
}

fn resolve_candidate_pools(
    pool_router: &ManagedPoolRouter,
    explicit_pool: Option<&str>,
    requested_driver: Option<&str>,
    requested_model: Option<&str>,
) -> Result<Vec<String>, StudioError> {
    if let Some(pool) = explicit_pool.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(vec![pool.to_string()]);
    }

    let statuses = pool_router
        .statuses()
        .map_err(|err| StudioError::Message(err.to_string()))?;
    let wanted_driver = requested_driver.map(canonical_media_driver_id);

    let mut preferred = Vec::new();
    let mut fallback = Vec::new();
    for st in statuses {
        if !st.endpoint.enabled {
            continue;
        }
        let EndpointKind::MediaDriver { ref driver_id, .. } = st.endpoint.endpoint_kind else {
            continue;
        };
        let ep_driver = canonical_media_driver_id(driver_id);
        let driver_ok = wanted_driver.is_none_or(|d| d == ep_driver);
        let model_ok = requested_model.is_none_or(|m| {
            st.endpoint.models.is_empty() || st.endpoint.models.iter().any(|item| item == m)
        });
        if driver_ok && model_ok {
            if !preferred.contains(&st.endpoint.pool_id) {
                preferred.push(st.endpoint.pool_id);
            }
        } else if !fallback.contains(&st.endpoint.pool_id) {
            fallback.push(st.endpoint.pool_id);
        }
    }

    if !preferred.is_empty() {
        Ok(preferred)
    } else if !fallback.is_empty() {
        Ok(fallback)
    } else {
        Ok(vec!["pool_media_default".to_string()])
    }
}

struct DriverRequestBuild<'a> {
    ctx: &'a StudioSessionCtx,
    operation: Operation,
    canonical_driver_id: &'a str,
    model: Option<&'a str>,
    args: &'a Value,
    timbre_id: Option<&'a str>,
    prompt_or_text: &'a str,
    voice_resolver: Option<&'a Arc<dyn VoiceAssetResolver>>,
}

async fn build_driver_request(
    build: DriverRequestBuild<'_>,
) -> Result<MediaDriverRequest, StudioError> {
    let DriverRequestBuild {
        ctx,
        operation,
        canonical_driver_id,
        model,
        args,
        timbre_id,
        prompt_or_text,
        voice_resolver,
    } = build;
    let mut driver_args = Map::new();
    if let Some(opts) = args.get("provider_options").filter(|v| v.is_object()) {
        driver_args.insert(
            "providerOptions".to_string(),
            json!({ canonical_driver_id: opts.clone() }),
        );
    }

    match operation {
        Operation::Image | Operation::Video => {
            driver_args.insert("prompt".to_string(), json!(prompt_or_text));
            for (src_key, dst_key) in [
                ("negative_prompt", "negative_prompt"),
                ("aspect_ratio", "aspect_ratio"),
                ("size", "size"),
                ("seed", "seed"),
                ("duration_sec", "duration_seconds"),
                ("duration_seconds", "duration_seconds"),
                ("fps", "fps"),
                ("resolution", "resolution"),
            ] {
                if let Some(val) = args.get(src_key).filter(|v| !v.is_null()) {
                    driver_args.insert(dst_key.to_string(), val.clone());
                }
            }
            if operation == Operation::Video
                && let Some(src_img) = arg_str_opt(args, "source_image_rel_path")
            {
                let img_target = resolve_safe_workspace_path(&ctx.root_path, &src_img)
                    .map_err(|err| StudioError::Validation(err.to_string()))?;
                let bytes = std::fs::read(&img_target.abs_path).map_err(|err| {
                    StudioError::Validation(format!(
                        "read source_image_rel_path {}: {err}",
                        img_target.abs_path.display()
                    ))
                })?;
                if bytes.is_empty() {
                    return Err(StudioError::Validation(format!(
                        "source_image_rel_path `{}` is empty",
                        img_target.rel_path
                    )));
                }
                let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                    "image/png"
                } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
                    "image/jpeg"
                } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
                    "image/webp"
                } else {
                    "image/png"
                };
                let data_uri = format!("data:{mime};base64,{}", base64_util::encode(&bytes));
                driver_args.insert("first_frame_asset_id".to_string(), json!(data_uri));
            }
        }
        Operation::Speech => {
            driver_args.insert("text".to_string(), json!(prompt_or_text));
            for key in ["speed", "format", "language"] {
                if let Some(val) = args.get(key).filter(|v| !v.is_null()) {
                    driver_args.insert(key.to_string(), val.clone());
                }
            }
            if let Some(timbre) = timbre_id {
                let resolver = voice_resolver.ok_or_else(|| {
                    StudioError::Message(
                        "voice_timbre_id provided but VoiceAssetResolver is not configured".into(),
                    )
                })?;
                let sample = resolver.resolve_voice_timbre(timbre).await?;
                if canonical_driver_id == "openrouter" {
                    let preset = sample.preset_id.unwrap_or_else(|| "alloy".to_string());
                    driver_args.insert("voice".to_string(), json!(preset));
                } else {
                    let digest = sha256_hex(&sample.data);
                    let b64 = base64_util::encode(&sample.data);
                    let transcript = sample
                        .transcript
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| prompt_or_text.to_string());
                    driver_args.insert(
                        "voice".to_string(),
                        json!({
                            "kind": "managed-voice",
                            "mime": sample.mime,
                            "data": b64,
                            "sha256": digest,
                            "transcript": transcript,
                        }),
                    );
                }
            } else if canonical_driver_id == "openrouter" {
                driver_args.insert("voice".to_string(), json!("alloy"));
            } else {
                return Err(StudioError::Validation(
                    "vw_synthesize_voice requires `voice_timbre_id` (or `.voice.json` voice timbre binding) for managed voice drivers"
                        .into(),
                ));
            }
        }
        Operation::TranscribeAudio => {
            return Err(StudioError::Validation(
                "transcribe_audio is not exposed via media_gen".into(),
            ));
        }
    }

    Ok(MediaDriverRequest {
        operation,
        model: model.map(str::to_string),
        args: Value::Object(driver_args),
    })
}

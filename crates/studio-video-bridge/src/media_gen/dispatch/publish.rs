//! Publish generated assets and settle the dispatch ledger.

use super::*;

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper committing verified driver assets"
)]
pub(super) async fn commit_media_result(
    ctx: &StudioSessionCtx,
    media_ctx: &MediaGenContext,
    pool_router: &Arc<ManagedPoolRouter>,
    telemetry: &Arc<dyn TelemetryStore>,
    operation: Operation,
    targets: &MediaTargets,
    transport: LeaseTransport,
    job_id: String,
    dispatch_epoch: i64,
    owner_lease_id: String,
    heartbeat: LeaseHeartbeatGuard,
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
                Some(&owner_lease_id),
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
                    Some(&owner_lease_id),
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
            Some(&owner_lease_id),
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
        .transition_to_publishing_with_lease(
            &job_id,
            dispatch_epoch,
            &owner_lease_id,
            compute_poll_lease_ttl_ms(media_ctx),
        )
        .map_err(|err| StudioError::Message(err.to_string()))?;
    if !owns_lease {
        if let Some(rid) = result.remote_job_id.as_deref() {
            let _ = pool_router.preserve_late_dispatch_confirmation(&job_id, dispatch_epoch, rid);
        }
        return Err(StudioError::Message(format!(
            "dispatch `{job_id}` lost poll/publish ownership before workspace write"
        )));
    }

    let root = ctx.root_path.clone();
    let targets = targets.clone();
    let byte_count = bytes.len();
    // Once publication is fenced, dropping the tool future cannot abandon a running
    // filesystem write or stop renewal before its ledger settlement.
    let pool_router = Arc::clone(pool_router);
    let telemetry = Arc::clone(telemetry);
    tokio::spawn(async move {
        let _heartbeat = heartbeat;
        let write = tokio::task::spawn_blocking(move || {
            Ok::<_, StudioError>(if operation == Operation::Speech {
                let voice_rel = targets
                    .voice_path
                    .as_deref()
                    .ok_or_else(|| StudioError::Validation("missing voice file path".into()))?;
                let sid = targets
                    .sentence_id
                    .as_deref()
                    .ok_or_else(|| StudioError::Validation("missing sentence_id".into()))?;
                let snapshot = targets.voice_snapshot.as_ref().ok_or_else(|| {
                    StudioError::Validation("missing voice sentence snapshot".into())
                })?;

                ensure_distinct_voice_audio_paths(&root, voice_rel, &final_output_rel)
                    .map_err(crate::native::error)?;
                let commit = commit_voice_synthesis_with_guard(
                    &root,
                    voice_rel,
                    sid,
                    &final_output_rel,
                    &bytes,
                    snapshot,
                )?;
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
                    atomic_write_workspace_bytes(&root, &final_output_rel, &bytes)
                        .map_err(crate::native::error)?;
                let wrote = vec![saved_rel.clone()];
                (saved_rel, sha256, wrote, None)
            })
        })
        .await
        .map_err(|e| StudioError::Message(e.to_string()))
        .and_then(|res| res);
        let (saved_rel, sha256, wrote_targets, speech_meta) = match write {
            Ok(saved) => saved,
            Err(err) => {
                return Err(fail_closed_ambiguous(
                    &pool_router,
                    &telemetry,
                    job_record,
                    &job_id,
                    dispatch_epoch,
                    Some(&owner_lease_id),
                    latency_ms,
                    err.to_string(),
                )
                .await);
            }
        };

        let mut payload = json!({
            "job_id": job_id,
            "status": "completed",
            "driver_id": transport.canonical_driver_id,
            "pool_id": transport.endpoint_pool_id,
            "endpoint_id": transport.endpoint_id,
            "model": transport.effective_model,
            "output_rel_path": saved_rel,
            "bytes": byte_count,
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
                Some(&owner_lease_id),
                Some(&saved_rel),
            )
            .map_err(|err| StudioError::Message(err.to_string()))?;
        pool_router
            .try_record_outcome_for_dispatch_with_lease(
                &job_id,
                dispatch_epoch,
                Some(&owner_lease_id),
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
    })
    .await
    .map_err(|e| StudioError::Message(e.to_string()))?
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper recording fail-closed ambiguous outcome"
)]
pub(super) async fn fail_closed_ambiguous(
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

pub(super) async fn record_failed_job(
    telemetry: &Arc<dyn TelemetryStore>,
    mut job_record: MediaJobTelemetry,
    latency_ms: u64,
) {
    job_record.status = "failed".to_string();
    job_record.duration_ms = Some(latency_ms);
    job_record.finished_at_ms = Some(now_ms());
    let _ = telemetry.record_media_job(job_record).await;
}

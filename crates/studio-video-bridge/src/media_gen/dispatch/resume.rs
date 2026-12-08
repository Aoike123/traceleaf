//! Poll an already accepted remote dispatch.

use super::*;

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper passing already-validated dispatch context"
)]
pub(super) async fn resume_accepted_dispatch(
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
    provider_options: Option<&Value>,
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

    let binding = transport
        .driver
        .poll_binding(&transport.http, provider_options)
        .map_err(|e| StudioError::Validation(e.to_string()))?;
    let version = binding
        .as_ref()
        .map(|b| b.version.clone())
        .or_else(|| transport.driver.protocol_transform_version());
    if version.as_deref() != entry.protocol_transform_version() {
        return Err(StudioError::Validation(format!(
            "cannot resume dispatch {}: driver protocol or routing configuration changed",
            entry.job_id
        )));
    }
    let remote_job = if let Some(binding) = binding {
        RemoteJob {
            id: remote_token,
            handle: binding.handle,
            operation,
        }
    } else {
        decode_remote_job_token(&remote_token, operation)
    };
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
    let owner_lease_id = claimed_entry
        .owner_lease_id()
        .ok_or_else(|| StudioError::Message("missing resume lease".into()))?
        .to_owned();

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
    let heartbeat = LeaseHeartbeatGuard::spawn(
        Arc::clone(pool_router),
        entry.job_id.clone(),
        dispatch_epoch,
        owner_lease_id.clone(),
        poll_lease_ttl_ms,
    );
    let outcome = transport.driver.wait(&transport.http, &remote_job).await;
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
                heartbeat,
                job_record,
                latency_ms,
                result,
            )
            .await
        }
        Err(DriverError::Ambiguous { message, .. })
        | Err(DriverError::Retryable { message })
        | Err(DriverError::ConfirmedRejected { message })
        | Err(DriverError::Permanent { message }) => Err(fail_closed_ambiguous(
            pool_router,
            telemetry,
            job_record,
            &entry.job_id,
            dispatch_epoch,
            Some(&owner_lease_id),
            latency_ms,
            format!(
                "resume wait failed (remote_job_id={}): {message}",
                remote_job.id
            ),
        )
        .await),
    }
}

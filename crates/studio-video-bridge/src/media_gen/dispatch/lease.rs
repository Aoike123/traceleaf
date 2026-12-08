//! Dispatch lease renewal and transport selection.

use super::*;

/// Safety margin added on top of HTTP submit/poll deadlines for durable dispatch leases.
///
/// Prevents a slow upstream request well within `HttpConfig` timeouts from prematurely
/// expiring its ledger lease before the active heartbeat renews it.
const LEASE_DEADLINE_MARGIN_MS: i64 = 15_000;

pub(super) fn compute_submit_lease_ttl_ms(media_ctx: &MediaGenContext) -> i64 {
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

pub(super) fn compute_poll_lease_ttl_ms(media_ctx: &MediaGenContext) -> i64 {
    #[cfg(test)]
    if let Some(override_ms) = media_ctx.submit_lease_ttl_override_ms {
        return override_ms.max(20);
    }
    let poll_ms = i64::try_from(media_ctx.http_config.poll_timeout.as_millis()).unwrap_or(i64::MAX);
    poll_ms
        .saturating_add(LEASE_DEADLINE_MARGIN_MS)
        .max(DEFAULT_SUBMIT_LEASE_TTL_MS)
}

pub(super) struct LeaseHeartbeatGuard {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl LeaseHeartbeatGuard {
    pub(super) fn spawn(
        pool_router: Arc<ManagedPoolRouter>,
        job_id: String,
        dispatch_epoch: i64,
        owner_lease_id: String,
        extend_ttl_ms: i64,
    ) -> Self {
        let cancel = CancellationToken::new();
        let cancel_task = cancel.clone();
        let interval_ms = u64::try_from((extend_ttl_ms / 3).clamp(1, 10_000)).unwrap_or(25);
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

pub(super) struct LeaseTransport {
    pub(super) driver: Arc<dyn MediaDriver>,
    pub(super) canonical_driver_id: String,
    pub(super) endpoint_id: String,
    pub(super) endpoint_pool_id: String,
    pub(super) endpoint_generation: u64,
    pub(super) effective_model: String,
    pub(super) http: HttpClient,
}

pub(super) fn encode_remote_job_token(job: &RemoteJob) -> String {
    if job.handle == job.id {
        job.id.clone()
    } else {
        json!({ "id": job.id, "handle": job.handle }).to_string()
    }
}

pub(super) fn decode_remote_job_token(stored: &str, operation: Operation) -> RemoteJob {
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
pub(super) fn resolve_lease_transport(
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

pub(super) async fn download_asset(
    media_ctx: &MediaGenContext,
    url: &str,
) -> Result<(Option<String>, Vec<u8>), DriverError> {
    #[cfg(test)]
    if let Some(downloader) = &media_ctx.asset_downloader {
        return downloader.download(url, &media_ctx.http_config).await;
    }
    HttpClient::download_asset_url(url, &media_ctx.http_config).await
}

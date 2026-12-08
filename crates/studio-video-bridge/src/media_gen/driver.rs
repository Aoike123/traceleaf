use std::sync::Arc;

use os_pool::{EndpointKind, ManagedPoolRouter};
use os_studio_sdk::StudioError;
use os_telemetry::TelemetryStore;
#[cfg(test)]
use studio_video_drivers::DriverError;
use studio_video_drivers::{Credentials, HttpClient, HttpConfig, MediaDriverRegistry, Operation};
use zeroize::Zeroizing;

use super::voice::VoiceAssetResolver;

/// Test-only hook for exercising asset download behavior against local test doubles
/// without relaxing [`os_core::net::OutboundPolicy::AssetCdnDownload`] in production.
#[cfg(test)]
#[async_trait::async_trait]
pub(crate) trait AssetDownloader: Send + Sync {
    async fn download(
        &self,
        url: &str,
        config: &HttpConfig,
    ) -> Result<(Option<String>, Vec<u8>), DriverError>;
}

/// Host runtime collaborators for `ToolKind::MediaGen`.
#[derive(Clone)]
pub(crate) struct MediaGenContext {
    pub driver_registry: Arc<MediaDriverRegistry>,
    pub pool_router: Option<Arc<ManagedPoolRouter>>,
    pub telemetry: Option<Arc<dyn TelemetryStore>>,
    pub voice_resolver: Option<Arc<dyn VoiceAssetResolver>>,
    pub http_config: HttpConfig,
    #[cfg(test)]
    pub submit_lease_ttl_override_ms: Option<i64>,
    #[cfg(test)]
    pub asset_downloader: Option<Arc<dyn AssetDownloader>>,
}

impl Default for MediaGenContext {
    fn default() -> Self {
        Self {
            driver_registry: Arc::new(MediaDriverRegistry::with_builtins()),
            pool_router: None,
            telemetry: None,
            voice_resolver: None,
            http_config: HttpConfig::default(),
            #[cfg(test)]
            submit_lease_ttl_override_ms: None,
            #[cfg(test)]
            asset_downloader: None,
        }
    }
}

/// Canonicalizes legacy or UI driver identifiers to `studio-video-drivers` IDs.
pub(super) fn canonical_media_driver_id(raw: &str) -> &str {
    match raw.trim() {
        "image_api" | "video_gen_api" | "voice_tts_api" | "openai" => "openai-compatible",
        other => other,
    }
}

pub(crate) async fn probe_media_endpoint(
    driver_registry: &MediaDriverRegistry,
    driver_id: &str,
    base_url: Option<&str>,
    secret: Option<&str>,
    http_config: &HttpConfig,
) -> Result<(u16, String), StudioError> {
    let canonical = canonical_media_driver_id(driver_id);
    let driver = driver_registry
        .get(canonical)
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

pub(super) fn resolve_candidate_pools(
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
    } else if wanted_driver.is_none() && !fallback.is_empty() {
        Ok(fallback)
    } else if wanted_driver.is_some() {
        Err(StudioError::Validation(format!(
            "no enabled MediaDriver endpoint configured for requested driver `{}`",
            requested_driver.unwrap_or_default()
        )))
    } else {
        Ok(vec!["pool_media_default".to_string()])
    }
}

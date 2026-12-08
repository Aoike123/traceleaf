//! Per-endpoint concurrency semaphore, capacity resizing, and eligibility checks.

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

use super::health::{AmbiguousAlert, EndpointHealth, EndpointStatus};
use crate::{EndpointKind, EndpointKindFilter, PoolAcquireRequest, PoolEndpoint, QuotaWindowKind};

pub(super) struct EndpointState {
    pub endpoint: PoolEndpoint,
    pub generation: u64,
    pub semaphore: Arc<Semaphore>,
    pub semaphore_capacity: u32,
    pub permits_per_acquire: watch::Sender<u32>,
    pub health: EndpointHealth,
    pub latency_ema_ms: Option<f64>,
    pub last_latency_ms: Option<u64>,
    pub consecutive_rate_limits: u32,
    pub consecutive_server_errors: u32,
    pub remaining_fraction: Option<f64>,
    pub resets_at_ms: Option<i64>,
    pub quota_window: Option<QuotaWindowKind>,
}

impl EndpointState {
    pub(super) fn new(endpoint: PoolEndpoint) -> Self {
        Self::new_with_generation(endpoint, 1)
    }

    pub(super) fn new_with_generation(endpoint: PoolEndpoint, generation: u64) -> Self {
        let permits = endpoint.max_concurrency.max(1);
        let permit_count = usize::try_from(permits).unwrap_or(usize::MAX);
        Self {
            endpoint,
            generation: generation.max(1),
            semaphore: Arc::new(Semaphore::new(permit_count)),
            semaphore_capacity: permits,
            permits_per_acquire: watch::Sender::new(1),
            health: EndpointHealth::Healthy,
            latency_ema_ms: None,
            last_latency_ms: None,
            consecutive_rate_limits: 0,
            consecutive_server_errors: 0,
            remaining_fraction: None,
            resets_at_ms: None,
            quota_window: None,
        }
    }

    pub(super) fn publish_enabled(&mut self, enabled: bool, generation: u64) {
        if generation >= self.generation {
            self.endpoint.enabled = enabled;
            self.generation = generation;
        }
    }

    pub(super) fn update_endpoint(&mut self, endpoint: PoolEndpoint) {
        let limit = endpoint.max_concurrency.max(1);
        if limit < self.semaphore_capacity {
            let surplus = usize::try_from(self.semaphore_capacity - limit).unwrap_or(usize::MAX);
            let forgotten =
                u32::try_from(self.semaphore.forget_permits(surplus)).unwrap_or(u32::MAX);
            self.semaphore_capacity = self.semaphore_capacity.saturating_sub(forgotten);
        } else if limit > self.semaphore_capacity {
            let added = usize::try_from(limit - self.semaphore_capacity).unwrap_or(usize::MAX);
            self.semaphore.add_permits(added);
            self.semaphore_capacity = limit;
        }
        if self.endpoint != endpoint {
            self.generation = self.generation.saturating_add(1);
        }
        self.endpoint = endpoint;

        // The next acquisition retires any surplus that is still in use.
        let required = self.semaphore_capacity.saturating_sub(limit) + 1;
        self.permits_per_acquire.send_if_modified(|current| {
            let changed = *current != required;
            *current = required;
            changed
        });
    }

    pub(super) fn accept_permit(
        &mut self,
        mut permit: OwnedSemaphorePermit,
    ) -> Option<OwnedSemaphorePermit> {
        let required = usize::try_from(*self.permits_per_acquire.borrow()).unwrap_or(usize::MAX);
        if permit.num_permits() < required {
            return None;
        }
        if required > 1 {
            let surplus = required - 1;
            let surplus_permit = permit.split(surplus)?;
            surplus_permit.forget();
            let retired = u32::try_from(surplus).unwrap_or(u32::MAX);
            self.semaphore_capacity = self.semaphore_capacity.saturating_sub(retired);
            self.permits_per_acquire.send_if_modified(|current| {
                let changed = *current != 1;
                *current = 1;
                changed
            });
        }
        if permit.num_permits() > 1 {
            drop(permit.split(permit.num_permits() - 1));
        }
        Some(permit)
    }

    pub(super) fn refresh(&mut self, now_ms: i64) {
        let expiry = match &self.health {
            EndpointHealth::RateLimited { until_ms, .. }
            | EndpointHealth::ServerError { until_ms, .. } => Some((*until_ms, false)),
            EndpointHealth::QuotaExhausted { until_ms, .. } => Some((*until_ms, true)),
            _ => None,
        };
        if let Some((until_ms, was_quota)) = expiry
            && now_ms >= until_ms
        {
            self.health = EndpointHealth::Healthy;
            if was_quota {
                self.remaining_fraction = Some(1.0);
                self.resets_at_ms = None;
                self.quota_window = None;
            }
        }
    }

    pub(super) fn has_free_permit(&self) -> bool {
        self.semaphore.available_permits()
            >= usize::try_from(*self.permits_per_acquire.borrow()).unwrap_or(usize::MAX)
    }

    pub(super) fn is_pool_available(&self, pool_id: &str, now_ms: i64) -> bool {
        self.endpoint.enabled
            && self.endpoint.pool_id == pool_id
            && self.health.is_available_at(now_ms)
    }

    pub(super) fn is_available(&self, req: &PoolAcquireRequest, now_ms: i64) -> bool {
        self.is_pool_available(&req.pool_id, now_ms)
            && req
                .required_kind
                .is_none_or(|required| kind_matches_filter(&self.endpoint.endpoint_kind, required))
            && !req.exclude_endpoint_ids.contains(&self.endpoint.id)
            && model_matches(&self.endpoint, req.model.as_deref())
            && (!req.require_vision || supports_vision(&self.endpoint))
    }

    pub(super) fn status(&self, alert: Option<&AmbiguousAlert>) -> EndpointStatus {
        let available = u32::try_from(self.semaphore.available_permits()).unwrap_or(u32::MAX);
        EndpointStatus {
            endpoint: self.endpoint.clone(),
            health: alert
                .map(|a| EndpointHealth::Ambiguous {
                    since_ms: a.created_at_ms,
                    job_id: a.job_id.clone(),
                })
                .unwrap_or_else(|| self.health.clone()),
            latency_ms: self.last_latency_ms,
            remaining_fraction: self.remaining_fraction,
            resets_at_ms: self.resets_at_ms,
            quota_window: self.quota_window,
            in_flight: self.semaphore_capacity.saturating_sub(available),
        }
    }
}

pub(super) fn kind_matches_filter(kind: &EndpointKind, required: EndpointKindFilter) -> bool {
    match required {
        EndpointKindFilter::LlmApi => matches!(kind, EndpointKind::LlmApi { .. }),
        EndpointKindFilter::Cli => {
            matches!(
                kind,
                EndpointKind::CliDriver { .. } | EndpointKind::CliOAuth { .. }
            )
        }
        EndpointKindFilter::Dialogue => matches!(
            kind,
            EndpointKind::LlmApi { .. }
                | EndpointKind::CliDriver { .. }
                | EndpointKind::CliOAuth { .. }
        ),
        EndpointKindFilter::MediaDriver => matches!(kind, EndpointKind::MediaDriver { .. }),
    }
}

pub(super) fn model_matches(endpoint: &PoolEndpoint, model: Option<&str>) -> bool {
    match model {
        None => true,
        Some(model) => {
            endpoint.models.is_empty()
                || endpoint
                    .models
                    .iter()
                    .any(|available| available.as_str() == model)
        }
    }
}

pub(super) fn supports_vision(endpoint: &PoolEndpoint) -> bool {
    if endpoint.models.is_empty() {
        return true;
    }
    endpoint.models.iter().any(|model| {
        let model = model.to_ascii_lowercase();
        model.contains("vision")
            || model.contains("image")
            || model.contains("omni")
            || model.contains("multimodal")
            || model.contains("gpt-4o")
            || model.contains("gemini")
            || model.contains("claude")
    })
}

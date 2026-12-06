//! In-process direct-connect endpoint selector.
//!
//! There is intentionally no local reverse proxy here. The router only chooses
//! an endpoint, holds a per-endpoint concurrency permit, and records health
//! transitions reported by the caller.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use os_core::CredentialVault;
use os_db::OsDb;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::{
    EndpointOutcome, PoolAcquireRequest, PoolEndpoint, PoolError, PoolLease, PoolRouter,
    QuotaWindowKind, RoutingStrategy,
};
use crate::{
    pool_db,
    util::{clamp_fraction, lock, now_ms, saturating_add_ms},
};

const DEFAULT_QUOTA_PAUSE_MS: u64 = 5 * 60 * 60 * 1_000;
const RATE_LIMIT_BASE_MS: u64 = 500;
const RATE_LIMIT_CAP_MS: u64 = 60_000;
const SERVER_ERROR_BASE_MS: u64 = 250;
const SERVER_ERROR_CAP_MS: u64 = 30_000;
const MAX_SELECTION_ATTEMPTS: u32 = 64;

/// Coarse runtime health state for one endpoint.
///
/// `AuthInvalid` and `Ambiguous` are terminal until an explicit reauth /
/// ambiguity resolution. All other cooldowns recover lazily when their
/// timestamp passes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EndpointHealth {
    Healthy,
    RateLimited {
        until_ms: i64,
        attempts: u32,
    },
    QuotaExhausted {
        until_ms: i64,
        window: QuotaWindowKind,
    },
    AuthInvalid {
        since_ms: i64,
    },
    ServerError {
        until_ms: i64,
        consecutive: u32,
    },
    /// Fail-closed media breaker. Never retried automatically.
    Ambiguous {
        since_ms: i64,
        job_id: String,
    },
}

impl EndpointHealth {
    /// Whether the state allows new acquisitions at `now_ms`.
    pub fn is_available_at(&self, now_ms: i64) -> bool {
        match self {
            EndpointHealth::Healthy => true,
            EndpointHealth::RateLimited { until_ms, .. }
            | EndpointHealth::ServerError { until_ms, .. }
            | EndpointHealth::QuotaExhausted { until_ms, .. } => now_ms >= *until_ms,
            EndpointHealth::AuthInvalid { .. } | EndpointHealth::Ambiguous { .. } => false,
        }
    }

    /// `true` for states which require an explicit human/operator transition.
    pub fn is_fail_closed(&self) -> bool {
        matches!(
            self,
            EndpointHealth::AuthInvalid { .. } | EndpointHealth::Ambiguous { .. }
        )
    }

    pub fn cooldown_until_ms(&self) -> Option<i64> {
        match self {
            EndpointHealth::RateLimited { until_ms, .. }
            | EndpointHealth::ServerError { until_ms, .. }
            | EndpointHealth::QuotaExhausted { until_ms, .. } => Some(*until_ms),
            EndpointHealth::Healthy
            | EndpointHealth::AuthInvalid { .. }
            | EndpointHealth::Ambiguous { .. } => None,
        }
    }
}

/// CEO attention item emitted whenever an ambiguous media job trips the breaker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbiguousAlert {
    pub alert_id: String,
    pub pool_id: String,
    pub endpoint_id: String,
    pub job_id: String,
    pub detail: String,
    pub created_at_ms: i64,
    pub resolved: bool,
    pub resolved_at_ms: Option<i64>,
}

/// Snapshot of an endpoint for diagnostics and UI rendering.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EndpointStatus {
    pub endpoint: PoolEndpoint,
    pub health: EndpointHealth,
    pub latency_ms: Option<u64>,
    pub remaining_fraction: Option<f64>,
    pub resets_at_ms: Option<i64>,
    pub quota_window: Option<QuotaWindowKind>,
    pub in_flight: u32,
}

struct EndpointState {
    endpoint: PoolEndpoint,
    semaphore: Arc<Semaphore>,
    health: EndpointHealth,
    latency_ema_ms: Option<f64>,
    last_latency_ms: Option<u64>,
    consecutive_rate_limits: u32,
    consecutive_server_errors: u32,
    remaining_fraction: Option<f64>,
    resets_at_ms: Option<i64>,
    quota_window: Option<QuotaWindowKind>,
}

impl EndpointState {
    fn new(endpoint: PoolEndpoint) -> Self {
        let permits = endpoint.max_concurrency.max(1) as usize;
        Self {
            endpoint,
            semaphore: Arc::new(Semaphore::new(permits)),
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

    fn refresh(&mut self, now_ms: i64) {
        let expiry = match &self.health {
            EndpointHealth::RateLimited { until_ms, .. } => Some((*until_ms, false)),
            EndpointHealth::ServerError { until_ms, .. } => Some((*until_ms, false)),
            EndpointHealth::QuotaExhausted { until_ms, .. } => Some((*until_ms, true)),
            _ => None,
        };
        if let Some((until_ms, was_quota)) = expiry {
            if now_ms >= until_ms {
                self.health = EndpointHealth::Healthy;
                if was_quota {
                    self.remaining_fraction = Some(1.0);
                    self.resets_at_ms = None;
                    self.quota_window = None;
                }
            }
        }
    }

    fn is_pool_available(&self, pool_id: &str, now_ms: i64) -> bool {
        self.endpoint.enabled
            && self.endpoint.pool_id == pool_id
            && self.health.is_available_at(now_ms)
    }

    fn is_available(&self, req: &PoolAcquireRequest, now_ms: i64) -> bool {
        self.is_pool_available(&req.pool_id, now_ms)
            && !req.exclude_endpoint_ids.contains(&self.endpoint.id)
            && model_matches(&self.endpoint, req.model.as_deref())
            && (!req.require_vision || supports_vision(&self.endpoint))
    }

    fn status(&self, breakers: &MediaBreakers) -> EndpointStatus {
        let max = self.endpoint.max_concurrency.max(1);
        let available = self.semaphore.available_permits().min(max as usize) as u32;
        EndpointStatus {
            endpoint: self.endpoint.clone(),
            health: breakers
                .open()
                .rev()
                .find(|a| a.endpoint_id == self.endpoint.id)
                .map(|a| EndpointHealth::Ambiguous {
                    since_ms: a.created_at_ms,
                    job_id: a.job_id.clone(),
                })
                .unwrap_or_else(|| self.health.clone()),
            latency_ms: self.last_latency_ms,
            remaining_fraction: self.remaining_fraction,
            resets_at_ms: self.resets_at_ms,
            quota_window: self.quota_window.clone(),
            in_flight: max.saturating_sub(available),
        }
    }
}

fn model_matches(endpoint: &PoolEndpoint, model: Option<&str>) -> bool {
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

fn supports_vision(endpoint: &PoolEndpoint) -> bool {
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

fn exponential_delay_ms(base_ms: u64, attempts: u32, cap_ms: u64) -> u64 {
    let shift = attempts.saturating_sub(1).min(20);
    base_ms.saturating_mul(1u64 << shift).min(cap_ms)
}

fn sticky_key(pool_id: &str, thread_id: &str) -> String {
    format!("{pool_id}\u{1f}{thread_id}")
}

struct PoolInner {
    endpoints: Mutex<Vec<EndpointState>>,
    /// (pool_id, thread_id) -> endpoint_id
    sticky: Mutex<HashMap<String, String>>,
    ambiguities: Mutex<MediaBreakers>,
    rr_cursor: AtomicU64,
    vault: Option<Arc<dyn CredentialVault>>,
}

static ALERT_SEQ: AtomicU64 = AtomicU64::new(0);

struct TrackedAlert {
    alert: AmbiguousAlert,
    driver_id: String,
    needs_save: bool,
    drained: bool,
}

#[derive(Default)]
struct MediaBreakers {
    db: Option<OsDb>,
    records: Vec<TrackedAlert>,
}

impl MediaBreakers {
    fn refresh(&mut self) -> Result<(), PoolError> {
        let Some(db) = &self.db else { return Ok(()) };
        for record in self
            .records
            .iter_mut()
            .filter(|r| r.needs_save && !r.alert.resolved)
        {
            pool_db::save_ambiguity(db, &record.alert, &record.driver_id)?;
            record.needs_save = false;
        }
        let mut open: HashMap<_, _> = pool_db::open_ambiguities(db)?
            .into_iter()
            .map(|alert| (alert.alert_id.clone(), alert))
            .collect();
        for record in self.records.iter_mut().filter(|r| !r.alert.resolved) {
            if open.remove(&record.alert.alert_id).is_none() {
                // Absence alone is insufficient: only an explicit resolution reopens a job.
                if let Some(at) = pool_db::resolution_time(db, &record.alert.alert_id)? {
                    record.alert.resolved = true;
                    record.alert.resolved_at_ms = at;
                }
            }
        }
        let mut new: Vec<_> = open.into_values().collect();
        new.sort_by(|a, b| (a.created_at_ms, &a.alert_id).cmp(&(b.created_at_ms, &b.alert_id)));
        self.records
            .extend(new.into_iter().map(|alert| TrackedAlert {
                alert,
                driver_id: "unknown".into(),
                drained: false,
                needs_save: false,
            }));
        self.records.retain(|r| !(r.drained && r.alert.resolved));
        Ok(())
    }

    fn open(&self) -> impl DoubleEndedIterator<Item = &AmbiguousAlert> {
        self.records
            .iter()
            .map(|r| &r.alert)
            .filter(|a| !a.resolved)
    }

    fn resolve(&mut self, matches: impl Fn(&AmbiguousAlert) -> bool) -> Result<bool, PoolError> {
        self.refresh()?;
        let ids: Vec<_> = self
            .open()
            .filter(|a| matches(a))
            .map(|a| a.alert_id.clone())
            .collect();
        if ids.is_empty() {
            return Ok(false);
        }
        let now = now_ms();
        if let Some(db) = &self.db {
            pool_db::resolve_ambiguities(db, &ids, now)?;
            self.refresh()?;
            return Ok(!self.open().any(|a| ids.contains(&a.alert_id)));
        }
        for record in &mut self.records {
            if !record.alert.resolved && matches(&record.alert) {
                record.alert.resolved = true;
                record.alert.resolved_at_ms = Some(now);
            }
        }
        self.records.retain(|r| !(r.drained && r.alert.resolved));
        Ok(true)
    }
}

/// Unified router over API / CLI OAuth / media-driver endpoints.
#[derive(Clone)]
pub struct ManagedPoolRouter {
    inner: Arc<PoolInner>,
}

impl ManagedPoolRouter {
    pub fn new(endpoints: impl IntoIterator<Item = PoolEndpoint>) -> Self {
        Self::build(endpoints, None)
    }

    pub fn from_endpoints(endpoints: impl IntoIterator<Item = PoolEndpoint>) -> Self {
        Self::new(endpoints)
    }

    pub fn with_db(
        endpoints: impl IntoIterator<Item = PoolEndpoint>,
        db: OsDb,
    ) -> Result<Self, PoolError> {
        let router = Self::new(endpoints);
        router.attach_db(db)?;
        Ok(router)
    }

    /// Persist any outstanding reports and restore breakers before returning.
    pub fn attach_db(&self, db: OsDb) -> Result<(), PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        pool_db::initialize_ambiguities(&db)?;
        breakers.db = Some(db);
        for record in &mut breakers.records {
            record.needs_save = !record.alert.resolved;
        }
        breakers.refresh()
    }

    pub fn with_vault(
        endpoints: impl IntoIterator<Item = PoolEndpoint>,
        vault: Arc<dyn CredentialVault>,
    ) -> Self {
        Self::build(endpoints, Some(vault))
    }

    fn build(
        endpoints: impl IntoIterator<Item = PoolEndpoint>,
        vault: Option<Arc<dyn CredentialVault>>,
    ) -> Self {
        let mut unique: Vec<EndpointState> = Vec::new();
        for endpoint in endpoints {
            if unique
                .iter()
                .any(|state| state.endpoint.id.as_str() == endpoint.id.as_str())
            {
                continue;
            }
            unique.push(EndpointState::new(endpoint));
        }
        let endpoints = unique;
        Self {
            inner: Arc::new(PoolInner {
                endpoints: Mutex::new(endpoints),
                sticky: Mutex::new(HashMap::new()),
                ambiguities: Mutex::default(),
                rr_cursor: AtomicU64::new(0),
                vault,
            }),
        }
    }

    /// Add an endpoint. Returns `false` when the id is already registered.
    pub fn add_endpoint(&self, endpoint: PoolEndpoint) -> bool {
        let mut endpoints = lock(&self.inner.endpoints);
        if endpoints
            .iter()
            .any(|state| state.endpoint.id.as_str() == endpoint.id.as_str())
        {
            return false;
        }
        endpoints.push(EndpointState::new(endpoint));
        true
    }

    /// Remove an endpoint and wake any waiters blocked on its old semaphore.
    pub fn remove_endpoint(&self, endpoint_id: &str) -> bool {
        let removed = {
            let mut endpoints = lock(&self.inner.endpoints);
            endpoints
                .iter()
                .position(|state| state.endpoint.id == endpoint_id)
                .map(|index| endpoints.remove(index))
        };
        if let Some(state) = removed {
            state.semaphore.close();
            let mut sticky = lock(&self.inner.sticky);
            sticky.retain(|_, id| id.as_str() != endpoint_id);
            true
        } else {
            false
        }
    }

    pub fn set_endpoint_enabled(&self, endpoint_id: &str, enabled: bool) -> bool {
        let mut endpoints = lock(&self.inner.endpoints);
        match endpoints
            .iter_mut()
            .find(|state| state.endpoint.id == endpoint_id)
        {
            Some(state) => {
                state.endpoint.enabled = enabled;
                true
            }
            None => false,
        }
    }

    pub fn endpoint_status(&self, endpoint_id: &str) -> Option<EndpointStatus> {
        let mut breakers = lock(&self.inner.ambiguities);
        let _ = breakers.refresh();
        let now = now_ms();
        let mut endpoints = lock(&self.inner.endpoints);
        for state in endpoints.iter_mut() {
            state.refresh(now);
        }
        endpoints
            .iter()
            .find(|state| state.endpoint.id == endpoint_id)
            .map(|s| s.status(&breakers))
    }

    pub fn endpoint_health(&self, endpoint_id: &str) -> Option<EndpointHealth> {
        self.endpoint_status(endpoint_id)
            .map(|status| status.health)
    }

    pub fn statuses(&self) -> Vec<EndpointStatus> {
        let mut breakers = lock(&self.inner.ambiguities);
        let _ = breakers.refresh();
        let now = now_ms();
        let mut endpoints = lock(&self.inner.endpoints);
        for state in endpoints.iter_mut() {
            state.refresh(now);
        }
        endpoints.iter().map(|s| s.status(&breakers)).collect()
    }

    /// Endpoints currently eligible for the pool, ignoring capacity pressure.
    pub fn available_endpoint_ids(&self, pool_id: &str) -> Vec<String> {
        let now = now_ms();
        self.statuses()
            .into_iter()
            .filter(|s| {
                s.endpoint.pool_id == pool_id && s.endpoint.enabled && s.health.is_available_at(now)
            })
            .map(|s| s.endpoint.id)
            .collect()
    }

    /// Feed an explicit quota observation into the selector.
    pub fn record_quota_snapshot(
        &self,
        endpoint_id: &str,
        remaining_fraction: f64,
        resets_at_ms: Option<i64>,
        window: QuotaWindowKind,
    ) -> bool {
        let now = now_ms();
        let fraction = clamp_fraction(remaining_fraction);
        let mut endpoints = lock(&self.inner.endpoints);
        let Some(state) = endpoints
            .iter_mut()
            .find(|state| state.endpoint.id == endpoint_id)
        else {
            return false;
        };
        state.refresh(now);
        let terminal = state.health.is_fail_closed();
        state.remaining_fraction = Some(fraction);
        state.resets_at_ms = resets_at_ms;
        state.quota_window = Some(window.clone());
        if fraction <= 0.0 {
            let until_ms =
                resets_at_ms.unwrap_or_else(|| saturating_add_ms(now, DEFAULT_QUOTA_PAUSE_MS));
            if !terminal {
                state.health = EndpointHealth::QuotaExhausted { until_ms, window };
            }
            state.resets_at_ms = Some(until_ms);
        } else if !terminal && matches!(&state.health, EndpointHealth::QuotaExhausted { .. }) {
            let expired = resets_at_ms.map(|resets| now >= resets).unwrap_or(true);
            if expired {
                state.health = EndpointHealth::Healthy;
            }
        }
        true
    }

    /// Clear an `AuthInvalid` latch after credentials were refreshed.
    pub fn mark_reauth(&self, endpoint_id: &str) -> bool {
        let mut endpoints = lock(&self.inner.endpoints);
        match endpoints
            .iter_mut()
            .find(|state| state.endpoint.id == endpoint_id)
        {
            Some(state) if matches!(&state.health, EndpointHealth::AuthInvalid { .. }) => {
                state.health = EndpointHealth::Healthy;
                state.consecutive_rate_limits = 0;
                state.consecutive_server_errors = 0;
                true
            }
            _ => false,
        }
    }

    pub fn ambiguous_alerts(&self) -> Vec<AmbiguousAlert> {
        let mut breakers = lock(&self.inner.ambiguities);
        let _ = breakers.refresh();
        breakers
            .records
            .iter()
            .filter(|r| !r.drained)
            .map(|r| r.alert.clone())
            .collect()
    }

    pub fn alerts(&self) -> Vec<AmbiguousAlert> {
        self.ambiguous_alerts()
    }

    /// Consume the events while retaining every unresolved breaker.
    pub fn drain_ambiguous_alerts(&self) -> Vec<AmbiguousAlert> {
        let mut breakers = lock(&self.inner.ambiguities);
        let _ = breakers.refresh();
        let events = breakers
            .records
            .iter_mut()
            .filter(|r| !r.drained)
            .map(|r| {
                r.drained = true;
                r.alert.clone()
            })
            .collect();
        breakers.records.retain(|r| !r.alert.resolved);
        events
    }

    fn has_open_ambiguity(
        &self,
        matches: impl Fn(&AmbiguousAlert) -> bool,
    ) -> Result<bool, PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        Ok(breakers.open().any(matches))
    }

    pub fn is_job_fail_closed(&self, job_id: &str) -> bool {
        self.has_open_ambiguity(|a| a.job_id == job_id)
            .unwrap_or(true)
    }

    pub fn is_pool_fail_closed(&self, pool_id: &str) -> bool {
        self.has_open_ambiguity(|a| a.pool_id == pool_id)
            .unwrap_or(true)
    }

    /// Explicit CEO resolution of all open alerts for a job.
    pub fn resolve_ambiguous(&self, job_id: &str) -> bool {
        lock(&self.inner.ambiguities)
            .resolve(|a| a.job_id == job_id)
            .unwrap_or(false)
    }

    pub fn resolve_endpoint_ambiguity(&self, endpoint_id: &str) -> bool {
        lock(&self.inner.ambiguities)
            .resolve(|a| a.endpoint_id == endpoint_id)
            .unwrap_or(false)
    }

    pub fn resolve_alert(&self, alert_id: &str) -> bool {
        lock(&self.inner.ambiguities)
            .resolve(|a| a.alert_id == alert_id)
            .unwrap_or(false)
    }

    /// Alias for callers that prefer an explicit verb on the router.
    pub fn report_outcome(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }

    /// Inherent mirror of [`PoolRouter::report`], so simple call sites do not
    /// need to import the trait just to submit an outcome.
    pub fn report(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }

    /// Record an outcome reported by the transport layer.
    pub fn record_outcome(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        if let Err(error) = self.try_record_outcome(endpoint_id, outcome) {
            eprintln!("Failed to persist media ambiguity for {endpoint_id}: {error}");
        }
    }

    /// On a storage error the job stays latched and its write is retried on the next check.
    pub fn try_record_outcome(
        &self,
        endpoint_id: &str,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        let mut alert_record = None;
        let mut clear_sticky = false;
        {
            let mut endpoints = lock(&self.inner.endpoints);
            let Some(state) = endpoints
                .iter_mut()
                .find(|state| state.endpoint.id == endpoint_id)
            else {
                return Ok(());
            };
            let pool_id = state.endpoint.pool_id.clone();
            let terminal = state.health.is_fail_closed();
            match outcome {
                EndpointOutcome::Ok { latency_ms } => {
                    state.last_latency_ms = Some(latency_ms);
                    let sample = latency_ms as f64;
                    state.latency_ema_ms = Some(match state.latency_ema_ms {
                        Some(previous) => previous * 0.7 + sample * 0.3,
                        None => sample,
                    });
                    state.consecutive_rate_limits = 0;
                    state.consecutive_server_errors = 0;
                    if !state.health.is_fail_closed() {
                        state.health = EndpointHealth::Healthy;
                    }
                }
                EndpointOutcome::RateLimited { retry_after_ms } => {
                    state.consecutive_rate_limits = state.consecutive_rate_limits.saturating_add(1);
                    state.consecutive_server_errors = 0;
                    let attempts = state.consecutive_rate_limits;
                    let delay_ms = match retry_after_ms {
                        Some(ms) => ms.max(1).min(86_400_000),
                        None => {
                            exponential_delay_ms(RATE_LIMIT_BASE_MS, attempts, RATE_LIMIT_CAP_MS)
                        }
                    };
                    if !terminal {
                        state.health = EndpointHealth::RateLimited {
                            until_ms: saturating_add_ms(now, delay_ms),
                            attempts,
                        };
                    }
                }
                EndpointOutcome::QuotaExhausted {
                    resets_at_ms,
                    window,
                } => {
                    let until_ms = resets_at_ms
                        .unwrap_or_else(|| saturating_add_ms(now, DEFAULT_QUOTA_PAUSE_MS));
                    if !terminal {
                        state.health = EndpointHealth::QuotaExhausted {
                            until_ms,
                            window: window.clone(),
                        };
                    }
                    state.remaining_fraction = Some(0.0);
                    state.resets_at_ms = Some(until_ms);
                    state.quota_window = Some(window);
                }
                EndpointOutcome::AuthInvalid { reason } => {
                    let _ = reason;
                    state.health = EndpointHealth::AuthInvalid { since_ms: now };
                    state.consecutive_rate_limits = 0;
                    state.consecutive_server_errors = 0;
                    clear_sticky = true;
                }
                EndpointOutcome::ServerError { status } => {
                    let _ = status;
                    state.consecutive_server_errors =
                        state.consecutive_server_errors.saturating_add(1);
                    state.consecutive_rate_limits = 0;
                    let consecutive = state.consecutive_server_errors;
                    let delay_ms = exponential_delay_ms(
                        SERVER_ERROR_BASE_MS,
                        consecutive,
                        SERVER_ERROR_CAP_MS,
                    );
                    if !terminal {
                        state.health = EndpointHealth::ServerError {
                            until_ms: saturating_add_ms(now, delay_ms),
                            consecutive,
                        };
                    }
                }
                EndpointOutcome::Ambiguous { job_id, detail } => {
                    state.consecutive_rate_limits = 0;
                    state.consecutive_server_errors = 0;
                    clear_sticky = true;
                    let seq = ALERT_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
                    let driver_id = match &state.endpoint.endpoint_kind {
                        crate::EndpointKind::MediaDriver { driver_id, .. } => driver_id.clone(),
                        _ => "unknown".into(),
                    };
                    alert_record = Some(TrackedAlert {
                        alert: AmbiguousAlert {
                            alert_id: format!("ambiguous-{now}-{}-{seq}", std::process::id()),
                            pool_id,
                            endpoint_id: endpoint_id.to_string(),
                            job_id,
                            detail,
                            created_at_ms: now,
                            resolved: false,
                            resolved_at_ms: None,
                        },
                        driver_id,
                        needs_save: true,
                        drained: false,
                    });
                }
            }
        }

        if clear_sticky {
            let mut sticky = lock(&self.inner.sticky);
            sticky.retain(|_, id| id.as_str() != endpoint_id);
        }
        if let Some(record) = alert_record {
            let mut breakers = lock(&self.inner.ambiguities);
            breakers.records.push(record);
            breakers.refresh()?;
        }
        Ok(())
    }

    fn select_endpoint(&self, req: &PoolAcquireRequest) -> Option<(String, Arc<Semaphore>)> {
        let now = now_ms();
        let mut endpoints = lock(&self.inner.endpoints);
        for state in endpoints.iter_mut() {
            state.refresh(now);
        }

        let candidates = endpoints
            .iter()
            .enumerate()
            .filter(|(_, state)| state.is_available(req, now))
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            return None;
        }

        let with_capacity = candidates
            .iter()
            .copied()
            .filter(|index| endpoints[*index].semaphore.available_permits() > 0)
            .collect::<Vec<_>>();
        let capacity_candidates = if with_capacity.is_empty() {
            candidates.clone()
        } else {
            with_capacity
        };

        let chosen = match &req.strategy {
            RoutingStrategy::StickyPriority => {
                let sticky_id = req.thread_id.as_deref().and_then(|thread_id| {
                    lock(&self.inner.sticky)
                        .get(&sticky_key(&req.pool_id, thread_id))
                        .cloned()
                });
                match sticky_id.and_then(|id| {
                    candidates
                        .iter()
                        .copied()
                        .find(|index| endpoints[*index].endpoint.id.as_str() == id.as_str())
                }) {
                    // A healthy sticky endpoint is kept even if it is at
                    // capacity: waiting for it preserves the provider KV cache.
                    Some(index) => index,
                    None => self.choose_weighted(endpoints.as_slice(), &capacity_candidates, now),
                }
            }
            RoutingStrategy::MostRemaining => {
                self.choose_most_remaining(endpoints.as_slice(), &capacity_candidates)
            }
            RoutingStrategy::ExpiringSoon => {
                self.choose_expiring_soon(endpoints.as_slice(), &capacity_candidates, now)
            }
            RoutingStrategy::WeightedRoundRobin => {
                self.choose_weighted(endpoints.as_slice(), &capacity_candidates, now)
            }
            RoutingStrategy::LowestLatency => {
                self.choose_lowest_latency(endpoints.as_slice(), &capacity_candidates)
            }
        };

        let endpoint_id = endpoints[chosen].endpoint.id.clone();
        let semaphore = endpoints[chosen].semaphore.clone();

        if matches!(&req.strategy, RoutingStrategy::StickyPriority) {
            if let Some(thread_id) = req.thread_id.as_deref() {
                lock(&self.inner.sticky)
                    .insert(sticky_key(&req.pool_id, thread_id), endpoint_id.clone());
            }
        }

        Some((endpoint_id, semaphore))
    }

    fn choose_weighted(
        &self,
        endpoints: &[EndpointState],
        candidates: &[usize],
        _now_ms: i64,
    ) -> usize {
        let total_weight = candidates.iter().fold(0u64, |total, index| {
            total.saturating_add(endpoints[*index].endpoint.weight.max(1) as u64)
        });
        if total_weight == 0 {
            return candidates[0];
        }
        let slot = self.inner.rr_cursor.fetch_add(1, AtomicOrdering::Relaxed) % total_weight;
        let mut cursor = 0u64;
        for index in candidates {
            cursor = cursor.saturating_add(endpoints[*index].endpoint.weight.max(1) as u64);
            if slot < cursor {
                return *index;
            }
        }
        *candidates.last().expect("candidates is non-empty")
    }

    fn choose_most_remaining(&self, endpoints: &[EndpointState], candidates: &[usize]) -> usize {
        let mut best = candidates[0];
        let mut best_score = endpoints[best].remaining_fraction.unwrap_or(1.0);
        for index in candidates.iter().copied().skip(1) {
            let score = endpoints[index].remaining_fraction.unwrap_or(1.0);
            let ordering = score.total_cmp(&best_score);
            if ordering == Ordering::Greater
                || (ordering == Ordering::Equal
                    && endpoints[index].endpoint.id < endpoints[best].endpoint.id)
            {
                best = index;
                best_score = score;
            }
        }
        best
    }

    fn choose_expiring_soon(
        &self,
        endpoints: &[EndpointState],
        candidates: &[usize],
        now_ms: i64,
    ) -> usize {
        let mut best = candidates[0];
        let mut best_score = expiry_score(&endpoints[best], now_ms);
        for index in candidates.iter().copied().skip(1) {
            let score = expiry_score(&endpoints[index], now_ms);
            if score < best_score
                || (score == best_score
                    && endpoints[index].endpoint.id < endpoints[best].endpoint.id)
            {
                best = index;
                best_score = score;
            }
        }
        best
    }

    fn choose_lowest_latency(&self, endpoints: &[EndpointState], candidates: &[usize]) -> usize {
        let known = candidates
            .iter()
            .copied()
            .filter(|index| endpoints[*index].latency_ema_ms.is_some())
            .collect::<Vec<_>>();
        if known.is_empty() {
            return self.choose_weighted(endpoints, candidates, 0);
        }
        let mut best = known[0];
        let mut best_score = endpoints[best].latency_ema_ms.unwrap_or(f64::INFINITY);
        for index in known.into_iter().skip(1) {
            let score = endpoints[index].latency_ema_ms.unwrap_or(f64::INFINITY);
            if score < best_score
                || (score.total_cmp(&best_score) == Ordering::Equal
                    && endpoints[index].endpoint.id < endpoints[best].endpoint.id)
            {
                best = index;
                best_score = score;
            }
        }
        best
    }

    async fn acquire_inner(
        &self,
        req: PoolAcquireRequest,
        job_id: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        if cancel.is_cancelled() {
            return Err(PoolError::Cancelled);
        }
        let check_breaker = || {
            if self.has_open_ambiguity(|a| {
                a.pool_id == req.pool_id || Some(a.job_id.as_str()) == job_id
            })? {
                Err(PoolError::NoHealthyEndpoint(req.pool_id.clone()))
            } else {
                Ok(())
            }
        };
        check_breaker()?;

        let mut attempts = 0u32;
        loop {
            if cancel.is_cancelled() {
                return Err(PoolError::Cancelled);
            }
            attempts = attempts.saturating_add(1);
            if attempts > MAX_SELECTION_ATTEMPTS {
                return Err(PoolError::NoHealthyEndpoint(req.pool_id.clone()));
            }

            let Some((endpoint_id, semaphore)) = self.select_endpoint(&req) else {
                return Err(PoolError::NoHealthyEndpoint(req.pool_id.clone()));
            };

            let acquired = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(PoolError::Cancelled),
                acquired = Arc::clone(&semaphore).acquire_owned() => acquired
            };
            let permit = match acquired {
                Ok(permit) => permit,
                // Endpoint was removed while this task was queued.
                Err(_) => continue,
            };

            // The endpoint may have cooled down / been disabled while we were
            // waiting for a concurrency slot. Revalidate before handing out a
            // lease, and release the permit immediately on failure.
            let endpoint = {
                let now = now_ms();
                let mut endpoints = lock(&self.inner.endpoints);
                for state in endpoints.iter_mut() {
                    state.refresh(now);
                }
                endpoints
                    .iter()
                    .find(|state| state.endpoint.id.as_str() == endpoint_id.as_str())
                    .filter(|state| state.is_available(&req, now))
                    .map(|state| state.endpoint.clone())
            };

            let Some(endpoint) = endpoint else {
                drop(permit);
                continue;
            };

            // An ambiguous outcome may have arrived while this task waited.
            check_breaker()?;

            let secret = match &self.inner.vault {
                Some(vault) => {
                    let secret = vault
                        .resolve(&endpoint.credential_ref)
                        .await
                        .map_err(|error| PoolError::Credential(error.to_string()))?;
                    check_breaker()?;
                    secret
                }
                None => None,
            };

            return Ok(PoolLease {
                endpoint,
                secret,
                permit,
            });
        }
    }

    /// Inherent mirror of [`PoolRouter::acquire`].
    pub async fn acquire(
        &self,
        req: PoolAcquireRequest,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_inner(req, None, cancel).await
    }

    /// Acquire with an explicit media job correlation id.
    ///
    /// If the job ever reports `EndpointOutcome::Ambiguous`, this method will
    /// refuse to acquire *any* endpoint for that job until `resolve_ambiguous`
    /// is called. That is the zero-retry invariant.
    pub async fn acquire_for_job(
        &self,
        req: PoolAcquireRequest,
        job_id: impl Into<String>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        let job_id = job_id.into();
        self.acquire_inner(req, Some(job_id.as_str()), cancel).await
    }

    pub async fn acquire_with_job(
        &self,
        req: PoolAcquireRequest,
        job_id: impl Into<String>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_for_job(req, job_id, cancel).await
    }
}

fn expiry_score(endpoint: &EndpointState, now_ms: i64) -> i64 {
    endpoint
        .resets_at_ms
        .filter(|resets| *resets > now_ms)
        .unwrap_or(i64::MAX)
}

#[async_trait]
impl PoolRouter for ManagedPoolRouter {
    async fn acquire(
        &self,
        req: PoolAcquireRequest,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_inner(req, None, cancel).await
    }

    fn report(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }
}

impl Default for ManagedPoolRouter {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::Duration;

    use super::*;
    use crate::util::now_ms;
    use crate::{EndpointKind, LlmProtocol, QuotaWindowKind};

    fn token() -> CancellationToken {
        CancellationToken::new()
    }

    fn endpoint(id: &str, pool_id: &str, max_concurrency: u32) -> PoolEndpoint {
        PoolEndpoint {
            id: id.to_string(),
            pool_id: pool_id.to_string(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: format!("https://{id}.invalid"),
            },
            credential_ref: format!("vault:{id}"),
            models: vec!["gpt-4o".to_string()],
            weight: 100,
            max_concurrency,
            enabled: true,
        }
    }

    fn request(pool_id: &str, strategy: RoutingStrategy) -> PoolAcquireRequest {
        PoolAcquireRequest {
            pool_id: pool_id.to_string(),
            model: None,
            thread_id: None,
            require_vision: false,
            strategy,
            exclude_endpoint_ids: HashSet::new(),
        }
    }

    #[tokio::test]
    async fn sticky_priority_pins_thread_to_one_endpoint() {
        let router = ManagedPoolRouter::new(vec![
            endpoint("a", "pool", 8),
            endpoint("b", "pool", 8),
            endpoint("c", "pool", 8),
        ]);

        let mut pinned = None;
        for _ in 0..12 {
            let mut req = request("pool", RoutingStrategy::StickyPriority);
            req.thread_id = Some("thread-42".to_string());
            let lease = router.acquire(req, token()).await.unwrap();
            let id = lease.endpoint.id.clone();
            drop(lease);
            match pinned.clone() {
                Some(previous) => assert_eq!(previous, id, "sticky affinity was broken"),
                None => pinned = Some(id),
            }
        }
    }

    #[tokio::test]
    async fn rate_limited_endpoint_cools_down_and_fails_over() {
        let router =
            ManagedPoolRouter::new(vec![endpoint("a", "pool", 2), endpoint("b", "pool", 2)]);
        router.record_outcome(
            "a",
            EndpointOutcome::RateLimited {
                retry_after_ms: Some(600_000),
            },
        );

        match router.endpoint_status("a").unwrap().health {
            EndpointHealth::RateLimited { until_ms, .. } => {
                assert!(until_ms > now_ms(), "429 cooldown must be in the future");
            }
            other => panic!("expected rate-limited health, got {other:?}"),
        }

        let lease = router
            .acquire(
                request("pool", RoutingStrategy::WeightedRoundRobin),
                token(),
            )
            .await
            .unwrap();
        assert_eq!(lease.endpoint.id, "b");
        drop(lease);

        router.record_outcome(
            "b",
            EndpointOutcome::RateLimited {
                retry_after_ms: Some(600_000),
            },
        );
        let error = router
            .acquire(
                request("pool", RoutingStrategy::WeightedRoundRobin),
                token(),
            )
            .await
            .err()
            .expect("all endpoints are cooling down");
        assert!(matches!(error, PoolError::NoHealthyEndpoint(_)));
    }

    #[tokio::test]
    async fn semaphore_blocks_over_limit_and_drop_releases_permit() {
        let router = ManagedPoolRouter::new(vec![endpoint("only", "pool", 1)]);
        let first = router
            .acquire(
                request("pool", RoutingStrategy::WeightedRoundRobin),
                token(),
            )
            .await
            .unwrap();
        assert_eq!(router.endpoint_status("only").unwrap().in_flight, 1);

        // No permit is available, so this acquisition must stay pending.
        let blocked = tokio::time::timeout(
            Duration::from_millis(80),
            router.acquire(
                request("pool", RoutingStrategy::WeightedRoundRobin),
                token(),
            ),
        )
        .await;
        assert!(blocked.is_err(), "semaphore concurrency limit was bypassed");

        drop(first);
        assert_eq!(router.endpoint_status("only").unwrap().in_flight, 0);

        let second = tokio::time::timeout(
            Duration::from_secs(2),
            router.acquire(
                request("pool", RoutingStrategy::WeightedRoundRobin),
                token(),
            ),
        )
        .await
        .expect("dropped lease must release the semaphore permit")
        .unwrap();
        assert_eq!(second.endpoint.id, "only");
    }

    #[tokio::test]
    async fn durable_ambiguity_survives_restart_until_ceo_resolution() {
        let path = std::env::temp_dir().join(format!(
            "meridian-media-{}-{}.db",
            std::process::id(),
            now_ms()
        ));
        let config = os_db::DbConfig::file(&path);
        let db = OsDb::open(&config).unwrap();
        let endpoints = || {
            [
                endpoint("a", "media", 2),
                endpoint("b", "media", 2),
                endpoint("c", "alternate", 2),
            ]
        };
        let ambiguous = |job: &str| EndpointOutcome::Ambiguous {
            job_id: job.into(),
            detail: "lost upstream acknowledgement".into(),
        };
        let req = |pool| request(pool, RoutingStrategy::WeightedRoundRobin);
        db.with_conn(|conn| {
            conn.execute_batch("INSERT INTO workspaces (id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
                VALUES ('project','video','D:/project','Project',1,1);
                INSERT INTO threads (id,workspace_id,studio_id,role_id,title,track_json,status,created_at_ms,updated_at_ms)
                VALUES ('film','project','video','director','Film','{}','active',1,1);
                INSERT INTO telemetry_media_jobs (job_id,workspace_id,studio_id,thread_id,deliverable_id,pack,operation,pool_id,endpoint_id,driver_id,status,created_at_ms)
                VALUES ('job','project','video','film','cut','render','export','media','a','renderer','running',1);")?;
            Ok(())
        }).unwrap();
        let router = ManagedPoolRouter::with_db(endpoints(), db.clone()).unwrap();
        router.report("a", ambiguous("job"));
        let inbox = db.pending_attention("video").unwrap();
        assert_eq!(inbox.len(), 1);
        let item = &inbox[0];
        assert_eq!(
            (&*item.kind, &*item.workspace_id, &*item.thread_id),
            ("ambiguous_alert", "project", "film")
        );
        assert!(item.payload_json.contains("lost upstream acknowledgement"));
        assert_eq!(db.media_job("job").unwrap().unwrap().status, "ambiguous");
        assert_eq!(
            db.media_job("job")
                .unwrap()
                .unwrap()
                .deliverable_id
                .as_deref(),
            Some("cut")
        );
        drop((router, db));

        let db = OsDb::open(&config).unwrap();
        let restarted = ManagedPoolRouter::with_db(endpoints(), db.clone()).unwrap();
        assert_eq!(restarted.drain_ambiguous_alerts()[0].alert_id, item.id);
        restarted.report("a", EndpointOutcome::Ok { latency_ms: 1 });
        assert!(matches!(
            restarted.endpoint_health("a"),
            Some(EndpointHealth::Ambiguous { .. })
        ));
        let mut failover = req("media");
        failover.exclude_endpoint_ids.insert("a".into());
        assert!(restarted.acquire(failover, token()).await.is_err());
        assert!(
            restarted
                .acquire_for_job(req("alternate"), "job", token())
                .await
                .is_err()
        );
        assert!(db.resolve_attention(&item.id, 1234).unwrap());
        assert!(
            restarted
                .acquire_for_job(req("media"), "job", token())
                .await
                .is_ok()
        );
        assert!(matches!(
            restarted.endpoint_health("a"),
            Some(EndpointHealth::Healthy)
        ));
        assert_eq!(db.media_job("job").unwrap().unwrap().status, "resolved");

        restarted.report("b", ambiguous("untracked-job"));
        assert_eq!(db.pending_attention("video").unwrap().len(), 1);
        assert!(restarted.resolve_ambiguous("untracked-job"));
        assert!(db.pending_attention("video").unwrap().is_empty());
        assert_eq!(
            db.media_job("untracked-job").unwrap().unwrap().status,
            "resolved"
        );
        drop(restarted);
        let clean = ManagedPoolRouter::with_db(endpoints(), db).unwrap();
        assert!(clean.ambiguous_alerts().is_empty());
        assert!(clean.acquire(req("media"), token()).await.is_ok());
        drop(clean);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn failed_inbox_insert_rolls_back_ledger_and_keeps_local_breaker_latched() {
        let db = OsDb::open_in_memory().unwrap();
        let router = ManagedPoolRouter::with_db([endpoint("a", "media", 1)], db.clone()).unwrap();
        db.with_conn(|conn| {
            Ok(conn.execute_batch(
                "CREATE TRIGGER reject_alert BEFORE INSERT ON attention_queue
            BEGIN SELECT RAISE(ABORT, 'inbox unavailable'); END;",
            )?)
        })
        .unwrap();
        assert!(
            router
                .try_record_outcome(
                    "a",
                    EndpointOutcome::Ambiguous {
                        job_id: "j".into(),
                        detail: "lost ack".into()
                    }
                )
                .is_err()
        );
        assert!(router.is_job_fail_closed("j"));
        assert!(db.media_job("j").unwrap().is_none());
        assert!(db.pending_attention("video").unwrap().is_empty());
        db.with_conn(|conn| Ok(conn.execute_batch("DROP TRIGGER reject_alert")?))
            .unwrap();
        assert!(router.is_job_fail_closed("j"));
        assert_eq!(db.pending_attention("video").unwrap().len(), 1);
        assert_eq!(db.media_job("j").unwrap().unwrap().status, "ambiguous");
    }

    #[tokio::test]
    async fn ambiguous_is_fail_closed_with_zero_cross_endpoint_retry() {
        let router = ManagedPoolRouter::new(vec![
            endpoint("media-a", "media", 4),
            endpoint("media-b", "media", 4),
        ]);

        router.record_outcome(
            "media-a",
            EndpointOutcome::Ambiguous {
                job_id: "job-1".to_string(),
                detail: "upstream accepted the job but the response was lost".to_string(),
            },
        );

        let alerts = router.ambiguous_alerts();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].job_id, "job-1");
        assert_eq!(alerts[0].endpoint_id, "media-a");
        assert!(!alerts[0].resolved);
        assert!(router.is_job_fail_closed("job-1"));
        assert!(router.is_pool_fail_closed("media"));
        assert!(matches!(
            router.endpoint_status("media-a").unwrap().health,
            EndpointHealth::Ambiguous { .. }
        ));
        // The other endpoint is nominally healthy, but the ambiguous job must
        // not silently fail over to it.
        assert_eq!(
            router.available_endpoint_ids("media"),
            vec!["media-b".to_string()]
        );

        let error = router
            .acquire_for_job(
                request("media", RoutingStrategy::WeightedRoundRobin),
                "job-1",
                token(),
            )
            .await
            .err()
            .expect("ambiguous job must be fail-closed");
        assert!(matches!(error, PoolError::NoHealthyEndpoint(_)));

        // Even an ordinary acquire cannot bypass the pool-level breaker.
        assert!(
            router
                .acquire(
                    request("media", RoutingStrategy::WeightedRoundRobin),
                    token()
                )
                .await
                .is_err()
        );

        assert!(router.resolve_ambiguous("job-1"));
        assert!(!router.is_job_fail_closed("job-1"));
        assert!(!router.is_pool_fail_closed("media"));
        assert!(router.ambiguous_alerts()[0].resolved);

        let lease = router
            .acquire_for_job(
                request("media", RoutingStrategy::WeightedRoundRobin),
                "job-1",
                token(),
            )
            .await
            .unwrap();
        assert!(lease.endpoint.id == "media-a" || lease.endpoint.id == "media-b");
    }

    #[tokio::test]
    async fn draining_alert_events_does_not_reopen_the_breaker() {
        let router = ManagedPoolRouter::new(vec![
            endpoint("media-a", "media", 4),
            endpoint("media-b", "media", 4),
        ]);
        router.record_outcome(
            "media-a",
            EndpointOutcome::Ambiguous {
                job_id: "job-drain".to_string(),
                detail: "lost ack".to_string(),
            },
        );
        let drained = router.drain_ambiguous_alerts();
        assert_eq!(drained.len(), 1);
        assert!(router.ambiguous_alerts().is_empty());
        assert!(router.is_job_fail_closed("job-drain"));
        assert!(router.is_pool_fail_closed("media"));
        assert!(
            router
                .acquire_for_job(
                    request("media", RoutingStrategy::WeightedRoundRobin),
                    "job-drain",
                    token(),
                )
                .await
                .is_err()
        );
        assert!(router.resolve_ambiguous("job-drain"));
        assert!(!router.is_job_fail_closed("job-drain"));
    }

    #[tokio::test]
    async fn all_five_routing_strategies_choose_the_expected_endpoint() {
        // StickyPriority is covered by its own test.

        let remaining = ManagedPoolRouter::new(vec![endpoint("a", "p", 4), endpoint("b", "p", 4)]);
        remaining.record_quota_snapshot(
            "a",
            0.10,
            Some(now_ms() + 60_000),
            QuotaWindowKind::FiveHour,
        );
        remaining.record_quota_snapshot(
            "b",
            0.90,
            Some(now_ms() + 60_000),
            QuotaWindowKind::Weekly,
        );
        let lease = remaining
            .acquire(request("p", RoutingStrategy::MostRemaining), token())
            .await
            .unwrap();
        assert_eq!(lease.endpoint.id, "b");
        drop(lease);

        let expiring = ManagedPoolRouter::new(vec![endpoint("a", "p", 4), endpoint("b", "p", 4)]);
        expiring.record_quota_snapshot(
            "a",
            0.50,
            Some(now_ms() + 1_000),
            QuotaWindowKind::FiveHour,
        );
        expiring.record_quota_snapshot(
            "b",
            0.50,
            Some(now_ms() + 10_000),
            QuotaWindowKind::FiveHour,
        );
        let lease = expiring
            .acquire(request("p", RoutingStrategy::ExpiringSoon), token())
            .await
            .unwrap();
        assert_eq!(lease.endpoint.id, "a");
        drop(lease);

        let latency = ManagedPoolRouter::new(vec![endpoint("a", "p", 4), endpoint("b", "p", 4)]);
        latency.record_outcome("a", EndpointOutcome::Ok { latency_ms: 30 });
        latency.record_outcome("b", EndpointOutcome::Ok { latency_ms: 900 });
        let lease = latency
            .acquire(request("p", RoutingStrategy::LowestLatency), token())
            .await
            .unwrap();
        assert_eq!(lease.endpoint.id, "a");
        drop(lease);

        let weighted = ManagedPoolRouter::new(vec![
            PoolEndpoint {
                weight: 1,
                ..endpoint("a", "p", 4)
            },
            PoolEndpoint {
                weight: 3,
                ..endpoint("b", "p", 4)
            },
        ]);
        let mut ids = Vec::new();
        for _ in 0..4 {
            let lease = weighted
                .acquire(request("p", RoutingStrategy::WeightedRoundRobin), token())
                .await
                .unwrap();
            ids.push(lease.endpoint.id.clone());
        }
        assert_eq!(
            ids,
            vec![
                "a".to_string(),
                "b".to_string(),
                "b".to_string(),
                "b".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn auth_invalid_disables_until_explicit_reauth() {
        let router = ManagedPoolRouter::new(vec![endpoint("a", "p", 2)]);
        router.record_outcome(
            "a",
            EndpointOutcome::AuthInvalid {
                reason: "401".to_string(),
            },
        );
        assert!(
            router
                .acquire(request("p", RoutingStrategy::WeightedRoundRobin), token())
                .await
                .is_err()
        );
        assert!(router.mark_reauth("a"));
        let lease = router
            .acquire(request("p", RoutingStrategy::WeightedRoundRobin), token())
            .await
            .unwrap();
        assert_eq!(lease.endpoint.id, "a");
    }

    #[tokio::test]
    async fn cancellation_while_waiting_returns_cancelled() {
        let router = ManagedPoolRouter::new(vec![endpoint("only", "pool", 1)]);
        let first = router
            .acquire(
                request("pool", RoutingStrategy::WeightedRoundRobin),
                token(),
            )
            .await
            .unwrap();
        let cancel = CancellationToken::new();
        let cancel_for_task = cancel.clone();
        let router_for_task = router.clone();
        let waiting = tokio::spawn(async move {
            router_for_task
                .acquire(
                    request("pool", RoutingStrategy::WeightedRoundRobin),
                    cancel_for_task,
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .expect("cancelled waiter must finish")
            .expect("waiter task must not panic");
        assert!(matches!(result, Err(PoolError::Cancelled)));
        drop(first);
    }
}

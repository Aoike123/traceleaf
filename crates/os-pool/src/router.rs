//! In-process direct-connect endpoint selector.
//!
//! There is intentionally no local reverse proxy here. The router only chooses
//! an endpoint, holds a per-endpoint concurrency permit, and records health
//! transitions reported by the caller.

mod outcomes;
mod selection;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use os_core::CredentialVault;
use os_db::OsDb;
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

use crate::{
    EndpointKind, EndpointKindFilter, PoolAcquireRequest, PoolEndpoint, PoolEndpointStore,
    PoolError, QuotaWindowKind, RoutingStrategy,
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
const MAX_RESIZE_SPINS: u32 = 1024;
const MAX_STICKY_ENTRIES: usize = 4096;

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
    /// Permits held by acquisitions, including reservations while a lower limit takes effect.
    pub in_flight: u32,
}

struct EndpointState {
    endpoint: PoolEndpoint,
    semaphore: Arc<Semaphore>,
    semaphore_capacity: u32,
    permits_per_acquire: watch::Sender<u32>,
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
        let permits = endpoint.max_concurrency.max(1);
        Self {
            endpoint,
            semaphore: Arc::new(Semaphore::new(permits as usize)),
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

    fn update_endpoint(&mut self, endpoint: PoolEndpoint) {
        let limit = endpoint.max_concurrency.max(1);
        if limit < self.semaphore_capacity {
            let surplus = self.semaphore_capacity - limit;
            self.semaphore_capacity -= self.semaphore.forget_permits(surplus as usize) as u32;
        } else if limit > self.semaphore_capacity {
            self.semaphore
                .add_permits((limit - self.semaphore_capacity) as usize);
            self.semaphore_capacity = limit;
        }
        self.endpoint = endpoint;

        // The next acquisition retires any surplus that is still in use.
        let required = self.semaphore_capacity - limit + 1;
        self.permits_per_acquire.send_if_modified(|current| {
            let changed = *current != required;
            *current = required;
            changed
        });
    }

    fn accept_permit(&mut self, mut permit: OwnedSemaphorePermit) -> Option<OwnedSemaphorePermit> {
        let required = *self.permits_per_acquire.borrow() as usize;
        if permit.num_permits() < required {
            return None;
        }
        if required > 1 {
            let surplus = required - 1;
            permit
                .split(surplus)
                .expect("surplus was reserved")
                .forget();
            self.semaphore_capacity -= surplus as u32;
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

    fn refresh(&mut self, now_ms: i64) {
        let expiry = match &self.health {
            EndpointHealth::RateLimited { until_ms, .. } => Some((*until_ms, false)),
            EndpointHealth::ServerError { until_ms, .. } => Some((*until_ms, false)),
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

    fn is_pool_available(&self, pool_id: &str, now_ms: i64) -> bool {
        self.endpoint.enabled
            && self.endpoint.pool_id == pool_id
            && self.health.is_available_at(now_ms)
    }

    fn is_available(&self, req: &PoolAcquireRequest, now_ms: i64) -> bool {
        self.is_pool_available(&req.pool_id, now_ms)
            && req.required_kind.is_none_or(|required| {
                required
                    == match &self.endpoint.endpoint_kind {
                        EndpointKind::LlmApi { .. } => EndpointKindFilter::LlmApi,
                        EndpointKind::CliDriver { .. } | EndpointKind::CliOAuth { .. } => {
                            EndpointKindFilter::Cli
                        }
                        EndpointKind::MediaDriver { .. } => EndpointKindFilter::MediaDriver,
                    }
            })
            && !req.exclude_endpoint_ids.contains(&self.endpoint.id)
            && model_matches(&self.endpoint, req.model.as_deref())
            && (!req.require_vision || supports_vision(&self.endpoint))
    }

    fn status(&self, alert: Option<&AmbiguousAlert>) -> EndpointStatus {
        let available = self.semaphore.available_permits() as u32;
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
            quota_window: self.quota_window.clone(),
            in_flight: self.semaphore_capacity.saturating_sub(available),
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
    strategies: Mutex<PoolStrategies>,
    rr_cursor: AtomicU64,
    vault: Option<Arc<dyn CredentialVault>>,
}

static ALERT_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct PoolStrategies {
    db: Option<OsDb>,
    by_pool: HashMap<String, RoutingStrategy>,
}

#[derive(Clone)]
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
        let missing: Vec<_> = self
            .records
            .iter()
            .filter(|r| !r.alert.resolved)
            .filter(|r| open.remove(&r.alert.alert_id).is_none())
            .map(|r| r.alert.alert_id.as_str())
            .collect();
        // Only an explicit resolution can reopen a job, even if its inbox row disappears.
        let resolved = pool_db::resolution_times(db, &missing)?;
        for record in self.records.iter_mut().filter(|r| !r.alert.resolved) {
            if let Some(&at) = resolved.get(&record.alert.alert_id) {
                record.alert.resolved = true;
                record.alert.resolved_at_ms = at;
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
            let resolved: HashSet<_> = ids.into_iter().collect();
            return Ok(!self.open().any(|a| resolved.contains(&a.alert_id)));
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

    /// Restore breakers and pool strategies. On first attachment, existing
    /// database settings take precedence over any in-memory settings.
    pub fn attach_db(&self, db: OsDb) -> Result<(), PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        pool_db::initialize_ambiguities(&db)?;
        let mut restored = MediaBreakers {
            db: Some(db.clone()),
            records: breakers.records.clone(),
        };
        for record in &mut restored.records {
            record.needs_save = !record.alert.resolved;
        }
        restored.refresh()?;

        let mut strategies = lock(&self.inner.strategies);
        let by_pool = if strategies.db.is_none() && !strategies.by_pool.is_empty() {
            PoolEndpointStore::seed_pool_strategies(&db, &strategies.by_pool)?
        } else {
            PoolEndpointStore::load_pool_strategies(&db)?
        };
        *strategies = PoolStrategies {
            db: Some(db),
            by_pool,
        };
        *breakers = restored;
        Ok(())
    }

    /// Publish the strategy to router clones after its database write succeeds.
    pub fn set_pool_strategy(
        &self,
        pool_id: &str,
        strategy: RoutingStrategy,
    ) -> Result<(), PoolError> {
        let mut strategies = lock(&self.inner.strategies);
        if let Some(db) = &strategies.db {
            PoolEndpointStore::set_pool_strategy(db, pool_id, strategy)?;
        }
        strategies.by_pool.insert(pool_id.to_owned(), strategy);
        Ok(())
    }

    /// Returns only explicitly configured pools.
    pub fn list_pool_strategies(&self) -> HashMap<String, RoutingStrategy> {
        lock(&self.inner.strategies).by_pool.clone()
    }

    fn configured_strategy(&self, pool_id: &str) -> Option<RoutingStrategy> {
        lock(&self.inner.strategies).by_pool.get(pool_id).copied()
    }

    /// Unconfigured pools default to sticky thread affinity.
    pub fn effective_strategy(&self, pool_id: &str) -> RoutingStrategy {
        self.configured_strategy(pool_id).unwrap_or_default()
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
        // Keep the first registration and its routing order in expected O(n).
        let mut seen = HashSet::new();
        let endpoints = endpoints
            .into_iter()
            .filter(|endpoint| seen.insert(endpoint.id.clone()))
            .map(EndpointState::new)
            .collect();
        Self {
            inner: Arc::new(PoolInner {
                endpoints: Mutex::new(endpoints),
                sticky: Mutex::new(HashMap::new()),
                ambiguities: Mutex::default(),
                strategies: Mutex::default(),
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

    /// Insert or update an endpoint while preserving its health and active leases.
    pub fn upsert_endpoint(&self, endpoint: PoolEndpoint) {
        let mut endpoints = lock(&self.inner.endpoints);
        if let Some(state) = endpoints
            .iter_mut()
            .find(|state| state.endpoint.id == endpoint.id)
        {
            state.update_endpoint(endpoint);
        } else {
            endpoints.push(EndpointState::new(endpoint));
        }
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

    pub fn endpoint_status(&self, endpoint_id: &str) -> Result<Option<EndpointStatus>, PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        let now = now_ms();
        let mut endpoints = lock(&self.inner.endpoints);
        for state in endpoints.iter_mut() {
            state.refresh(now);
        }
        Ok(endpoints
            .iter()
            .find(|state| state.endpoint.id == endpoint_id)
            .map(|s| s.status(breakers.open().rev().find(|a| a.endpoint_id == endpoint_id))))
    }

    pub fn endpoint_health(&self, endpoint_id: &str) -> Result<Option<EndpointHealth>, PoolError> {
        Ok(self
            .endpoint_status(endpoint_id)?
            .map(|status| status.health))
    }

    /// Snapshot all endpoints in routing order. Index open alerts under the breaker lock before releasing either lock.
    pub fn statuses(&self) -> Result<Vec<EndpointStatus>, PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        let now = now_ms();
        let mut endpoints = lock(&self.inner.endpoints);
        for state in endpoints.iter_mut() {
            state.refresh(now);
        }
        // Insertion order makes the last open record win, as in endpoint_status.
        let latest: HashMap<_, _> = breakers
            .open()
            .map(|a| (a.endpoint_id.as_str(), a))
            .collect();
        Ok(endpoints
            .iter()
            .map(|s| s.status(latest.get(s.endpoint.id.as_str()).copied()))
            .collect())
    }

    /// Endpoints currently eligible for the pool, ignoring capacity pressure.
    pub fn available_endpoint_ids(&self, pool_id: &str) -> Result<Vec<String>, PoolError> {
        let now = now_ms();
        Ok(self
            .statuses()?
            .into_iter()
            .filter(|s| {
                s.endpoint.pool_id == pool_id && s.endpoint.enabled && s.health.is_available_at(now)
            })
            .map(|s| s.endpoint.id)
            .collect())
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

    /// Evicts any sticky endpoint affinity entries recorded for `thread_id`.
    pub fn evict_thread_sticky(&self, thread_id: &str) {
        let suffix = format!("\u{1f}{thread_id}");
        let mut sticky = lock(&self.inner.sticky);
        sticky.retain(|key, _| !key.ends_with(&suffix));
    }

    /// Returns whether any pool currently holds a sticky affinity entry for `thread_id`.
    pub fn has_sticky_for_thread(&self, thread_id: &str) -> bool {
        let suffix = format!("\u{1f}{thread_id}");
        let sticky = lock(&self.inner.sticky);
        sticky.keys().any(|key| key.ends_with(&suffix))
    }

    pub fn ambiguous_alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        Ok(breakers
            .records
            .iter()
            .filter(|r| !r.drained)
            .map(|r| r.alert.clone())
            .collect())
    }

    pub fn alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        self.ambiguous_alerts()
    }

    /// Consume the events while retaining every unresolved breaker.
    pub fn drain_ambiguous_alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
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
        Ok(events)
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
}

impl Default for ManagedPoolRouter {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

#[cfg(test)]
mod tests;

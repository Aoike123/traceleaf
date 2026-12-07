//! In-process direct-connect endpoint selector.
//!
//! There is intentionally no local reverse proxy here. The router only chooses
//! an endpoint, holds a per-endpoint concurrency permit, and records health
//! transitions reported by the caller.

mod breakers;
mod endpoint_state;
mod health;
mod outcomes;
mod selection;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use os_core::CredentialVault;
use os_db::OsDb;

use self::breakers::{MediaBreakers, TrackedAlert};
use self::endpoint_state::EndpointState;
use self::health::exponential_delay_ms;
use crate::util::{clamp_fraction, lock, now_ms, saturating_add_ms};
use crate::{
    PoolEndpoint, PoolEndpointStore, PoolError, QuotaWindowKind, RoutingStrategy, pool_db,
};

pub use self::health::{AmbiguousAlert, EndpointHealth, EndpointStatus};

const DEFAULT_QUOTA_PAUSE_MS: u64 = 5 * 60 * 60 * 1_000;
const RATE_LIMIT_BASE_MS: u64 = 500;
const RATE_LIMIT_CAP_MS: u64 = 60_000;
const SERVER_ERROR_BASE_MS: u64 = 250;
const SERVER_ERROR_CAP_MS: u64 = 30_000;
const MAX_SELECTION_ATTEMPTS: u32 = 64;
const MAX_RESIZE_SPINS: u32 = 1024;
const MAX_STICKY_ENTRIES: usize = 4096;

static ALERT_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct PoolStrategies {
    db: Option<OsDb>,
    by_pool: HashMap<String, RoutingStrategy>,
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

/// Unified router over API / CLI OAuth / media-driver endpoints.
#[derive(Clone)]
pub struct ManagedPoolRouter {
    inner: Arc<PoolInner>,
}

impl fmt::Debug for ManagedPoolRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedPoolRouter")
            .field("endpoint_count", &lock(&self.inner.endpoints).len())
            .field("sticky_count", &lock(&self.inner.sticky).len())
            .field("rr_cursor", &self.inner.rr_cursor.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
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

    /// Restore breakers and pool strategies. On first attachment, existing
    /// database settings take precedence over any in-memory settings.
    pub fn attach_db(&self, db: OsDb) -> Result<(), PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        pool_db::initialize_ambiguities(&db)?;
        let mut records = breakers.records().to_vec();
        for record in &mut records {
            record.needs_save = !record.alert.resolved;
        }
        let mut restored = MediaBreakers::with_db(db.clone(), records);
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
        state.quota_window = Some(window);
        if fraction <= 0.0 {
            let until_ms =
                resets_at_ms.unwrap_or_else(|| saturating_add_ms(now, DEFAULT_QUOTA_PAUSE_MS));
            if !terminal {
                state.health = EndpointHealth::QuotaExhausted { until_ms, window };
            }
            state.resets_at_ms = Some(until_ms);
        } else if !terminal && matches!(&state.health, EndpointHealth::QuotaExhausted { .. }) {
            let expired = resets_at_ms.is_none_or(|resets| now >= resets);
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
        let mut sticky = lock(&self.inner.sticky);
        sticky.retain(|key, _| !key_matches_thread(key, thread_id));
    }

    /// Returns whether any pool currently holds a sticky affinity entry for `thread_id`.
    pub fn has_sticky_for_thread(&self, thread_id: &str) -> bool {
        let sticky = lock(&self.inner.sticky);
        sticky.keys().any(|key| key_matches_thread(key, thread_id))
    }

    pub fn ambiguous_alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        Ok(breakers.alerts())
    }

    pub fn alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        self.ambiguous_alerts()
    }

    /// Consume the events while retaining every unresolved breaker.
    pub fn drain_ambiguous_alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        Ok(breakers.drain_alerts())
    }

    /// Most recent breaker persistence error observed by [`Self::record_outcome`]
    /// or breaker refresh, cleared once a subsequent refresh succeeds.
    pub fn last_persist_error(&self) -> Option<String> {
        lock(&self.inner.ambiguities)
            .last_persist_error()
            .map(str::to_owned)
    }

    fn has_open_ambiguity(
        &self,
        matches: impl Fn(&AmbiguousAlert) -> bool,
    ) -> Result<bool, PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        Ok(breakers.open().any(matches))
    }

    pub(super) fn open_ambiguous_pools(&self) -> Result<HashSet<String>, PoolError> {
        let mut breakers = lock(&self.inner.ambiguities);
        breakers.refresh()?;
        Ok(breakers.open().map(|a| a.pool_id.clone()).collect())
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

fn sticky_key(pool_id: &str, thread_id: &str) -> String {
    format!("{pool_id}\u{1f}{thread_id}")
}

fn key_matches_thread(key: &str, thread_id: &str) -> bool {
    key.strip_suffix(thread_id)
        .is_some_and(|prefix| prefix.ends_with('\u{1f}'))
}

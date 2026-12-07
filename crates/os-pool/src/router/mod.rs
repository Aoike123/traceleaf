// Rust guideline compliant 2026-10-09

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

use self::breakers::{MediaBreakers, TrackedAlert, execute_breaker_refresh};
use self::endpoint_state::EndpointState;
use self::health::exponential_delay_ms;
use crate::util::{clamp_fraction, lock, now_ms, saturating_add_ms};
use crate::{
    DEFAULT_SUBMIT_LEASE_TTL_MS, DispatchIntent, DispatchIntentOptions, DispatchLeaseMeta,
    DispatchLedgerEntry, DispatchSlotDecision, EndpointOutcome, PoolEndpoint, PoolEndpointStore,
    PoolError, QuotaWindowKind, RoutingStrategy, pool_db,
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

#[derive(Default)]
pub(super) struct OutcomeFence {
    pub last_cooldown: Option<(u64, u64)>,
}

struct PoolInner {
    endpoints: Mutex<Vec<EndpointState>>,
    /// (pool_id, thread_id) -> endpoint_id
    sticky: Mutex<HashMap<String, String>>,
    ambiguities: Mutex<MediaBreakers>,
    ambiguities_db_gate: tokio::sync::Mutex<()>,
    strategies: Mutex<PoolStrategies>,
    dispatches: Mutex<HashMap<String, DispatchLedgerEntry>>,
    outcome_fences: Mutex<HashMap<String, OutcomeFence>>,
    attempt_seq: AtomicU64,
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
                ambiguities_db_gate: tokio::sync::Mutex::new(()),
                strategies: Mutex::default(),
                dispatches: Mutex::default(),
                outcome_fences: Mutex::default(),
                attempt_seq: AtomicU64::new(0),
                rr_cursor: AtomicU64::new(0),
                vault,
            }),
        }
    }

    pub(super) fn attached_db(&self) -> Option<OsDb> {
        lock(&self.inner.strategies).db.clone()
    }

    pub(super) fn refresh_breakers_sync(&self) -> Result<(), PoolError> {
        let snapshot = lock(&self.inner.ambiguities).snapshot_refresh();
        let Some(db) = snapshot.db else {
            lock(&self.inner.ambiguities).clear_persist_error();
            return Ok(());
        };
        let result = execute_breaker_refresh(&db, &snapshot.to_save, &snapshot.open_ids);
        lock(&self.inner.ambiguities).apply_refresh_result(result)
    }

    pub(super) async fn refresh_breakers_async(&self) -> Result<(), PoolError> {
        let _gate = self.inner.ambiguities_db_gate.lock().await;
        let snapshot = lock(&self.inner.ambiguities).snapshot_refresh();
        let Some(db) = snapshot.db else {
            lock(&self.inner.ambiguities).clear_persist_error();
            return Ok(());
        };
        let to_save = snapshot.to_save;
        let open_ids = snapshot.open_ids;
        let result =
            tokio::task::spawn_blocking(move || execute_breaker_refresh(&db, &to_save, &open_ids))
                .await
                .map_err(|err| PoolError::Storage(err.to_string()))?;
        lock(&self.inner.ambiguities).apply_refresh_result(result)
    }

    /// Restore breakers and pool strategies. On first attachment, existing
    /// database settings take precedence over any in-memory settings.
    pub fn attach_db(&self, db: OsDb) -> Result<(), PoolError> {
        self.refresh_breakers_sync()?;
        pool_db::initialize_ambiguities(&db)?;
        let mut records = lock(&self.inner.ambiguities).records().to_vec();
        for record in &mut records {
            record.needs_save = !record.alert.resolved;
        }
        let mut restored = MediaBreakers::with_db(db.clone(), records);
        let snapshot = restored.snapshot_refresh();
        let refresh_res = execute_breaker_refresh(&db, &snapshot.to_save, &snapshot.open_ids);
        restored.apply_refresh_result(refresh_res)?;

        let (had_db, existing_strategies) = {
            let strategies = lock(&self.inner.strategies);
            (strategies.db.is_some(), strategies.by_pool.clone())
        };
        let by_pool = if !had_db && !existing_strategies.is_empty() {
            PoolEndpointStore::seed_pool_strategies(&db, &existing_strategies)?
        } else {
            PoolEndpointStore::load_pool_strategies(&db)?
        };
        {
            let mut strategies = lock(&self.inner.strategies);
            *strategies = PoolStrategies {
                db: Some(db),
                by_pool,
            };
        }
        *lock(&self.inner.ambiguities) = restored;
        Ok(())
    }

    /// Publish the strategy to router clones after its database write succeeds.
    pub fn set_pool_strategy(
        &self,
        pool_id: &str,
        strategy: RoutingStrategy,
    ) -> Result<(), PoolError> {
        let db = self.attached_db();
        if let Some(db) = db {
            PoolEndpointStore::set_pool_strategy(&db, pool_id, strategy)?;
        }
        lock(&self.inner.strategies)
            .by_pool
            .insert(pool_id.to_owned(), strategy);
        Ok(())
    }

    /// Async variant of [`Self::set_pool_strategy`] that offloads SQLite writes onto `spawn_blocking`.
    pub async fn set_pool_strategy_async(
        &self,
        pool_id: &str,
        strategy: RoutingStrategy,
    ) -> Result<(), PoolError> {
        if let Some(db) = self.attached_db() {
            let pid = pool_id.to_owned();
            tokio::task::spawn_blocking(move || {
                PoolEndpointStore::set_pool_strategy(&db, &pid, strategy)
            })
            .await
            .map_err(|err| PoolError::Storage(err.to_string()))??;
        }
        lock(&self.inner.strategies)
            .by_pool
            .insert(pool_id.to_owned(), strategy);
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

    /// Returns the current monotonic configuration generation for `endpoint_id`, if registered.
    pub fn endpoint_generation(&self, endpoint_id: &str) -> Option<u64> {
        lock(&self.inner.endpoints)
            .iter()
            .find(|state| state.endpoint.id == endpoint_id)
            .map(|state| state.generation)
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
                if state.endpoint.enabled != enabled {
                    state.endpoint.enabled = enabled;
                    state.generation = state.generation.saturating_add(1);
                }
                true
            }
            None => false,
        }
    }

    pub fn endpoint_status(&self, endpoint_id: &str) -> Result<Option<EndpointStatus>, PoolError> {
        self.refresh_breakers_sync()?;
        Ok(self.endpoint_status_snapshot(endpoint_id))
    }

    /// Async variant of [`Self::endpoint_status`] that runs breaker SQLite queries via `spawn_blocking`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
    pub async fn endpoint_status_async(
        &self,
        endpoint_id: &str,
    ) -> Result<Option<EndpointStatus>, PoolError> {
        self.refresh_breakers_async().await?;
        Ok(self.endpoint_status_snapshot(endpoint_id))
    }

    fn endpoint_status_snapshot(&self, endpoint_id: &str) -> Option<EndpointStatus> {
        let breakers = lock(&self.inner.ambiguities);
        let alert = breakers
            .open()
            .rev()
            .find(|a| a.endpoint_id == endpoint_id)
            .cloned();
        drop(breakers);
        let now = now_ms();
        let mut endpoints = lock(&self.inner.endpoints);
        for state in endpoints.iter_mut() {
            state.refresh(now);
        }
        endpoints
            .iter()
            .find(|state| state.endpoint.id == endpoint_id)
            .map(|s| s.status(alert.as_ref()))
    }

    pub fn endpoint_health(&self, endpoint_id: &str) -> Result<Option<EndpointHealth>, PoolError> {
        Ok(self
            .endpoint_status(endpoint_id)?
            .map(|status| status.health))
    }

    /// Async variant of [`Self::endpoint_health`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
    pub async fn endpoint_health_async(
        &self,
        endpoint_id: &str,
    ) -> Result<Option<EndpointHealth>, PoolError> {
        Ok(self
            .endpoint_status_async(endpoint_id)
            .await?
            .map(|status| status.health))
    }

    /// Snapshot all endpoints in routing order. Index open alerts under the breaker lock before releasing either lock.
    pub fn statuses(&self) -> Result<Vec<EndpointStatus>, PoolError> {
        self.refresh_breakers_sync()?;
        Ok(self.statuses_snapshot())
    }

    /// Async snapshot of all endpoints that offloads SQLite breaker refresh onto `spawn_blocking`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
    pub async fn statuses_async(&self) -> Result<Vec<EndpointStatus>, PoolError> {
        self.refresh_breakers_async().await?;
        Ok(self.statuses_snapshot())
    }

    fn statuses_snapshot(&self) -> Vec<EndpointStatus> {
        let latest: HashMap<String, AmbiguousAlert> = {
            let breakers = lock(&self.inner.ambiguities);
            breakers
                .open()
                .map(|a| (a.endpoint_id.clone(), a.clone()))
                .collect()
        };
        let now = now_ms();
        let mut endpoints = lock(&self.inner.endpoints);
        for state in endpoints.iter_mut() {
            state.refresh(now);
        }
        endpoints
            .iter()
            .map(|s| s.status(latest.get(s.endpoint.id.as_str())))
            .collect()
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

    /// Async variant of [`Self::available_endpoint_ids`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
    pub async fn available_endpoint_ids_async(
        &self,
        pool_id: &str,
    ) -> Result<Vec<String>, PoolError> {
        let now = now_ms();
        Ok(self
            .statuses_async()
            .await?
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
        self.refresh_breakers_sync()?;
        Ok(lock(&self.inner.ambiguities).alerts())
    }

    /// Async variant of [`Self::ambiguous_alerts`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
    pub async fn ambiguous_alerts_async(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        self.refresh_breakers_async().await?;
        Ok(lock(&self.inner.ambiguities).alerts())
    }

    pub fn alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        self.ambiguous_alerts()
    }

    /// Consume the events while retaining every unresolved breaker.
    pub fn drain_ambiguous_alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        self.refresh_breakers_sync()?;
        Ok(lock(&self.inner.ambiguities).drain_alerts())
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
        self.refresh_breakers_sync()?;
        Ok(lock(&self.inner.ambiguities).open().any(matches))
    }

    pub(super) fn open_ambiguous_pools(&self) -> Result<HashSet<String>, PoolError> {
        self.refresh_breakers_sync()?;
        Ok(lock(&self.inner.ambiguities)
            .open()
            .map(|a| a.pool_id.clone())
            .collect())
    }

    pub(super) async fn open_ambiguous_pools_async(&self) -> Result<HashSet<String>, PoolError> {
        self.refresh_breakers_async().await?;
        Ok(lock(&self.inner.ambiguities)
            .open()
            .map(|a| a.pool_id.clone())
            .collect())
    }

    pub fn is_job_fail_closed(&self, job_id: &str) -> bool {
        let in_breakers = self
            .has_open_ambiguity(|a| a.job_id == job_id)
            .unwrap_or(true);
        if in_breakers {
            return true;
        }
        self.is_job_latched_in_ledger_sync(job_id).unwrap_or(true)
    }

    pub fn is_pool_fail_closed(&self, pool_id: &str) -> bool {
        self.has_open_ambiguity(|a| a.pool_id == pool_id)
            .unwrap_or(true)
    }

    fn resolve_matching_ambiguities(
        &self,
        matches: impl Fn(&AmbiguousAlert) -> bool,
    ) -> Result<bool, PoolError> {
        self.refresh_breakers_sync()?;
        let (db, ids) = {
            let mut breakers = lock(&self.inner.ambiguities);
            let Some(db) = breakers.db().cloned() else {
                let changed = breakers.resolve_in_memory(matches);
                if changed {
                    let mut dispatches = lock(&self.inner.dispatches);
                    for entry in dispatches.values_mut() {
                        if entry.status == "ambiguous"
                            && !breakers.open().any(|a| a.job_id == entry.job_id)
                        {
                            entry.status = "resolved".to_owned();
                            entry.lease_meta.ambiguous_ever = true;
                            entry.lease_meta.owner_lease_id = None;
                            entry.lease_meta.lease_expires_at_ms = None;
                        }
                    }
                }
                return Ok(changed);
            };
            let ids = breakers.matching_open_ids(matches);
            (db, ids)
        };
        if ids.is_empty() {
            return Ok(false);
        }
        let now = now_ms();
        pool_db::resolve_ambiguities(&db, &ids, now)?;
        self.refresh_breakers_sync()?;
        let resolved: HashSet<_> = ids.into_iter().collect();
        Ok(!lock(&self.inner.ambiguities)
            .open()
            .any(|a| resolved.contains(&a.alert_id)))
    }

    /// Explicit operator resolution of all open alerts for a job.
    pub fn resolve_ambiguous(&self, job_id: &str) -> bool {
        self.resolve_matching_ambiguities(|a| a.job_id == job_id)
            .unwrap_or(false)
    }

    pub fn resolve_endpoint_ambiguity(&self, endpoint_id: &str) -> bool {
        self.resolve_matching_ambiguities(|a| a.endpoint_id == endpoint_id)
            .unwrap_or(false)
    }

    pub fn resolve_alert(&self, alert_id: &str) -> bool {
        self.resolve_matching_ambiguities(|a| a.alert_id == alert_id)
            .unwrap_or(false)
    }

    /// Looks up a previously persisted media dispatch intent by deterministic `request_key`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite query fails.
    pub fn lookup_dispatch_by_request_key(
        &self,
        request_key: &str,
    ) -> Result<Option<DispatchLedgerEntry>, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::lookup_dispatch_by_request_key(&db, request_key);
        }
        let dispatches = lock(&self.inner.dispatches);
        Ok(dispatches
            .values()
            .find(|entry| entry.request_key.as_deref() == Some(request_key))
            .cloned())
    }

    /// Looks up a persisted media dispatch ledger row by `job_id`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite query fails.
    pub fn lookup_dispatch_by_job_id(
        &self,
        job_id: &str,
    ) -> Result<Option<DispatchLedgerEntry>, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::lookup_dispatch_by_job_id(&db, job_id);
        }
        Ok(lock(&self.inner.dispatches).get(job_id).cloned())
    }

    /// Persists a media dispatch intent (`status = 'submitting'`) BEFORE outbound HTTP submit.
    ///
    /// Automatically assigns a fresh `owner_lease_id` and `lease_expires_at_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if `intent` fails validation or violates `job_id`/`request_key` uniqueness.
    pub fn record_dispatch_intent(
        &self,
        intent: DispatchIntent,
    ) -> Result<DispatchLedgerEntry, PoolError> {
        self.record_dispatch_intent_with_options(intent, DispatchIntentOptions::default())
    }

    /// Persists a media dispatch intent (`status = 'submitting'`) with explicit lease and fingerprint options.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if `intent` fails validation or violates `job_id`/`request_key` uniqueness.
    pub fn record_dispatch_intent_with_options(
        &self,
        intent: DispatchIntent,
        options: DispatchIntentOptions,
    ) -> Result<DispatchLedgerEntry, PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::record_dispatch_intent_with_options(&db, &intent, &options, now);
        }
        if intent.job_id.trim().is_empty()
            || intent.pool_id.trim().is_empty()
            || intent.endpoint_id.trim().is_empty()
            || intent.driver_id.trim().is_empty()
        {
            return Err(PoolError::Storage(
                "dispatch intent requires non-empty job_id, pool_id, endpoint_id, and driver_id"
                    .into(),
            ));
        }
        let mut dispatches = lock(&self.inner.dispatches);
        if dispatches.contains_key(&intent.job_id) {
            return Err(PoolError::Storage(format!(
                "duplicate dispatch job_id `{}`",
                intent.job_id
            )));
        }
        if let Some(ref rk) = intent.request_key
            && dispatches
                .values()
                .any(|entry| entry.request_key.as_deref() == Some(rk.as_str()))
        {
            return Err(PoolError::Storage(format!(
                "duplicate dispatch request_key `{rk}`"
            )));
        }
        let owner_lease_id = options
            .owner_lease_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| os_core::id::next_id("dlease"), str::to_owned);
        let ttl_ms = options
            .lease_ttl_ms
            .unwrap_or(DEFAULT_SUBMIT_LEASE_TTL_MS)
            .max(1);
        let lease_expires_at_ms = now.saturating_add(ttl_ms);
        let entry = DispatchLedgerEntry {
            job_id: intent.job_id.clone(),
            request_key: intent.request_key,
            dispatch_epoch: intent.dispatch_epoch,
            pool_id: intent.pool_id,
            endpoint_id: intent.endpoint_id,
            endpoint_generation: intent.endpoint_generation,
            driver_id: intent.driver_id,
            remote_job_id: None,
            status: "submitting".to_owned(),
            output_rel_path: intent.output_rel_path,
            created_at_ms: now,
            updated_at_ms: now,
            lease_meta: Box::new(DispatchLeaseMeta {
                owner_lease_id: Some(owner_lease_id),
                lease_expires_at_ms: Some(lease_expires_at_ms),
                ambiguous_ever: false,
                upstream_unbilled_proof: false,
                resolution_proof_json: None,
                request_fingerprint: options.request_fingerprint,
            }),
        };
        dispatches.insert(intent.job_id, entry.clone());
        Ok(entry)
    }

    /// Atomically records upstream acceptance (`remote_job_id`, `status = 'accepted'`).
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, epoch mismatches, or is terminal.
    pub fn record_dispatch_accepted(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        remote_job_id: &str,
    ) -> Result<(), PoolError> {
        self.record_dispatch_accepted_with_lease(job_id, dispatch_epoch, None, remote_job_id)
    }

    /// Atomically records upstream acceptance while validating `owner_lease_id` when supplied.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, epoch/lease mismatches, or is terminal.
    pub fn record_dispatch_accepted_with_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
        remote_job_id: &str,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::record_dispatch_accepted_with_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                remote_job_id,
                now,
            );
        }
        if remote_job_id.trim().is_empty() {
            return Err(PoolError::Storage(
                "remote_job_id must not be empty when accepting dispatch".into(),
            ));
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Err(PoolError::Storage(format!("dispatch `{job_id}` not found")));
        };
        let lease_matches = owner_lease_id.is_none_or(|lid| entry.owner_lease_id() == Some(lid));
        if entry.dispatch_epoch != dispatch_epoch
            || !lease_matches
            || !matches!(entry.status.as_str(), "submitting" | "accepted")
        {
            return Err(PoolError::Storage(format!(
                "cannot accept dispatch `{job_id}` (epoch {dispatch_epoch})"
            )));
        }
        entry.remote_job_id = Some(remote_job_id.to_owned());
        entry.status = "accepted".to_owned();
        entry.lease_meta.lease_expires_at_ms = None;
        entry.updated_at_ms = now;
        Ok(())
    }

    /// Transitions a dispatch ledger row to `'completed'` and optionally updates `output_rel_path`.
    ///
    /// Allows transitioning from `'submitting'`, `'accepted'`, or `'resolved'`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, epoch mismatches, or is terminal.
    pub fn record_dispatch_completed(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        output_rel_path: Option<&str>,
    ) -> Result<(), PoolError> {
        self.record_dispatch_completed_with_lease(job_id, dispatch_epoch, None, output_rel_path)
    }

    /// Transitions a dispatch ledger row to `'completed'` while validating `owner_lease_id` when supplied.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, epoch/lease mismatches, or is terminal.
    pub fn record_dispatch_completed_with_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
        output_rel_path: Option<&str>,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::record_dispatch_completed_with_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                output_rel_path,
                now,
            );
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Err(PoolError::Storage(format!("dispatch `{job_id}` not found")));
        };
        let lease_matches = match entry.status.as_str() {
            "resolved" => true,
            "submitting" | "accepted" => owner_lease_id.is_none_or(|lid| {
                entry.owner_lease_id().is_none() || entry.owner_lease_id() == Some(lid)
            }),
            _ => false,
        };
        if entry.dispatch_epoch != dispatch_epoch || !lease_matches {
            return Err(PoolError::Storage(format!(
                "cannot complete dispatch `{job_id}` (epoch {dispatch_epoch})"
            )));
        }
        entry.status = "completed".to_owned();
        entry.lease_meta.lease_expires_at_ms = None;
        if let Some(path) = output_rel_path {
            entry.output_rel_path = Some(path.to_owned());
        }
        entry.updated_at_ms = now;
        Ok(())
    }

    /// Atomically marks a `'submitting'` row as `'failed'` only if `owner_lease_id` matches.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite update fails.
    pub fn mark_dispatch_failed_if_submitting_with_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
    ) -> Result<bool, PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::mark_dispatch_failed_if_submitting_with_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                now,
            );
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Ok(false);
        };
        let lease_matches = owner_lease_id.is_none_or(|lid| entry.owner_lease_id() == Some(lid));
        if entry.dispatch_epoch == dispatch_epoch && entry.status == "submitting" && lease_matches {
            entry.status = "failed".to_owned();
            entry.lease_meta.owner_lease_id = None;
            entry.lease_meta.lease_expires_at_ms = None;
            entry.updated_at_ms = now;
            return Ok(true);
        }
        Ok(false)
    }

    /// Atomically transitions an expired `'submitting'` lease to `'ambiguous'` (`ambiguous_ever = 1`).
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite update fails.
    pub fn expire_submitting_dispatch_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        expected_owner_lease_id: Option<&str>,
        now: i64,
    ) -> Result<bool, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::expire_submitting_dispatch_lease(
                &db,
                job_id,
                dispatch_epoch,
                expected_owner_lease_id,
                now,
            );
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Ok(false);
        };
        if entry.dispatch_epoch == dispatch_epoch
            && entry.status == "submitting"
            && entry.owner_lease_id() == expected_owner_lease_id
            && entry.lease_expires_at_ms().unwrap_or(0) <= now
        {
            entry.status = "ambiguous".to_owned();
            entry.lease_meta.ambiguous_ever = true;
            entry.lease_meta.owner_lease_id = None;
            entry.lease_meta.lease_expires_at_ms = None;
            entry.updated_at_ms = now;
            return Ok(true);
        }
        Ok(false)
    }

    /// Probes all `#rN` dispatch slots under `base_key` using strict precedence.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if querying or updating the dispatch ledger fails.
    pub fn probe_dispatch_slot(
        &self,
        base_key: &str,
        explicit_idempotency: bool,
        max_probes: usize,
    ) -> Result<DispatchSlotDecision, PoolError> {
        self.probe_dispatch_slot_at(base_key, explicit_idempotency, max_probes, now_ms())
    }

    /// Deterministic time-parameterized variant of [`Self::probe_dispatch_slot`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if querying or updating the dispatch ledger fails.
    pub fn probe_dispatch_slot_at(
        &self,
        base_key: &str,
        explicit_idempotency: bool,
        max_probes: usize,
        now: i64,
    ) -> Result<DispatchSlotDecision, PoolError> {
        let entries = if let Some(db) = self.attached_db() {
            pool_db::lookup_dispatches_by_base_key(&db, base_key)?
        } else {
            let dispatches = lock(&self.inner.dispatches);
            dispatches
                .values()
                .filter(|entry| {
                    entry.request_key.as_deref().is_some_and(|rk| {
                        rk == base_key || parse_slot_index(base_key, rk).is_some()
                    })
                })
                .cloned()
                .collect()
        };

        let mut by_slot: HashMap<usize, DispatchLedgerEntry> = HashMap::new();
        for entry in entries {
            if let Some(ref rk) = entry.request_key
                && let Some(idx) = parse_slot_index(base_key, rk)
                && idx < max_probes
            {
                by_slot.insert(idx, entry);
            }
        }

        let mut first_free: Option<usize> = None;
        let mut replay_candidate: Option<DispatchLedgerEntry> = None;
        let mut resume_candidate: Option<DispatchLedgerEntry> = None;

        for attempt in 0..max_probes {
            let Some(entry) = by_slot.get(&attempt).cloned() else {
                if first_free.is_none() {
                    first_free = Some(attempt);
                }
                continue;
            };

            match entry.status.as_str() {
                "ambiguous" => {
                    return Ok(DispatchSlotDecision::FrozenAmbiguous {
                        job_id: entry.job_id,
                        reason: "media generation entered ambiguous fail-closed state".into(),
                    });
                }
                "submitting" => {
                    if let Some(expires_at) = entry.lease_expires_at_ms()
                        && expires_at > now
                    {
                        return Ok(DispatchSlotDecision::InProgress {
                            job_id: entry.job_id,
                            lease_expires_at_ms: expires_at,
                        });
                    }
                    let transitioned = self.expire_submitting_dispatch_lease(
                        &entry.job_id,
                        entry.dispatch_epoch,
                        entry.owner_lease_id(),
                        now,
                    )?;
                    if transitioned {
                        let detail =
                            "previous submit lease expired before reaching a confirmed state";
                        self.try_record_outcome_for_dispatch(
                            &entry.job_id,
                            entry.dispatch_epoch,
                            EndpointOutcome::Ambiguous {
                                job_id: entry.job_id.clone(),
                                detail: detail.to_string(),
                            },
                        )?;
                        return Ok(DispatchSlotDecision::FrozenAmbiguous {
                            job_id: entry.job_id,
                            reason: detail.to_owned(),
                        });
                    }
                    // Concurrent owner finished updating the row right at expiry; re-evaluate it.
                    if let Some(fresh) = self.lookup_dispatch_by_job_id(&entry.job_id)? {
                        match fresh.status.as_str() {
                            "ambiguous" => {
                                return Ok(DispatchSlotDecision::FrozenAmbiguous {
                                    job_id: fresh.job_id,
                                    reason: "media generation entered ambiguous fail-closed state"
                                        .into(),
                                });
                            }
                            "accepted" => {
                                if fresh
                                    .remote_job_id
                                    .as_deref()
                                    .is_some_and(|s| !s.trim().is_empty())
                                {
                                    if resume_candidate.is_none() {
                                        resume_candidate = Some(fresh);
                                    }
                                } else {
                                    return Ok(DispatchSlotDecision::FrozenAmbiguous {
                                        job_id: fresh.job_id,
                                        reason: "accepted dispatch row is missing remote_job_id"
                                            .into(),
                                    });
                                }
                            }
                            "completed" if explicit_idempotency && replay_candidate.is_none() => {
                                replay_candidate = Some(fresh);
                            }
                            "completed" | "failed" => {}
                            "resolved" => {
                                if fresh
                                    .remote_job_id
                                    .as_deref()
                                    .is_some_and(|s| !s.trim().is_empty())
                                {
                                    if resume_candidate.is_none() {
                                        resume_candidate = Some(fresh);
                                    }
                                } else if !fresh.upstream_unbilled_proof() {
                                    return Ok(DispatchSlotDecision::FrozenAmbiguous {
                                        job_id: fresh.job_id,
                                        reason:
                                            "dispatch frozen: prior ambiguity lacks unbilled proof"
                                                .into(),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "accepted" => {
                    if entry
                        .remote_job_id
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                    {
                        if resume_candidate.is_none() {
                            resume_candidate = Some(entry);
                        }
                    } else {
                        let detail = "accepted dispatch ledger row is missing remote_job_id";
                        self.try_record_outcome_for_dispatch(
                            &entry.job_id,
                            entry.dispatch_epoch,
                            EndpointOutcome::Ambiguous {
                                job_id: entry.job_id.clone(),
                                detail: detail.to_string(),
                            },
                        )?;
                        return Ok(DispatchSlotDecision::FrozenAmbiguous {
                            job_id: entry.job_id,
                            reason: detail.to_owned(),
                        });
                    }
                }
                "resolved" => {
                    if entry
                        .remote_job_id
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                    {
                        if resume_candidate.is_none() {
                            resume_candidate = Some(entry);
                        }
                    } else if !entry.upstream_unbilled_proof() {
                        return Ok(DispatchSlotDecision::FrozenAmbiguous {
                            job_id: entry.job_id,
                            reason: "dispatch frozen: prior ambiguity lacks unbilled proof".into(),
                        });
                    }
                }
                "completed" => {
                    if explicit_idempotency && replay_candidate.is_none() {
                        replay_candidate = Some(entry);
                    }
                }
                "failed" => {}
                other => {
                    return Err(PoolError::Storage(format!(
                        "unsupported dispatch ledger status `{other}` for job `{}`",
                        entry.job_id
                    )));
                }
            }
        }

        if let Some(entry) = resume_candidate {
            return Ok(DispatchSlotDecision::Resume { entry });
        }
        if let Some(entry) = replay_candidate {
            return Ok(DispatchSlotDecision::Replay { entry });
        }
        if let Some(attempt_index) = first_free {
            let request_key = if attempt_index == 0 {
                base_key.to_owned()
            } else {
                format!("{base_key}#r{attempt_index}")
            };
            return Ok(DispatchSlotDecision::Fresh {
                request_key,
                attempt_index,
            });
        }
        Err(PoolError::Storage(
            "exceeded dispatch ledger attempt probe limit for request_key".into(),
        ))
    }

    pub(super) fn is_job_latched_in_ledger_sync(&self, job_id: &str) -> Result<bool, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::is_job_latched_in_ledger(&db, job_id);
        }
        Ok(lock(&self.inner.dispatches)
            .get(job_id)
            .is_some_and(|e| matches!(e.status.as_str(), "ambiguous" | "accepted")))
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

fn parse_slot_index(base_key: &str, request_key: &str) -> Option<usize> {
    if request_key == base_key {
        return Some(0);
    }
    let rest = request_key.strip_prefix(base_key)?.strip_prefix("#r")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<usize>().ok().filter(|&n| n > 0)
}

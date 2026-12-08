// Rust guideline compliant 2026-10-09

//! In-process direct-connect endpoint selector.
//!
//! There is intentionally no local reverse proxy here. The router only chooses
//! an endpoint, holds a per-endpoint concurrency permit, and records health
//! transitions reported by the caller.

mod adaptive;
mod breakers;
mod dispatch;
mod dispatch_outcomes;
mod dispatch_slot;
mod endpoint_state;
mod health;
mod outcomes;
mod policy;
mod selection;
mod status;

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
use crate::util::lock;
use crate::{
    DispatchLedgerEntry, PoolEndpoint, PoolEndpointStore, PoolError, RoutingStrategy, pool_db,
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
    pub generation: u64,
    pub last_cooldown_attempt: Option<u64>,
    pub last_cooldown_severity: u8,
}

impl OutcomeFence {
    pub(super) fn record_cooldown(&mut self, attempt_id: u64, severity: u8) {
        self.last_cooldown_attempt = Some(match self.last_cooldown_attempt {
            Some(prev) => prev.max(attempt_id),
            None => attempt_id,
        });
        self.last_cooldown_severity = self.last_cooldown_severity.max(severity);
    }
}

struct PoolInner {
    endpoints: Mutex<Vec<EndpointState>>,
    /// `(pool_id, thread_id) -> endpoint_id`
    sticky: Mutex<HashMap<String, String>>,
    ambiguities: Mutex<MediaBreakers>,
    ambiguities_db_gate: tokio::sync::Mutex<()>,
    strategies: Mutex<PoolStrategies>,
    strategy_write_gate: Mutex<()>,
    strategy_async_gate: tokio::sync::Mutex<()>,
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
    /// Creates an in-memory router with the provided endpoints.
    #[must_use]
    pub fn new(endpoints: impl IntoIterator<Item = PoolEndpoint>) -> Self {
        Self::build(endpoints, None)
    }

    /// Alias for [`Self::new`].
    #[must_use]
    pub fn from_endpoints(endpoints: impl IntoIterator<Item = PoolEndpoint>) -> Self {
        Self::new(endpoints)
    }

    /// Creates a router and attaches `db` for durable policies, breakers, and generations.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if restoring durable state from `db` fails.
    pub fn with_db(
        endpoints: impl IntoIterator<Item = PoolEndpoint>,
        db: OsDb,
    ) -> Result<Self, PoolError> {
        let router = Self::new(endpoints);
        router.attach_db(db)?;
        Ok(router)
    }

    /// Creates a router backed by `vault` for credential resolution.
    #[must_use]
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
                strategy_write_gate: Mutex::default(),
                strategy_async_gate: tokio::sync::Mutex::new(()),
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

    /// Restores breakers, pool strategies, and monotonic endpoint generations from `db`.
    ///
    /// On first attachment, existing database settings take precedence over any in-memory settings.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] when initializing or reading durable router state fails.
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

        let endpoint_ids: Vec<String> = lock(&self.inner.endpoints)
            .iter()
            .map(|state| state.endpoint.id.clone())
            .collect();
        let persisted_gens = pool_db::sync_router_endpoint_generations(&db, &endpoint_ids)?;
        if !persisted_gens.is_empty() {
            let mut endpoints = lock(&self.inner.endpoints);
            for state in endpoints.iter_mut() {
                if let Some(&db_gen) = persisted_gens.get(&state.endpoint.id) {
                    state.generation = state.generation.max(db_gen);
                }
            }
        }

        {
            let _strategy_gate = lock(&self.inner.strategy_write_gate);
            let (had_db, existing_strategies) = {
                let strategies = lock(&self.inner.strategies);
                (strategies.db.is_some(), strategies.by_pool.clone())
            };
            let by_pool = if !had_db && !existing_strategies.is_empty() {
                PoolEndpointStore::seed_pool_strategies(&db, &existing_strategies)?
            } else {
                PoolEndpointStore::load_pool_strategies(&db)?
            };
            let mut strategies = lock(&self.inner.strategies);
            *strategies = PoolStrategies {
                db: Some(db),
                by_pool,
            };
        }
        *lock(&self.inner.ambiguities) = restored;
        Ok(())
    }

    /// Returns the current monotonic configuration generation for `endpoint_id`, if registered.
    #[must_use]
    pub fn endpoint_generation(&self, endpoint_id: &str) -> Option<u64> {
        lock(&self.inner.endpoints)
            .iter()
            .find(|state| state.endpoint.id == endpoint_id)
            .map(|state| state.generation)
    }

    /// Adds an endpoint. Returns `false` when the id is already registered.
    pub fn add_endpoint(&self, endpoint: PoolEndpoint) -> bool {
        {
            let endpoints = lock(&self.inner.endpoints);
            if endpoints
                .iter()
                .any(|state| state.endpoint.id.as_str() == endpoint.id.as_str())
            {
                return false;
            }
        }
        let db_gen = self.attached_db().and_then(|db| {
            pool_db::bump_or_adopt_endpoint_generation(&db, &endpoint.id, 0, false)
                .ok()
                .flatten()
        });
        let mut endpoints = lock(&self.inner.endpoints);
        if endpoints
            .iter()
            .any(|state| state.endpoint.id.as_str() == endpoint.id.as_str())
        {
            return false;
        }
        endpoints.push(EndpointState::new_with_generation(
            endpoint,
            db_gen.unwrap_or(1),
        ));
        true
    }

    /// Inserts or updates an endpoint while preserving its health and active leases.
    pub fn upsert_endpoint(&self, endpoint: PoolEndpoint) {
        let existing_meta = {
            let endpoints = lock(&self.inner.endpoints);
            endpoints
                .iter()
                .find(|state| state.endpoint.id == endpoint.id)
                .map(|state| (state.generation, state.endpoint != endpoint))
        };
        let db_gen = self.attached_db().and_then(|db| {
            let (min_gen, force_bump) = existing_meta.unwrap_or((0, false));
            pool_db::bump_or_adopt_endpoint_generation(&db, &endpoint.id, min_gen, force_bump)
                .ok()
                .flatten()
        });
        let mut endpoints = lock(&self.inner.endpoints);
        if let Some(state) = endpoints
            .iter_mut()
            .find(|state| state.endpoint.id == endpoint.id)
        {
            state.update_endpoint(endpoint);
            if let Some(gen_val) = db_gen {
                state.generation = state.generation.max(gen_val);
            }
        } else {
            endpoints.push(EndpointState::new_with_generation(
                endpoint,
                db_gen.unwrap_or(1),
            ));
        }
    }

    /// Removes an endpoint, retires its active DB generation, and wakes semaphore waiters.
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
            drop(sticky);
            if let Some(db) = self.attached_db() {
                let _ = pool_db::retire_endpoint_generation(&db, endpoint_id);
            }
            true
        } else {
            false
        }
    }

    /// Toggles `endpoint.enabled`, bumping the endpoint generation when changed.
    pub fn set_endpoint_enabled(&self, endpoint_id: &str, enabled: bool) -> bool {
        let toggled_prev_gen = {
            let mut endpoints = lock(&self.inner.endpoints);
            match endpoints
                .iter_mut()
                .find(|state| state.endpoint.id == endpoint_id)
            {
                Some(state) => {
                    if state.endpoint.enabled != enabled {
                        let prev = state.generation;
                        state.endpoint.enabled = enabled;
                        state.generation = state.generation.saturating_add(1);
                        Some(prev)
                    } else {
                        return true;
                    }
                }
                None => return false,
            }
        };
        if let Some(prev_gen) = toggled_prev_gen
            && let Some(db) = self.attached_db()
            && let Ok(Some(db_gen)) =
                pool_db::bump_or_adopt_endpoint_generation(&db, endpoint_id, prev_gen, true)
        {
            let mut endpoints = lock(&self.inner.endpoints);
            if let Some(state) = endpoints
                .iter_mut()
                .find(|state| state.endpoint.id == endpoint_id)
            {
                state.generation = state.generation.max(db_gen);
            }
        }
        true
    }

    /// Evicts any sticky endpoint affinity entries recorded for `thread_id`.
    pub fn evict_thread_sticky(&self, thread_id: &str) {
        let mut sticky = lock(&self.inner.sticky);
        sticky.retain(|key, _| !key_matches_thread(key, thread_id));
    }

    /// Returns whether any pool currently holds a sticky affinity entry for `thread_id`.
    #[must_use]
    pub fn has_sticky_for_thread(&self, thread_id: &str) -> bool {
        let sticky = lock(&self.inner.sticky);
        sticky.keys().any(|key| key_matches_thread(key, thread_id))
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

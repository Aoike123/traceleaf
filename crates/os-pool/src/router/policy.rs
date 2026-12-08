// Rust guideline compliant 2026-10-09

//! Per-pool routing strategy configuration and serialized persistence.

use std::collections::HashMap;

use super::ManagedPoolRouter;
use crate::util::lock;
use crate::{PoolEndpointStore, PoolError, RoutingStrategy};

impl ManagedPoolRouter {
    /// Persists and publishes the routing strategy for `pool_id` atomically under one lock.
    ///
    /// Serializes SQLite persistence and in-memory publication so concurrent updates to the
    /// same pool never invert DB and memory order.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] when persisting the strategy to SQLite fails.
    pub fn set_pool_strategy(
        &self,
        pool_id: &str,
        strategy: RoutingStrategy,
    ) -> Result<(), PoolError> {
        let _write_gate = lock(&self.inner.strategy_write_gate);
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
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] when persisting the strategy to SQLite fails or the
    /// blocking task panics.
    pub async fn set_pool_strategy_async(
        &self,
        pool_id: &str,
        strategy: RoutingStrategy,
    ) -> Result<(), PoolError> {
        let _async_gate = self.inner.strategy_async_gate.lock().await;
        let inner = self.inner.clone();
        let pid = pool_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let _write_gate = lock(&inner.strategy_write_gate);
            let db = lock(&inner.strategies).db.clone();
            if let Some(db) = db {
                PoolEndpointStore::set_pool_strategy(&db, &pid, strategy)?;
            }
            lock(&inner.strategies).by_pool.insert(pid, strategy);
            Ok::<_, PoolError>(())
        })
        .await
        .map_err(|err| PoolError::Storage(err.to_string()))?
    }

    /// Returns only explicitly configured pools.
    #[must_use]
    pub fn list_pool_strategies(&self) -> HashMap<String, RoutingStrategy> {
        lock(&self.inner.strategies).by_pool.clone()
    }

    pub(super) fn configured_strategy(&self, pool_id: &str) -> Option<RoutingStrategy> {
        lock(&self.inner.strategies).by_pool.get(pool_id).copied()
    }

    /// Unconfigured pools default to sticky thread affinity.
    #[must_use]
    pub fn effective_strategy(&self, pool_id: &str) -> RoutingStrategy {
        self.configured_strategy(pool_id).unwrap_or_default()
    }
}

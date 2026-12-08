// Rust guideline compliant 2026-10-09

//! Endpoint status snapshots, quota updates, re-authentication, and ambiguity breaker queries.

use std::collections::{HashMap, HashSet};

use super::{
    AmbiguousAlert, DEFAULT_QUOTA_PAUSE_MS, EndpointHealth, EndpointStatus, ManagedPoolRouter,
};
use crate::util::{clamp_fraction, lock, now_ms, saturating_add_ms};
use crate::{PoolError, QuotaWindowKind, pool_db};

impl ManagedPoolRouter {
    /// Snapshots runtime status for `endpoint_id`, refreshing durable ambiguity breakers.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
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

    /// Snapshots coarse runtime health for `endpoint_id`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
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

    /// Snapshots all endpoints in routing order.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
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
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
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

    /// Feeds an explicit quota observation into the selector.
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

    /// Clears an `AuthInvalid` latch after credentials were refreshed.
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

    /// Returns all active and undrained ambiguity alerts.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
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

    /// Alias for [`Self::ambiguous_alerts`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
    pub fn alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        self.ambiguous_alerts()
    }

    /// Consumes alert events while retaining every unresolved breaker.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if refreshing breaker state fails.
    pub fn drain_ambiguous_alerts(&self) -> Result<Vec<AmbiguousAlert>, PoolError> {
        self.refresh_breakers_sync()?;
        Ok(lock(&self.inner.ambiguities).drain_alerts())
    }

    /// Most recent breaker persistence error observed by [`Self::record_outcome`]
    /// or breaker refresh, cleared once a subsequent refresh succeeds.
    #[must_use]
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

    /// Returns `true` when `job_id` has an unresolved ambiguity breaker or active dispatch latch.
    #[must_use]
    pub fn is_job_fail_closed(&self, job_id: &str) -> bool {
        let in_breakers = self
            .has_open_ambiguity(|a| a.job_id == job_id)
            .unwrap_or(true);
        if in_breakers {
            return true;
        }
        self.is_job_latched_in_ledger_sync(job_id).unwrap_or(true)
    }

    /// Returns `true` when `pool_id` has any open ambiguity breaker.
    #[must_use]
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

    /// Explicit operator resolution of all open alerts for an endpoint.
    pub fn resolve_endpoint_ambiguity(&self, endpoint_id: &str) -> bool {
        self.resolve_matching_ambiguities(|a| a.endpoint_id == endpoint_id)
            .unwrap_or(false)
    }

    /// Explicit operator resolution of a single alert by `alert_id`.
    pub fn resolve_alert(&self, alert_id: &str) -> bool {
        self.resolve_matching_ambiguities(|a| a.alert_id == alert_id)
            .unwrap_or(false)
    }
}

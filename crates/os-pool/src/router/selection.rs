// Rust guideline compliant 2026-10-09

//! Endpoint selection strategies, capacity waits, and atomic pre-lease validation.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::{Arc, atomic::Ordering as AtomicOrdering};

use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

use super::{
    EndpointState, MAX_RESIZE_SPINS, MAX_SELECTION_ATTEMPTS, MAX_STICKY_ENTRIES, ManagedPoolRouter,
    sticky_key,
};
use crate::util::{lock, now_ms};
use crate::{
    CliAuthMode, EndpointKind, LlmProtocol, PoolAcquireRequest, PoolError, PoolLease,
    RoutingStrategy,
};

impl ManagedPoolRouter {
    fn select_endpoint(
        &self,
        req: &PoolAcquireRequest,
        preferred_endpoint_id: Option<&str>,
        circuit_broken_accounts: &HashSet<String>,
    ) -> Option<(String, Arc<Semaphore>, watch::Receiver<u32>)> {
        let now = now_ms();
        let mut endpoints = lock(&self.inner.endpoints);
        for state in endpoints.iter_mut() {
            state.refresh(now);
        }

        let candidates = endpoints
            .iter()
            .enumerate()
            .filter(|(_, state)| {
                state.is_available(req, now)
                    && !endpoint_is_circuit_broken(&state.endpoint, circuit_broken_accounts)
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            return None;
        }

        let with_capacity = candidates
            .iter()
            .copied()
            .filter(|index| endpoints[*index].has_free_permit())
            .collect::<Vec<_>>();
        let capacity_candidates = if with_capacity.is_empty() {
            &candidates
        } else {
            &with_capacity
        };

        let chosen = if let Some(preferred) = preferred_endpoint_id
            && let Some(idx) = capacity_candidates
                .iter()
                .copied()
                .find(|index| endpoints[*index].endpoint.id == preferred)
        {
            idx
        } else {
            self.choose_candidate_index(req, endpoints.as_slice(), capacity_candidates, now)
        };

        let state = &endpoints[chosen];
        let endpoint_id = state.endpoint.id.clone();

        if matches!(&req.strategy, RoutingStrategy::StickyPriority)
            && let Some(thread_id) = req.thread_id.as_deref()
        {
            let key = sticky_key(&req.pool_id, thread_id);
            let mut sticky = lock(&self.inner.sticky);
            if !sticky.contains_key(&key)
                && sticky.len() >= MAX_STICKY_ENTRIES
                && let Some(evict_key) = sticky.keys().next().cloned()
            {
                sticky.remove(&evict_key);
            }
            sticky.insert(key, endpoint_id.clone());
        }

        Some((
            endpoint_id,
            Arc::clone(&state.semaphore),
            state.permits_per_acquire.subscribe(),
        ))
    }

    pub(super) fn choose_candidate_index(
        &self,
        req: &PoolAcquireRequest,
        endpoints: &[EndpointState],
        candidates: &[usize],
        now: i64,
    ) -> usize {
        match &req.strategy {
            RoutingStrategy::StickyPriority => {
                let sticky_index = req.thread_id.as_deref().and_then(|thread_id| {
                    let sticky = lock(&self.inner.sticky);
                    let id = sticky.get(&sticky_key(&req.pool_id, thread_id))?;
                    candidates
                        .iter()
                        .copied()
                        .find(|index| endpoints[*index].endpoint.id.as_str() == id.as_str())
                });
                sticky_index.unwrap_or_else(|| self.choose_weighted(endpoints, candidates, now))
            }
            RoutingStrategy::MostRemaining => self.choose_most_remaining(endpoints, candidates),
            RoutingStrategy::ExpiringSoon => self.choose_expiring_soon(endpoints, candidates, now),
            RoutingStrategy::WeightedRoundRobin => self.choose_weighted(endpoints, candidates, now),
            RoutingStrategy::LowestLatency => self.choose_lowest_latency(endpoints, candidates),
        }
    }

    fn choose_weighted(
        &self,
        endpoints: &[EndpointState],
        candidates: &[usize],
        _now_ms: i64,
    ) -> usize {
        let total_weight = candidates.iter().fold(0u64, |total, index| {
            total.saturating_add(u64::from(endpoints[*index].endpoint.weight.max(1)))
        });
        if total_weight == 0 {
            return candidates[0];
        }
        let slot = self.inner.rr_cursor.fetch_add(1, AtomicOrdering::Relaxed) % total_weight;
        let mut cursor = 0u64;
        for index in candidates {
            cursor = cursor.saturating_add(u64::from(endpoints[*index].endpoint.weight.max(1)));
            if slot < cursor {
                return *index;
            }
        }
        candidates.last().copied().unwrap_or(0)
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

    async fn check_pool_breaker_async(
        &self,
        pool_id: &str,
        job_id: Option<&str>,
    ) -> Result<(), PoolError> {
        self.refresh_breakers_async().await?;
        let has_open_alert = {
            let breakers = lock(&self.inner.ambiguities);
            breakers
                .open()
                .any(|a| a.pool_id == pool_id || Some(a.job_id.as_str()) == job_id)
        };
        if has_open_alert {
            return Err(PoolError::NoHealthyEndpoint(pool_id.to_owned()));
        }
        if let Some(jid) = job_id {
            let latched = if let Some(db) = self.attached_db() {
                let jid_owned = jid.to_owned();
                db.run(move |conn| {
                    Ok(conn.query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM job_dispatch_ledger
                            WHERE job_id = ?1 AND status IN ('ambiguous', 'accepted', 'publishing')
                         )",
                        [&jid_owned],
                        |row| row.get::<_, bool>(0),
                    )?)
                })
                .await
                .map_err(crate::pool_db::storage)?
            } else {
                lock(&self.inner.dispatches).get(jid).is_some_and(|e| {
                    matches!(e.status.as_str(), "ambiguous" | "accepted" | "publishing")
                })
            };
            if latched {
                return Err(PoolError::NoHealthyEndpoint(pool_id.to_owned()));
            }
        }
        Ok(())
    }

    pub(super) async fn circuit_broken_accounts_async(&self) -> Result<HashSet<String>, PoolError> {
        let Some(db) = self.attached_db() else {
            return Ok(HashSet::new());
        };
        db.run(|conn| {
            let mut stmt =
                conn.prepare("SELECT account_id FROM accounts WHERE circuit_broken = 1")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            Ok(rows.collect::<Result<HashSet<_>, _>>()?)
        })
        .await
        .map_err(crate::pool_db::storage)
    }

    async fn refresh_committed_enablement(&self, pool: &str) -> Result<(), PoolError> {
        let Some(db) = self.attached_db() else {
            return Ok(());
        };
        let pool = pool.to_owned();
        let cached = lock(&self.inner.endpoints)
            .iter()
            .filter(|s| s.endpoint.pool_id == pool)
            .map(|s| (s.endpoint.id.clone(), (s.endpoint.enabled, s.generation)))
            .collect();
        let changes = tokio::task::spawn_blocking(move || {
            crate::pool_db::committed_enable_changes(&db, &pool, &cached)
        })
        .await
        .map_err(|e| PoolError::Storage(e.to_string()))??;
        let mut endpoints = lock(&self.inner.endpoints);
        for (id, enabled, previous, committed) in changes {
            if let Some(state) = endpoints
                .iter_mut()
                .find(|s| s.endpoint.id == id && s.generation == previous)
            {
                state.publish_enabled(enabled, committed);
            }
        }
        Ok(())
    }

    pub(super) async fn acquire_inner(
        &self,
        mut req: PoolAcquireRequest,
        job_id: Option<&str>,
        strategy_override: Option<RoutingStrategy>,
        preferred_endpoint_id: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        if cancel.is_cancelled() {
            return Err(PoolError::Cancelled);
        }
        req.strategy = strategy_override
            .or_else(|| self.configured_strategy(&req.pool_id))
            .unwrap_or(req.strategy);
        self.check_pool_breaker_async(&req.pool_id, job_id).await?;

        let mut attempts = 0u32;
        let mut resize_spins = 0u32;
        loop {
            if cancel.is_cancelled() {
                return Err(PoolError::Cancelled);
            }
            if attempts >= MAX_SELECTION_ATTEMPTS {
                return Err(PoolError::NoHealthyEndpoint(req.pool_id));
            }

            self.refresh_committed_enablement(&req.pool_id).await?;
            let circuit_broken = self.circuit_broken_accounts_async().await?;
            let Some((endpoint_id, semaphore, mut permits_per_acquire)) =
                self.select_endpoint(&req, preferred_endpoint_id, &circuit_broken)
            else {
                return Err(PoolError::NoHealthyEndpoint(req.pool_id));
            };

            let required = *permits_per_acquire.borrow_and_update();
            let acquired = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(PoolError::Cancelled),
                changed = permits_per_acquire.changed() => {
                    if changed.is_ok() {
                        resize_spins = resize_spins.saturating_add(1);
                        if resize_spins <= MAX_RESIZE_SPINS {
                            continue;
                        }
                    }
                    attempts = attempts.saturating_add(1);
                    continue;
                }
                acquired = Arc::clone(&semaphore).acquire_many_owned(required) => acquired
            };
            let permit = match acquired {
                Ok(permit) => permit,
                // Endpoint was removed while this task was queued.
                Err(_) => {
                    attempts = attempts.saturating_add(1);
                    continue;
                }
            };

            // Validate permit identity and snapshot configuration before running async queries.
            let initial_snap = {
                let now = now_ms();
                let mut endpoints = lock(&self.inner.endpoints);
                for state in endpoints.iter_mut() {
                    state.refresh(now);
                }
                endpoints
                    .iter_mut()
                    .find(|state| state.endpoint.id == endpoint_id)
                    .filter(|state| {
                        Arc::ptr_eq(&state.semaphore, &semaphore) && state.is_available(&req, now)
                    })
                    .and_then(|state| {
                        let generation = state.generation;
                        state
                            .accept_permit(permit)
                            .map(|permit| (state.endpoint.clone(), generation, permit))
                    })
            };

            let Some((endpoint, acquired_generation, permit)) = initial_snap else {
                attempts = attempts.saturating_add(1);
                continue;
            };

            if let EndpointKind::LlmApi {
                protocol: LlmProtocol::Unknown(ref proto),
                ..
            } = endpoint.endpoint_kind
            {
                drop(permit);
                return Err(PoolError::UnsupportedProtocol(proto.clone()));
            }

            // Execute ALL async queries (vault, breakers, account circuits) BEFORE entering
            // the final synchronous critical section that validates invariants and mints PoolLease.
            let uses_host_auth = matches!(
                &endpoint.endpoint_kind,
                EndpointKind::CliDriver {
                    auth_mode: CliAuthMode::HostAuth,
                    ..
                }
            );
            let secret = match &self.inner.vault {
                Some(_) if uses_host_auth && endpoint.credential_ref.trim().is_empty() => None,
                Some(vault) => {
                    let res = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            drop(permit);
                            return Err(PoolError::Cancelled);
                        }
                        res = vault.resolve(&endpoint.credential_ref) => res
                    };
                    match res {
                        Ok(secret) => secret,
                        Err(error) => {
                            drop(permit);
                            return Err(PoolError::Credential(error.to_string()));
                        }
                    }
                }
                None => None,
            };

            if let Err(err) = self.check_pool_breaker_async(&req.pool_id, job_id).await {
                drop(permit);
                return Err(err);
            }
            let circuit_broken_final = match self.circuit_broken_accounts_async().await {
                Ok(set) => set,
                Err(err) => {
                    drop(permit);
                    return Err(err);
                }
            };

            self.refresh_committed_enablement(&req.pool_id).await?;
            // Final synchronous critical section: zero `.await` points between invariant checks
            // and returning `PoolLease`.
            if cancel.is_cancelled() {
                drop(permit);
                return Err(PoolError::Cancelled);
            }
            let breaker_tripped = {
                let breakers = lock(&self.inner.ambiguities);
                breakers
                    .open()
                    .any(|a| a.pool_id == req.pool_id || Some(a.job_id.as_str()) == job_id)
            };
            if breaker_tripped {
                drop(permit);
                return Err(PoolError::NoHealthyEndpoint(req.pool_id));
            }
            if endpoint_is_circuit_broken(&endpoint, &circuit_broken_final) {
                drop(permit);
                attempts = attempts.saturating_add(1);
                continue;
            }
            let finalized = {
                let now = now_ms();
                let mut endpoints = lock(&self.inner.endpoints);
                for state in endpoints.iter_mut() {
                    state.refresh(now);
                }
                endpoints
                    .iter()
                    .find(|state| state.endpoint.id == endpoint.id)
                    .filter(|state| {
                        state.generation == acquired_generation
                            && Arc::ptr_eq(&state.semaphore, &semaphore)
                            && state.is_available(&req, now)
                            && !matches!(
                                state.endpoint.endpoint_kind,
                                EndpointKind::LlmApi {
                                    protocol: LlmProtocol::Unknown(_),
                                    ..
                                }
                            )
                    })
                    .map(|state| state.endpoint.clone())
            };
            let Some(final_endpoint) = finalized else {
                drop(permit);
                attempts = attempts.saturating_add(1);
                continue;
            };
            let attempt_id = self.inner.attempt_seq.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            return PoolLease::try_new(
                final_endpoint,
                secret,
                permit,
                acquired_generation,
                attempt_id,
            );
        }
    }

    /// Inherent mirror of [`crate::PoolRouter::acquire`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError`] if cancelled, no healthy endpoint exists, or credential/breaker checks fail.
    pub async fn acquire(
        &self,
        req: PoolAcquireRequest,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_inner(req, None, None, None, cancel).await
    }

    /// Acquire while preferring a specific endpoint id when available.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError`] if cancelled, no healthy endpoint exists, or credential/breaker checks fail.
    pub async fn acquire_preferred(
        &self,
        req: PoolAcquireRequest,
        preferred_endpoint_id: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_inner(req, None, None, preferred_endpoint_id, cancel)
            .await
    }

    /// Acquires a lease with an optional per-request routing strategy override.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError`] if cancelled, no healthy endpoint exists, or credential/breaker checks fail.
    pub async fn acquire_with_strategy(
        &self,
        req: PoolAcquireRequest,
        strategy_override: Option<RoutingStrategy>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_inner(req, None, strategy_override, None, cancel)
            .await
    }

    /// Acquire with an explicit media job correlation id.
    ///
    /// If the job ever reports `EndpointOutcome::Ambiguous`, this method will
    /// refuse to acquire *any* endpoint for that job until `resolve_ambiguous`
    /// is called. That is the zero-retry invariant.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError`] if cancelled, fail-closed, or no healthy endpoint exists.
    pub async fn acquire_for_job(
        &self,
        req: PoolAcquireRequest,
        job_id: impl Into<String>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        let job_id = job_id.into();
        self.acquire_inner(req, Some(job_id.as_str()), None, None, cancel)
            .await
    }

    /// Alias for [`Self::acquire_for_job`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError`] if cancelled, fail-closed, or no healthy endpoint exists.
    pub async fn acquire_with_job(
        &self,
        req: PoolAcquireRequest,
        job_id: impl Into<String>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_for_job(req, job_id, cancel).await
    }
}

fn endpoint_is_circuit_broken(
    endpoint: &crate::PoolEndpoint,
    circuit_broken_accounts: &HashSet<String>,
) -> bool {
    endpoint
        .endpoint_kind
        .resolve_cli_driver()
        .and_then(|resolved| resolved.account_id)
        .is_some_and(|account_id| circuit_broken_accounts.contains(&account_id))
}

fn expiry_score(endpoint: &EndpointState, now_ms: i64) -> i64 {
    endpoint
        .resets_at_ms
        .filter(|resets| *resets > now_ms)
        .unwrap_or(i64::MAX)
}

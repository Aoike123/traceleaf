//! Routing strategies, capacity waits and post-wait breaker checks.

use super::{
    EndpointState, MAX_RESIZE_SPINS, MAX_SELECTION_ATTEMPTS, MAX_STICKY_ENTRIES, ManagedPoolRouter,
    sticky_key,
};
use crate::{
    CliAuthMode, EndpointKind, EndpointOutcome, PoolAcquireRequest, PoolError, PoolLease,
    PoolRouter, RoutingStrategy,
    util::{lock, now_ms},
};
use async_trait::async_trait;
use std::{
    cmp::Ordering,
    sync::{Arc, atomic::Ordering as AtomicOrdering},
};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

impl ManagedPoolRouter {
    fn select_endpoint(
        &self,
        req: &PoolAcquireRequest,
    ) -> Option<(String, Arc<Semaphore>, watch::Receiver<u32>)> {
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
            .filter(|index| {
                let state = &endpoints[*index];
                state.semaphore.available_permits()
                    >= usize::try_from(*state.permits_per_acquire.borrow()).unwrap_or(usize::MAX)
            })
            .collect::<Vec<_>>();
        let capacity_candidates = if with_capacity.is_empty() {
            &candidates
        } else {
            &with_capacity
        };

        let chosen = match &req.strategy {
            RoutingStrategy::StickyPriority => {
                // Prefer the sticky endpoint when it has capacity; if it is saturated and an
                // idle peer in the same pool has capacity, fail over rather than head-of-line
                // blocking. If all healthy endpoints are saturated, wait on the sticky endpoint.
                let sticky_index = req.thread_id.as_deref().and_then(|thread_id| {
                    let sticky = lock(&self.inner.sticky);
                    let id = sticky.get(&sticky_key(&req.pool_id, thread_id))?;
                    capacity_candidates
                        .iter()
                        .copied()
                        .find(|index| endpoints[*index].endpoint.id.as_str() == id.as_str())
                });
                match sticky_index {
                    Some(index) => index,
                    None => self.choose_weighted(endpoints.as_slice(), capacity_candidates, now),
                }
            }
            RoutingStrategy::MostRemaining => {
                self.choose_most_remaining(endpoints.as_slice(), capacity_candidates)
            }
            RoutingStrategy::ExpiringSoon => {
                self.choose_expiring_soon(endpoints.as_slice(), capacity_candidates, now)
            }
            RoutingStrategy::WeightedRoundRobin => {
                self.choose_weighted(endpoints.as_slice(), capacity_candidates, now)
            }
            RoutingStrategy::LowestLatency => {
                self.choose_lowest_latency(endpoints.as_slice(), capacity_candidates)
            }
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

    fn check_pool_breaker(&self, pool_id: &str, job_id: Option<&str>) -> Result<(), PoolError> {
        if self.has_open_ambiguity(|a| a.pool_id == pool_id || Some(a.job_id.as_str()) == job_id)? {
            Err(PoolError::NoHealthyEndpoint(pool_id.to_owned()))
        } else {
            Ok(())
        }
    }

    async fn acquire_inner(
        &self,
        mut req: PoolAcquireRequest,
        job_id: Option<&str>,
        strategy_override: Option<RoutingStrategy>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        if cancel.is_cancelled() {
            return Err(PoolError::Cancelled);
        }
        req.strategy = strategy_override
            .or_else(|| self.configured_strategy(&req.pool_id))
            .unwrap_or(req.strategy);
        self.check_pool_breaker(&req.pool_id, job_id)?;

        let mut attempts = 0u32;
        let mut resize_spins = 0u32;
        loop {
            if cancel.is_cancelled() {
                return Err(PoolError::Cancelled);
            }
            if attempts >= MAX_SELECTION_ATTEMPTS {
                return Err(PoolError::NoHealthyEndpoint(req.pool_id));
            }

            let Some((endpoint_id, semaphore, mut permits_per_acquire)) =
                self.select_endpoint(&req)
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

            // Revalidate eligibility and capacity after the wait, including any
            // changes made before the resize notification reached this request.
            let lease = {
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
                        state
                            .accept_permit(permit)
                            .map(|permit| (state.endpoint.clone(), permit))
                    })
            };

            let Some((endpoint, permit)) = lease else {
                attempts = attempts.saturating_add(1);
                continue;
            };

            // An ambiguous outcome may have arrived while this task waited.
            self.check_pool_breaker(&req.pool_id, job_id)?;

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
                    let secret = vault
                        .resolve(&endpoint.credential_ref)
                        .await
                        .map_err(|error| PoolError::Credential(error.to_string()))?;
                    self.check_pool_breaker(&req.pool_id, job_id)?;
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
        self.acquire_inner(req, None, None, cancel).await
    }

    /// An explicit override applies only to this lease. Otherwise selection
    /// uses the configured pool strategy, falling back to the request's strategy.
    pub async fn acquire_with_strategy(
        &self,
        req: PoolAcquireRequest,
        strategy_override: Option<RoutingStrategy>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_inner(req, None, strategy_override, cancel)
            .await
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
        self.acquire_inner(req, Some(job_id.as_str()), None, cancel)
            .await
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
        self.acquire_inner(req, None, None, cancel).await
    }

    fn report(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }
}

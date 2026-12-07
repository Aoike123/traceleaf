//! Routing strategies, capacity waits and post-wait breaker checks.

use super::{
    EndpointState, MAX_RESIZE_SPINS, MAX_SELECTION_ATTEMPTS, MAX_STICKY_ENTRIES, ManagedPoolRouter,
    sticky_key,
};
use crate::{
    AdaptiveCandidate, CliAuthMode, CliBackend, EndpointKind, EndpointKindFilter, EndpointOutcome,
    LlmProtocol, PoolAcquireRequest, PoolError, PoolLease, PoolRouter, QuotaGuardRegistry,
    RoutingStrategy,
    util::{lock, now_ms},
};
use async_trait::async_trait;
use std::{
    cmp::Ordering,
    collections::HashSet,
    sync::{Arc, atomic::Ordering as AtomicOrdering},
};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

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
            match &req.strategy {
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
                        None => {
                            self.choose_weighted(endpoints.as_slice(), capacity_candidates, now)
                        }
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
                            WHERE job_id = ?1 AND status IN ('ambiguous', 'accepted')
                         )",
                        [&jid_owned],
                        |row| row.get::<_, bool>(0),
                    )?)
                })
                .await
                .map_err(crate::pool_db::storage)?
            } else {
                lock(&self.inner.dispatches)
                    .get(jid)
                    .is_some_and(|e| matches!(e.status.as_str(), "ambiguous" | "accepted"))
            };
            if latched {
                return Err(PoolError::NoHealthyEndpoint(pool_id.to_owned()));
            }
        }
        Ok(())
    }

    async fn circuit_broken_accounts_async(&self) -> Result<HashSet<String>, PoolError> {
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

    async fn acquire_inner(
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
                        let generation = state.generation;
                        state
                            .accept_permit(permit)
                            .map(|permit| (state.endpoint.clone(), generation, permit))
                    })
            };

            let Some((endpoint, acquired_generation, permit)) = lease else {
                attempts = attempts.saturating_add(1);
                continue;
            };

            if let EndpointKind::LlmApi {
                protocol: LlmProtocol::Unknown(ref proto),
                ..
            } = endpoint.endpoint_kind
            {
                return Err(PoolError::UnsupportedProtocol(proto.clone()));
            }

            // An ambiguous outcome or circuit-broken account may have arrived while this task waited.
            self.check_pool_breaker_async(&req.pool_id, job_id).await?;
            let circuit_broken_after_wait = self.circuit_broken_accounts_async().await?;
            if endpoint_is_circuit_broken(&endpoint, &circuit_broken_after_wait) {
                drop(permit);
                attempts = attempts.saturating_add(1);
                continue;
            }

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
                    let resolved = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            drop(permit);
                            return Err(PoolError::Cancelled);
                        }
                        res = vault.resolve(&endpoint.credential_ref) => {
                            res.map_err(|error| PoolError::Credential(error.to_string()))?
                        }
                    };
                    if cancel.is_cancelled() {
                        drop(permit);
                        return Err(PoolError::Cancelled);
                    }
                    // Revalidate endpoint generation, semaphore identity, and availability
                    // after vault I/O so stale credentials never bind to mutated endpoints.
                    let still_valid = {
                        let now = now_ms();
                        let mut endpoints = lock(&self.inner.endpoints);
                        for state in endpoints.iter_mut() {
                            state.refresh(now);
                        }
                        endpoints
                            .iter()
                            .find(|state| state.endpoint.id == endpoint.id)
                            .is_some_and(|state| {
                                state.generation == acquired_generation
                                    && Arc::ptr_eq(&state.semaphore, &semaphore)
                                    && state.is_available(&req, now)
                            })
                    };
                    if !still_valid {
                        drop(permit);
                        attempts = attempts.saturating_add(1);
                        continue;
                    }
                    self.check_pool_breaker_async(&req.pool_id, job_id).await?;
                    let circuit_broken_after_vault = self.circuit_broken_accounts_async().await?;
                    if endpoint_is_circuit_broken(&endpoint, &circuit_broken_after_vault) {
                        drop(permit);
                        attempts = attempts.saturating_add(1);
                        continue;
                    }
                    resolved
                }
                None => None,
            };

            let attempt_id = self.inner.attempt_seq.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            return Ok(PoolLease::new(endpoint, secret, permit)
                .with_generation(acquired_generation)
                .with_attempt_id(attempt_id));
        }
    }

    /// Inherent mirror of [`PoolRouter::acquire`].
    pub async fn acquire(
        &self,
        req: PoolAcquireRequest,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_inner(req, None, None, None, cancel).await
    }

    /// Acquire while preferring a specific endpoint id when available.
    pub async fn acquire_preferred(
        &self,
        req: PoolAcquireRequest,
        preferred_endpoint_id: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_inner(req, None, None, preferred_endpoint_id, cancel)
            .await
    }

    /// An explicit override applies only to this lease. Otherwise selection
    /// uses the configured pool strategy, falling back to the request's strategy.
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

    pub async fn acquire_with_job(
        &self,
        req: PoolAcquireRequest,
        job_id: impl Into<String>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_for_job(req, job_id, cancel).await
    }

    /// Selects a healthy dialogue endpoint (`LlmApi | CliOAuth | CliDriver`) across `pool_chain`.
    ///
    /// Prefers non-exhausted pools and endpoints with `available_permits() > 0`, falling back
    /// to healthy-but-saturated endpoints before failing with [`PoolError::NoHealthyEndpoint`].
    pub fn resolve_adaptive_candidate(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&dyn Fn(&str) -> bool>,
    ) -> Result<AdaptiveCandidate, PoolError> {
        self.resolve_adaptive_candidate_for_thread(
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
            None,
            false,
        )
    }

    /// Context-aware variant of [`Self::resolve_adaptive_candidate`] honoring sticky thread
    /// affinity and vision capability requirements.
    #[expect(clippy::too_many_arguments, reason = "matches adaptive router context")]
    pub fn resolve_adaptive_candidate_for_thread(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&dyn Fn(&str) -> bool>,
        thread_id: Option<&str>,
        require_vision: bool,
    ) -> Result<AdaptiveCandidate, PoolError> {
        self.resolve_adaptive_candidate_at(
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
            thread_id,
            require_vision,
            now_ms(),
        )
    }

    /// Asynchronously selects a healthy dialogue endpoint (`LlmApi | CliOAuth | CliDriver`) across `pool_chain`.
    ///
    /// Offloads SQLite breaker and account-circuit checks onto the blocking thread pool.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::NoHealthyEndpoint`] when no eligible dialogue endpoint exists across
    /// `pool_chain`, or [`PoolError::Storage`] if fail-closed breaker state cannot be refreshed.
    pub async fn resolve_adaptive_candidate_async(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&(dyn for<'a> Fn(&'a str) -> bool + Send + Sync)>,
    ) -> Result<AdaptiveCandidate, PoolError> {
        self.resolve_adaptive_candidate_for_thread_async(
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
            None,
            false,
        )
        .await
    }

    /// Async context-aware variant honoring sticky thread affinity and vision capability requirements.
    ///
    /// Offloads SQLite breaker and account-circuit checks onto the blocking thread pool.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::NoHealthyEndpoint`] when no eligible dialogue endpoint exists across
    /// `pool_chain`, or [`PoolError::Storage`] if fail-closed breaker state cannot be refreshed.
    #[expect(clippy::too_many_arguments, reason = "matches adaptive router context")]
    pub async fn resolve_adaptive_candidate_for_thread_async(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&(dyn for<'a> Fn(&'a str) -> bool + Send + Sync)>,
        thread_id: Option<&str>,
        require_vision: bool,
    ) -> Result<AdaptiveCandidate, PoolError> {
        self.resolve_adaptive_candidate_at_async(
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
            thread_id,
            require_vision,
            now_ms(),
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "deterministic time-aware adaptive resolution"
    )]
    pub(crate) async fn resolve_adaptive_candidate_at_async(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&(dyn for<'a> Fn(&'a str) -> bool + Send + Sync)>,
        thread_id: Option<&str>,
        require_vision: bool,
        now: i64,
    ) -> Result<AdaptiveCandidate, PoolError> {
        if pool_chain.is_empty() {
            return Err(PoolError::NoHealthyEndpoint("adaptive".into()));
        }

        let effective_pools = expand_pool_chain_at(pool_chain, quota_guards, now);
        if effective_pools.is_empty() {
            return Err(PoolError::NoHealthyEndpoint(pool_chain[0].clone()));
        }

        let ambiguous_pools = self.open_ambiguous_pools_async().await?;
        let circuit_broken_accounts = self.circuit_broken_accounts_async().await?;
        let wrapper = budget_check.map(|f| move |id: &str| f(id));
        let sync_check = wrapper.as_ref().map(|w| w as &dyn Fn(&str) -> bool);
        self.resolve_adaptive_candidate_with_state(
            pool_chain,
            &effective_pools,
            &ambiguous_pools,
            &circuit_broken_accounts,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            sync_check,
            thread_id,
            require_vision,
            now,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "deterministic time-aware adaptive resolution"
    )]
    pub(crate) fn resolve_adaptive_candidate_at(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&dyn Fn(&str) -> bool>,
        thread_id: Option<&str>,
        require_vision: bool,
        now: i64,
    ) -> Result<AdaptiveCandidate, PoolError> {
        if pool_chain.is_empty() {
            return Err(PoolError::NoHealthyEndpoint("adaptive".into()));
        }

        let effective_pools = expand_pool_chain_at(pool_chain, quota_guards, now);
        if effective_pools.is_empty() {
            return Err(PoolError::NoHealthyEndpoint(pool_chain[0].clone()));
        }

        let ambiguous_pools = self.open_ambiguous_pools()?;
        let circuit_broken_accounts = self.circuit_broken_accounts()?;
        self.resolve_adaptive_candidate_with_state(
            pool_chain,
            &effective_pools,
            &ambiguous_pools,
            &circuit_broken_accounts,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
            thread_id,
            require_vision,
            now,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared pure in-memory adaptive endpoint selection"
    )]
    fn resolve_adaptive_candidate_with_state(
        &self,
        pool_chain: &[String],
        effective_pools: &[String],
        ambiguous_pools: &HashSet<String>,
        circuit_broken_accounts: &HashSet<String>,
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&dyn Fn(&str) -> bool>,
        thread_id: Option<&str>,
        require_vision: bool,
        now: i64,
    ) -> Result<AdaptiveCandidate, PoolError> {
        // Evaluate user-supplied budget closures outside `self.inner.endpoints` to prevent lock inversion.
        let budget_denied = if let Some(check) = budget_check {
            let account_ids: Vec<String> = {
                let endpoints = lock(&self.inner.endpoints);
                let mut seen = HashSet::new();
                endpoints
                    .iter()
                    .filter(|state| effective_pools.iter().any(|p| p == &state.endpoint.pool_id))
                    .filter_map(|state| state.endpoint.endpoint_kind.resolve_cli_driver())
                    .filter_map(|resolved| resolved.account_id)
                    .filter(|id| !circuit_broken_accounts.contains(id))
                    .filter(|id| seen.insert(id.clone()))
                    .collect()
            };
            account_ids
                .into_iter()
                .filter(|id| !check(id))
                .collect::<HashSet<_>>()
        } else {
            HashSet::new()
        };

        // Partition non-exhausted pools ahead of quota-exhausted pools so saturated healthy
        // pools in-chain still win pass 2 before any exhausted pool is considered.
        let (non_exhausted_pools, exhausted_pools): (Vec<&String>, Vec<&String>) =
            effective_pools.iter().partition(|pool_id| {
                !quota_guards.is_some_and(|guards| guards.is_exhausted_at(pool_id, now))
            });

        // Two passes per group: prefer pools with free semaphore permits first, then saturated healthy pools.
        for pool_group in [&non_exhausted_pools, &exhausted_pools] {
            if pool_group.is_empty() {
                continue;
            }
            for require_free_permit in [true, false] {
                for pool_id in pool_group.iter().copied() {
                    if ambiguous_pools.contains(pool_id) {
                        continue;
                    }
                    let strategy = self.effective_strategy(pool_id);
                    let req = PoolAcquireRequest {
                        pool_id: pool_id.clone(),
                        required_kind: Some(EndpointKindFilter::Dialogue),
                        model: model.map(str::to_owned),
                        thread_id: thread_id.map(str::to_owned),
                        require_vision,
                        strategy,
                        exclude_endpoint_ids: exclude_endpoint_ids.clone(),
                    };
                    let mut endpoints = lock(&self.inner.endpoints);
                    for state in endpoints.iter_mut() {
                        state.refresh(now);
                    }
                    let mut candidates = endpoints
                        .iter()
                        .enumerate()
                        .filter(|(_, state)| {
                            state.is_available(&req, now)
                                && account_budget_ok(
                                    &state.endpoint,
                                    circuit_broken_accounts,
                                    &budget_denied,
                                )
                                && (!require_free_permit || state.has_free_permit())
                        })
                        .map(|(index, _)| index)
                        .collect::<Vec<_>>();
                    if candidates.is_empty() {
                        continue;
                    }
                    if let Some(preferred) = preferred_cli_backend {
                        let matching: Vec<usize> = candidates
                            .iter()
                            .copied()
                            .filter(|idx| {
                                endpoints[*idx]
                                    .endpoint
                                    .endpoint_kind
                                    .resolve_cli_driver()
                                    .is_some_and(|d| d.driver_id == preferred.driver_id())
                            })
                            .collect();
                        if !matching.is_empty() {
                            candidates = matching;
                        }
                    }
                    let chosen = self.choose_candidate_index(
                        &req,
                        endpoints.as_slice(),
                        candidates.as_slice(),
                        now,
                    );
                    let chosen_ep = &endpoints[chosen].endpoint;
                    if let EndpointKind::LlmApi {
                        protocol: LlmProtocol::Unknown(ref proto),
                        ..
                    } = chosen_ep.endpoint_kind
                    {
                        return Err(PoolError::UnsupportedProtocol(proto.clone()));
                    }
                    return Ok(AdaptiveCandidate {
                        pool_id: chosen_ep.pool_id.clone(),
                        endpoint_id: chosen_ep.id.clone(),
                        endpoint_kind: chosen_ep.endpoint_kind.clone(),
                    });
                }
            }
        }

        Err(PoolError::NoHealthyEndpoint(pool_chain[0].clone()))
    }

    fn choose_candidate_index(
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

    fn circuit_broken_accounts(&self) -> Result<HashSet<String>, PoolError> {
        let db = lock(&self.inner.strategies).db.clone();
        let Some(db) = db else {
            return Ok(HashSet::new());
        };
        db.with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT account_id FROM accounts WHERE circuit_broken = 1")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            Ok(rows.collect::<Result<HashSet<_>, _>>()?)
        })
        .map_err(crate::pool_db::storage)
    }
}

fn expand_pool_chain_at(
    pool_chain: &[String],
    quota_guards: Option<&QuotaGuardRegistry>,
    now_ms: i64,
) -> Vec<String> {
    let mut non_exhausted = Vec::with_capacity(pool_chain.len());
    let mut exhausted = Vec::new();
    let mut seen = HashSet::new();
    for pool_id in pool_chain {
        let trimmed = pool_id.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
            continue;
        }
        if quota_guards.is_some_and(|guards| guards.is_exhausted_at(trimmed, now_ms)) {
            exhausted.push(trimmed.to_owned());
        } else {
            non_exhausted.push(trimmed.to_owned());
        }
    }
    non_exhausted.extend(exhausted);
    non_exhausted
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

fn account_budget_ok(
    endpoint: &crate::PoolEndpoint,
    circuit_broken_accounts: &HashSet<String>,
    budget_denied: &HashSet<String>,
) -> bool {
    let Some(resolved) = endpoint.endpoint_kind.resolve_cli_driver() else {
        return true;
    };
    let Some(account_id) = resolved.account_id.as_deref() else {
        return true;
    };
    !circuit_broken_accounts.contains(account_id) && !budget_denied.contains(account_id)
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
        self.acquire_inner(req, None, None, None, cancel).await
    }

    async fn acquire_preferred(
        &self,
        req: PoolAcquireRequest,
        preferred_endpoint_id: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_inner(req, None, None, preferred_endpoint_id, cancel)
            .await
    }

    fn resolve_adaptive_candidate(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&dyn Fn(&str) -> bool>,
    ) -> Result<AdaptiveCandidate, PoolError> {
        ManagedPoolRouter::resolve_adaptive_candidate(
            self,
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
        )
    }

    fn resolve_adaptive_candidate_for_thread(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&dyn Fn(&str) -> bool>,
        thread_id: Option<&str>,
        require_vision: bool,
    ) -> Result<AdaptiveCandidate, PoolError> {
        ManagedPoolRouter::resolve_adaptive_candidate_for_thread(
            self,
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
            thread_id,
            require_vision,
        )
    }

    async fn resolve_adaptive_candidate_async(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&(dyn for<'a> Fn(&'a str) -> bool + Send + Sync)>,
    ) -> Result<AdaptiveCandidate, PoolError> {
        ManagedPoolRouter::resolve_adaptive_candidate_async(
            self,
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
        )
        .await
    }

    async fn resolve_adaptive_candidate_for_thread_async(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&(dyn for<'a> Fn(&'a str) -> bool + Send + Sync)>,
        thread_id: Option<&str>,
        require_vision: bool,
    ) -> Result<AdaptiveCandidate, PoolError> {
        ManagedPoolRouter::resolve_adaptive_candidate_for_thread_async(
            self,
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
            thread_id,
            require_vision,
        )
        .await
    }

    fn report(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }

    fn report_for_lease(&self, lease: &PoolLease, outcome: EndpointOutcome) {
        self.record_lease_outcome(lease, outcome);
    }
}

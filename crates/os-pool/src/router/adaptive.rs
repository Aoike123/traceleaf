// Rust guideline compliant 2026-10-09

//! Adaptive pool-chain candidate resolution and `PoolRouter` trait implementation.

use std::collections::HashSet;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::ManagedPoolRouter;
use crate::util::{lock, now_ms};
use crate::{
    AdaptiveCandidate, CliBackend, EndpointKind, EndpointKindFilter, EndpointOutcome, LlmProtocol,
    PoolAcquireRequest, PoolError, PoolLease, PoolRouter, QuotaGuardRegistry,
};

impl ManagedPoolRouter {
    /// Selects a healthy dialogue endpoint (`LlmApi | CliOAuth | CliDriver`) across `pool_chain`.
    ///
    /// Prefers non-exhausted pools and endpoints with `available_permits() > 0`, falling back
    /// to healthy-but-saturated endpoints before failing with [`PoolError::NoHealthyEndpoint`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::NoHealthyEndpoint`] when no eligible dialogue endpoint exists across
    /// `pool_chain`, or [`PoolError::Storage`] if fail-closed breaker state cannot be refreshed.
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
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::NoHealthyEndpoint`] when no eligible dialogue endpoint exists across
    /// `pool_chain`, or [`PoolError::Storage`] if fail-closed breaker state cannot be refreshed.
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

        let (non_exhausted_pools, exhausted_pools): (Vec<&String>, Vec<&String>) =
            effective_pools.iter().partition(|pool_id| {
                !quota_guards.is_some_and(|guards| guards.is_exhausted_at(pool_id, now))
            });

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

    fn circuit_broken_accounts(&self) -> Result<HashSet<String>, PoolError> {
        let db = self.attached_db();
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

    fn report_for_lease_with_guard(
        &self,
        lease: &PoolLease,
        outcome: EndpointOutcome,
        quota_guards: Option<&QuotaGuardRegistry>,
    ) -> bool {
        self.record_lease_outcome_with_guard(lease, outcome, quota_guards)
            .accepted
    }
}

// Rust guideline compliant 2026-10-09

//! Endpoint health transitions, severity-ranked fencing, and durable media ambiguity accounting.

use std::sync::atomic::Ordering as AtomicOrdering;

use super::{
    ALERT_SEQ, AmbiguousAlert, DEFAULT_QUOTA_PAUSE_MS, EndpointHealth, ManagedPoolRouter,
    RATE_LIMIT_BASE_MS, RATE_LIMIT_CAP_MS, SERVER_ERROR_BASE_MS, SERVER_ERROR_CAP_MS, TrackedAlert,
    exponential_delay_ms,
};
use crate::util::{lock, now_ms, saturating_add_ms};
use crate::{
    EndpointKind, EndpointOutcome, OutcomeDecision, PoolError, PoolLease, QuotaGuardRegistry,
};

const SEV_OK: u8 = 0;
const SEV_SERVER_ERROR: u8 = 1;
const SEV_RATE_LIMITED: u8 = 2;
const SEV_QUOTA_EXHAUSTED: u8 = 3;
const SEV_AMBIGUOUS: u8 = 4;
const SEV_AUTH_INVALID: u8 = 5;

fn health_severity(health: &EndpointHealth, now: i64) -> u8 {
    match health {
        EndpointHealth::AuthInvalid { .. } => SEV_AUTH_INVALID,
        EndpointHealth::Ambiguous { .. } => SEV_AMBIGUOUS,
        EndpointHealth::QuotaExhausted { until_ms, .. } if now < *until_ms => SEV_QUOTA_EXHAUSTED,
        EndpointHealth::RateLimited { until_ms, .. } if now < *until_ms => SEV_RATE_LIMITED,
        EndpointHealth::ServerError { until_ms, .. } if now < *until_ms => SEV_SERVER_ERROR,
        _ => SEV_OK,
    }
}

fn outcome_severity(outcome: &EndpointOutcome) -> u8 {
    match outcome {
        EndpointOutcome::Ok { .. } => SEV_OK,
        EndpointOutcome::ServerError { .. } => SEV_SERVER_ERROR,
        EndpointOutcome::RateLimited { .. } => SEV_RATE_LIMITED,
        EndpointOutcome::QuotaExhausted { .. } => SEV_QUOTA_EXHAUSTED,
        EndpointOutcome::Ambiguous { .. } => SEV_AMBIGUOUS,
        EndpointOutcome::AuthInvalid { .. } => SEV_AUTH_INVALID,
    }
}

fn apply_guard_from_decision(
    decision: &OutcomeDecision,
    quota_guards: Option<&QuotaGuardRegistry>,
) {
    if decision.accepted
        && decision.quota_exhausted
        && let (Some(guards), Some(pool_id), Some(window)) =
            (quota_guards, decision.pool_id.as_deref(), decision.window)
    {
        guards.mark_exhausted(pool_id, decision.resets_at_ms, window);
    }
}

impl ManagedPoolRouter {
    /// Alias for callers that prefer an explicit verb on the router.
    pub fn report_outcome(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }

    /// Inherent mirror of [`crate::PoolRouter::report`], so simple call sites do not
    /// need to import the trait just to submit an outcome.
    pub fn report(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }

    /// Records an outcome reported by the transport layer.
    pub fn record_outcome(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        let _ = self.record_outcome_decision(endpoint_id, outcome);
    }

    /// Records an outcome reported by the transport layer and returns its acceptance decision.
    #[must_use]
    pub fn record_outcome_decision(
        &self,
        endpoint_id: &str,
        outcome: EndpointOutcome,
    ) -> OutcomeDecision {
        match self.try_record_outcome_decision(endpoint_id, outcome) {
            Ok(decision) => decision,
            Err(error) => {
                lock(&self.inner.ambiguities).record_persist_error(&error);
                OutcomeDecision::rejected(endpoint_id)
            }
        }
    }

    /// Records an outcome scoped to a specific [`PoolLease`] generation and attempt id.
    pub fn record_lease_outcome(&self, lease: &PoolLease, outcome: EndpointOutcome) {
        let _ = self.record_lease_outcome_decision(lease, outcome);
    }

    /// Records a lease-scoped outcome and returns the single router acceptance decision.
    #[must_use]
    pub fn record_lease_outcome_decision(
        &self,
        lease: &PoolLease,
        outcome: EndpointOutcome,
    ) -> OutcomeDecision {
        match self.try_record_lease_outcome_decision(lease, outcome) {
            Ok(decision) => decision,
            Err(error) => {
                lock(&self.inner.ambiguities).record_persist_error(&error);
                OutcomeDecision::rejected(lease.endpoint_id())
            }
        }
    }

    /// Records a lease-scoped outcome and updates `quota_guards` strictly from the accepted decision.
    #[must_use]
    pub fn record_lease_outcome_with_guard(
        &self,
        lease: &PoolLease,
        outcome: EndpointOutcome,
        quota_guards: Option<&QuotaGuardRegistry>,
    ) -> OutcomeDecision {
        let decision = self.record_lease_outcome_decision(lease, outcome);
        apply_guard_from_decision(&decision, quota_guards);
        decision
    }

    /// Records an outcome scoped to `(endpoint_id, endpoint_generation, attempt_id)`.
    pub fn record_outcome_at_attempt(
        &self,
        endpoint_id: &str,
        endpoint_generation: u64,
        attempt_id: u64,
        outcome: EndpointOutcome,
    ) {
        let _ = self.record_outcome_at_attempt_decision(
            endpoint_id,
            endpoint_generation,
            attempt_id,
            outcome,
        );
    }

    /// Records an attempt-scoped outcome and returns its acceptance decision.
    #[must_use]
    pub fn record_outcome_at_attempt_decision(
        &self,
        endpoint_id: &str,
        endpoint_generation: u64,
        attempt_id: u64,
        outcome: EndpointOutcome,
    ) -> OutcomeDecision {
        match self.try_record_outcome_at_attempt_decision(
            endpoint_id,
            endpoint_generation,
            attempt_id,
            outcome,
        ) {
            Ok(decision) => decision,
            Err(error) => {
                lock(&self.inner.ambiguities).record_persist_error(&error);
                OutcomeDecision::rejected(endpoint_id)
            }
        }
    }

    /// On a storage error the job stays latched and its write is retried on the next check.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if persisting an ambiguous breaker fails.
    pub fn try_record_outcome(
        &self,
        endpoint_id: &str,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        self.try_record_outcome_decision(endpoint_id, outcome)
            .map(|_| ())
    }

    /// Fallible variant of [`Self::record_outcome_decision`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if persisting an ambiguous breaker fails.
    pub fn try_record_outcome_decision(
        &self,
        endpoint_id: &str,
        outcome: EndpointOutcome,
    ) -> Result<OutcomeDecision, PoolError> {
        self.try_record_outcome_with_meta(endpoint_id, None, None, outcome)
    }

    /// Lease-scoped variant of [`Self::try_record_outcome`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if persisting an ambiguous breaker fails.
    pub fn try_record_lease_outcome(
        &self,
        lease: &PoolLease,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        self.try_record_lease_outcome_decision(lease, outcome)
            .map(|_| ())
    }

    /// Fallible lease-scoped variant returning the acceptance [`OutcomeDecision`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if persisting an ambiguous breaker fails.
    pub fn try_record_lease_outcome_decision(
        &self,
        lease: &PoolLease,
        outcome: EndpointOutcome,
    ) -> Result<OutcomeDecision, PoolError> {
        let attempt = lease.attempt_id();
        self.try_record_outcome_with_meta(
            lease.endpoint_id(),
            Some(lease.generation()),
            (attempt > 0).then_some(attempt),
            outcome,
        )
    }

    /// Attempt-scoped variant of [`Self::try_record_outcome`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if persisting an ambiguous breaker fails.
    pub fn try_record_outcome_at_attempt(
        &self,
        endpoint_id: &str,
        endpoint_generation: u64,
        attempt_id: u64,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        self.try_record_outcome_at_attempt_decision(
            endpoint_id,
            endpoint_generation,
            attempt_id,
            outcome,
        )
        .map(|_| ())
    }

    /// Fallible attempt-scoped variant returning the acceptance [`OutcomeDecision`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if persisting an ambiguous breaker fails.
    pub fn try_record_outcome_at_attempt_decision(
        &self,
        endpoint_id: &str,
        endpoint_generation: u64,
        attempt_id: u64,
        outcome: EndpointOutcome,
    ) -> Result<OutcomeDecision, PoolError> {
        self.try_record_outcome_with_meta(
            endpoint_id,
            Some(endpoint_generation),
            Some(attempt_id),
            outcome,
        )
    }

    fn try_record_outcome_with_meta(
        &self,
        endpoint_id: &str,
        expected_generation: Option<u64>,
        attempt_id: Option<u64>,
        outcome: EndpointOutcome,
    ) -> Result<OutcomeDecision, PoolError> {
        let now = now_ms();
        let (decision, alert_record, clear_sticky) = self.apply_in_memory_outcome_with_meta(
            endpoint_id,
            expected_generation,
            attempt_id,
            outcome,
            now,
        );

        if clear_sticky {
            let mut sticky = lock(&self.inner.sticky);
            sticky.retain(|_, id| id.as_str() != endpoint_id);
        }
        if let Some(record) = alert_record {
            lock(&self.inner.ambiguities).push_alert(record);
            self.refresh_breakers_sync()?;
        }
        Ok(decision)
    }

    pub(super) fn apply_in_memory_outcome_with_meta(
        &self,
        endpoint_id: &str,
        expected_generation: Option<u64>,
        attempt_id: Option<u64>,
        outcome: EndpointOutcome,
        now: i64,
    ) -> (OutcomeDecision, Option<TrackedAlert>, bool) {
        let mut alert_record = None;
        let mut clear_sticky = false;
        let mut endpoints = lock(&self.inner.endpoints);
        let Some(state) = endpoints
            .iter_mut()
            .find(|state| state.endpoint.id == endpoint_id)
        else {
            return (OutcomeDecision::rejected(endpoint_id), None, false);
        };
        if let Some(expected) = expected_generation
            && state.generation != expected
        {
            return (OutcomeDecision::rejected(endpoint_id), None, false);
        }
        state.refresh(now);

        let mut fences = lock(&self.inner.outcome_fences);
        let fence = fences.entry(endpoint_id.to_owned()).or_default();
        if fence.generation != state.generation {
            fence.generation = state.generation;
            fence.last_cooldown_attempt = None;
            fence.last_cooldown_severity = SEV_OK;
        }

        let pool_id = state.endpoint.pool_id.clone();
        let active_sev = health_severity(&state.health, now);
        let incoming_sev = outcome_severity(&outcome);
        let terminal = state.health.is_fail_closed();

        let mut decision = OutcomeDecision {
            accepted: false,
            pool_id: Some(pool_id.clone()),
            endpoint_id: endpoint_id.to_owned(),
            quota_exhausted: false,
            resets_at_ms: None,
            window: None,
        };

        let stale_cooldown_attempt =
            attempt_id.is_some_and(|aid| fence.last_cooldown_attempt.is_some_and(|fa| aid < fa));

        match outcome {
            EndpointOutcome::Ok { latency_ms } => {
                state.last_latency_ms = Some(latency_ms);
                let sample = latency_ms as f64;
                state.latency_ema_ms = Some(match state.latency_ema_ms {
                    Some(previous) => previous * 0.7 + sample * 0.3,
                    None => sample,
                });
                let active_cooldown = active_sev > SEV_OK;
                let active_quota_exhausted = matches!(
                    state.health,
                    EndpointHealth::QuotaExhausted { until_ms, .. } if now < until_ms
                );
                let preserve_cooldown = stale_cooldown_attempt
                    || active_quota_exhausted
                    || (attempt_id.is_none() && active_cooldown);
                if !preserve_cooldown && !terminal {
                    state.consecutive_rate_limits = 0;
                    state.consecutive_server_errors = 0;
                    state.health = EndpointHealth::Healthy;
                    decision.accepted = true;
                }
            }
            EndpointOutcome::RateLimited { retry_after_ms } => {
                let superseded = terminal
                    || incoming_sev < active_sev
                    || (stale_cooldown_attempt && incoming_sev <= fence.last_cooldown_severity);
                if !superseded {
                    if let Some(aid) = attempt_id {
                        fence.record_cooldown(aid, incoming_sev);
                    }
                    state.consecutive_rate_limits = state.consecutive_rate_limits.saturating_add(1);
                    state.consecutive_server_errors = 0;
                    let attempts = state.consecutive_rate_limits;
                    let delay_ms = match retry_after_ms {
                        Some(ms) => ms.clamp(1, 86_400_000),
                        None => {
                            exponential_delay_ms(RATE_LIMIT_BASE_MS, attempts, RATE_LIMIT_CAP_MS)
                        }
                    };
                    state.health = EndpointHealth::RateLimited {
                        until_ms: saturating_add_ms(now, delay_ms),
                        attempts,
                    };
                    decision.accepted = true;
                }
            }
            EndpointOutcome::QuotaExhausted {
                resets_at_ms,
                window,
            } => {
                let superseded = terminal
                    || incoming_sev < active_sev
                    || (stale_cooldown_attempt && incoming_sev <= fence.last_cooldown_severity);
                if !superseded {
                    if let Some(aid) = attempt_id {
                        fence.record_cooldown(aid, incoming_sev);
                    }
                    let until_ms = resets_at_ms
                        .unwrap_or_else(|| saturating_add_ms(now, DEFAULT_QUOTA_PAUSE_MS));
                    state.health = EndpointHealth::QuotaExhausted { until_ms, window };
                    state.remaining_fraction = Some(0.0);
                    state.resets_at_ms = Some(until_ms);
                    state.quota_window = Some(window);
                    decision.accepted = true;
                    decision.quota_exhausted = true;
                    decision.resets_at_ms = resets_at_ms;
                    decision.window = Some(window);
                }
            }
            EndpointOutcome::AuthInvalid { reason: _ } => {
                state.health = EndpointHealth::AuthInvalid { since_ms: now };
                state.consecutive_rate_limits = 0;
                state.consecutive_server_errors = 0;
                clear_sticky = true;
                decision.accepted = true;
            }
            EndpointOutcome::ServerError { status: _ } => {
                let superseded = terminal
                    || incoming_sev < active_sev
                    || (stale_cooldown_attempt && incoming_sev <= fence.last_cooldown_severity);
                if !superseded {
                    if let Some(aid) = attempt_id {
                        fence.record_cooldown(aid, incoming_sev);
                    }
                    state.consecutive_server_errors =
                        state.consecutive_server_errors.saturating_add(1);
                    state.consecutive_rate_limits = 0;
                    let consecutive = state.consecutive_server_errors;
                    let delay_ms = exponential_delay_ms(
                        SERVER_ERROR_BASE_MS,
                        consecutive,
                        SERVER_ERROR_CAP_MS,
                    );
                    state.health = EndpointHealth::ServerError {
                        until_ms: saturating_add_ms(now, delay_ms),
                        consecutive,
                    };
                    decision.accepted = true;
                }
            }
            EndpointOutcome::Ambiguous { job_id, detail } => {
                state.consecutive_rate_limits = 0;
                state.consecutive_server_errors = 0;
                clear_sticky = true;
                decision.accepted = true;
                let seq = ALERT_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
                let driver_id = match &state.endpoint.endpoint_kind {
                    EndpointKind::MediaDriver { driver_id, .. } => driver_id.clone(),
                    _ => "unknown".into(),
                };
                alert_record = Some(TrackedAlert {
                    alert: AmbiguousAlert {
                        alert_id: format!("ambiguous-{now}-{}-{seq}", std::process::id()),
                        pool_id,
                        endpoint_id: endpoint_id.to_string(),
                        job_id,
                        detail,
                        created_at_ms: now,
                        resolved: false,
                        resolved_at_ms: None,
                    },
                    driver_id,
                    needs_save: true,
                    drained: false,
                });
            }
        }
        (decision, alert_record, clear_sticky)
    }
}

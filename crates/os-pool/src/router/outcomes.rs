//! Endpoint health transitions and durable accounting for ambiguous media jobs.

use super::{
    ALERT_SEQ, AmbiguousAlert, DEFAULT_QUOTA_PAUSE_MS, EndpointHealth, ManagedPoolRouter,
    RATE_LIMIT_BASE_MS, RATE_LIMIT_CAP_MS, SERVER_ERROR_BASE_MS, SERVER_ERROR_CAP_MS, TrackedAlert,
    exponential_delay_ms,
};
use crate::{
    EndpointOutcome, PoolError,
    util::{lock, now_ms, saturating_add_ms},
};
use std::sync::atomic::Ordering as AtomicOrdering;

impl ManagedPoolRouter {
    /// Alias for callers that prefer an explicit verb on the router.
    pub fn report_outcome(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }

    /// Inherent mirror of [`PoolRouter::report`], so simple call sites do not
    /// need to import the trait just to submit an outcome.
    pub fn report(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }

    /// Record an outcome reported by the transport layer.
    pub fn record_outcome(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        if let Err(error) = self.try_record_outcome(endpoint_id, outcome) {
            eprintln!("Failed to persist media ambiguity for {endpoint_id}: {error}");
        }
    }

    /// On a storage error the job stays latched and its write is retried on the next check.
    pub fn try_record_outcome(
        &self,
        endpoint_id: &str,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        let mut alert_record = None;
        let mut clear_sticky = false;
        {
            let mut endpoints = lock(&self.inner.endpoints);
            let Some(state) = endpoints
                .iter_mut()
                .find(|state| state.endpoint.id == endpoint_id)
            else {
                return Ok(());
            };
            let pool_id = state.endpoint.pool_id.clone();
            let terminal = state.health.is_fail_closed();
            match outcome {
                EndpointOutcome::Ok { latency_ms } => {
                    state.last_latency_ms = Some(latency_ms);
                    let sample = latency_ms as f64;
                    state.latency_ema_ms = Some(match state.latency_ema_ms {
                        Some(previous) => previous * 0.7 + sample * 0.3,
                        None => sample,
                    });
                    state.consecutive_rate_limits = 0;
                    state.consecutive_server_errors = 0;
                    if !state.health.is_fail_closed() {
                        state.health = EndpointHealth::Healthy;
                    }
                }
                EndpointOutcome::RateLimited { retry_after_ms } => {
                    state.consecutive_rate_limits = state.consecutive_rate_limits.saturating_add(1);
                    state.consecutive_server_errors = 0;
                    let attempts = state.consecutive_rate_limits;
                    let delay_ms = match retry_after_ms {
                        Some(ms) => ms.max(1).min(86_400_000),
                        None => {
                            exponential_delay_ms(RATE_LIMIT_BASE_MS, attempts, RATE_LIMIT_CAP_MS)
                        }
                    };
                    if !terminal {
                        state.health = EndpointHealth::RateLimited {
                            until_ms: saturating_add_ms(now, delay_ms),
                            attempts,
                        };
                    }
                }
                EndpointOutcome::QuotaExhausted {
                    resets_at_ms,
                    window,
                } => {
                    let until_ms = resets_at_ms
                        .unwrap_or_else(|| saturating_add_ms(now, DEFAULT_QUOTA_PAUSE_MS));
                    if !terminal {
                        state.health = EndpointHealth::QuotaExhausted {
                            until_ms,
                            window: window.clone(),
                        };
                    }
                    state.remaining_fraction = Some(0.0);
                    state.resets_at_ms = Some(until_ms);
                    state.quota_window = Some(window);
                }
                EndpointOutcome::AuthInvalid { reason } => {
                    let _ = reason;
                    state.health = EndpointHealth::AuthInvalid { since_ms: now };
                    state.consecutive_rate_limits = 0;
                    state.consecutive_server_errors = 0;
                    clear_sticky = true;
                }
                EndpointOutcome::ServerError { status } => {
                    let _ = status;
                    state.consecutive_server_errors =
                        state.consecutive_server_errors.saturating_add(1);
                    state.consecutive_rate_limits = 0;
                    let consecutive = state.consecutive_server_errors;
                    let delay_ms = exponential_delay_ms(
                        SERVER_ERROR_BASE_MS,
                        consecutive,
                        SERVER_ERROR_CAP_MS,
                    );
                    if !terminal {
                        state.health = EndpointHealth::ServerError {
                            until_ms: saturating_add_ms(now, delay_ms),
                            consecutive,
                        };
                    }
                }
                EndpointOutcome::Ambiguous { job_id, detail } => {
                    state.consecutive_rate_limits = 0;
                    state.consecutive_server_errors = 0;
                    clear_sticky = true;
                    let seq = ALERT_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
                    let driver_id = match &state.endpoint.endpoint_kind {
                        crate::EndpointKind::MediaDriver { driver_id, .. } => driver_id.clone(),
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
        }

        if clear_sticky {
            let mut sticky = lock(&self.inner.sticky);
            sticky.retain(|_, id| id.as_str() != endpoint_id);
        }
        if let Some(record) = alert_record {
            let mut breakers = lock(&self.inner.ambiguities);
            breakers.records.push(record);
            breakers.refresh()?;
        }
        Ok(())
    }
}

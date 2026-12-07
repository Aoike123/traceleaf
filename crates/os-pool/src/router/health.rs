//! Coarse endpoint health states, status snapshots, and media breaker alerts.

use serde::{Deserialize, Serialize};

use crate::{PoolEndpoint, QuotaWindowKind};

/// Coarse runtime health state for one endpoint.
///
/// `AuthInvalid` and `Ambiguous` are terminal until an explicit reauth /
/// ambiguity resolution. All other cooldowns recover lazily when their
/// timestamp passes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EndpointHealth {
    Healthy,
    RateLimited {
        until_ms: i64,
        attempts: u32,
    },
    QuotaExhausted {
        until_ms: i64,
        window: QuotaWindowKind,
    },
    AuthInvalid {
        since_ms: i64,
    },
    ServerError {
        until_ms: i64,
        consecutive: u32,
    },
    /// Fail-closed media breaker. Never retried automatically.
    Ambiguous {
        since_ms: i64,
        job_id: String,
    },
}

impl EndpointHealth {
    /// Whether the state allows new acquisitions at `now_ms`.
    pub fn is_available_at(&self, now_ms: i64) -> bool {
        match self {
            EndpointHealth::Healthy => true,
            EndpointHealth::RateLimited { until_ms, .. }
            | EndpointHealth::ServerError { until_ms, .. }
            | EndpointHealth::QuotaExhausted { until_ms, .. } => now_ms >= *until_ms,
            EndpointHealth::AuthInvalid { .. } | EndpointHealth::Ambiguous { .. } => false,
        }
    }

    /// `true` for states which require an explicit human/operator transition.
    pub fn is_fail_closed(&self) -> bool {
        matches!(
            self,
            EndpointHealth::AuthInvalid { .. } | EndpointHealth::Ambiguous { .. }
        )
    }

    pub fn cooldown_until_ms(&self) -> Option<i64> {
        match self {
            EndpointHealth::RateLimited { until_ms, .. }
            | EndpointHealth::ServerError { until_ms, .. }
            | EndpointHealth::QuotaExhausted { until_ms, .. } => Some(*until_ms),
            EndpointHealth::Healthy
            | EndpointHealth::AuthInvalid { .. }
            | EndpointHealth::Ambiguous { .. } => None,
        }
    }
}

/// CEO attention item emitted whenever an ambiguous media job trips the breaker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbiguousAlert {
    pub alert_id: String,
    pub pool_id: String,
    pub endpoint_id: String,
    pub job_id: String,
    pub detail: String,
    pub created_at_ms: i64,
    pub resolved: bool,
    pub resolved_at_ms: Option<i64>,
}

/// Snapshot of an endpoint for diagnostics and UI rendering.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EndpointStatus {
    pub endpoint: PoolEndpoint,
    pub health: EndpointHealth,
    pub latency_ms: Option<u64>,
    pub remaining_fraction: Option<f64>,
    pub resets_at_ms: Option<i64>,
    pub quota_window: Option<QuotaWindowKind>,
    /// Permits held by acquisitions, including reservations while a lower limit takes effect.
    pub in_flight: u32,
}

pub(super) fn exponential_delay_ms(base_ms: u64, attempts: u32, cap_ms: u64) -> u64 {
    let shift = attempts.saturating_sub(1).min(20);
    base_ms.saturating_mul(1u64 << shift).min(cap_ms)
}

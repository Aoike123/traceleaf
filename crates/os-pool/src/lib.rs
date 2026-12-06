//! Unified official direct-connect traffic pool router (sticky API pools, CLI OAuth account pools, and media driver pools).
//! Strictly NO local reverse proxy: Track A selects endpoints in-process; Track B isolates CLI homes.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use thiserror::Error;
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmProtocol {
    OpenaiCompletions,
    OpenaiResponses,
    AnthropicMessages,
    GoogleGenerativeAi,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliBackend {
    Codex,
    Gemini,
    Dsh,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EndpointKind {
    LlmApi {
        protocol: LlmProtocol,
        base_url: String,
    },
    CliOAuth {
        backend: CliBackend,
        isolated_home: PathBuf,
        account_id: String,
    },
    MediaDriver {
        driver_id: String,
        base_url: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingStrategy {
    StickyPriority,
    MostRemaining,
    ExpiringSoon,
    WeightedRoundRobin,
    LowestLatency,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PoolEndpoint {
    pub id: String,
    pub pool_id: String,
    pub endpoint_kind: EndpointKind,
    pub credential_ref: String,
    pub models: Vec<String>,
    pub weight: u32,
    pub max_concurrency: u32,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct PoolAcquireRequest {
    pub pool_id: String,
    pub model: Option<String>,
    pub thread_id: Option<String>,
    pub require_vision: bool,
    pub strategy: RoutingStrategy,
    pub exclude_endpoint_ids: HashSet<String>,
}

/// Drop automatically returns the concurrency semaphore permit and zeroes out the secret.
pub struct PoolLease {
    pub endpoint: PoolEndpoint,
    pub secret: Option<Zeroizing<String>>,
    pub permit: OwnedSemaphorePermit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaWindowKind {
    FiveHour,
    Weekly,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EndpointOutcome {
    Ok {
        latency_ms: u64,
    },
    RateLimited {
        retry_after_ms: Option<u64>,
    },
    QuotaExhausted {
        resets_at_ms: Option<i64>,
        window: QuotaWindowKind,
    },
    AuthInvalid {
        reason: String,
    },
    ServerError {
        #[serde(rename = "http_status")]
        status: u16,
    },
    /// Media generation invariant: fail-closed on ambiguous upstream state to avoid double billing.
    Ambiguous {
        job_id: String,
        detail: String,
    },
}

#[derive(Debug, Error)]
pub enum PoolError {
    #[error("no healthy endpoint available in pool `{0}`")]
    NoHealthyEndpoint(String),
    #[error("cancelled while waiting for pool concurrency slot")]
    Cancelled,
    #[error("credential error: {0}")]
    Credential(String),
    #[error("storage error: {0}")]
    Storage(String),
}

#[async_trait]
pub trait PoolRouter: Send + Sync {
    async fn acquire(
        &self,
        req: PoolAcquireRequest,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError>;

    fn report(&self, endpoint_id: &str, outcome: EndpointOutcome);
}

/// Redacts the leased credential while still making error paths ergonomic.
impl std::fmt::Debug for PoolLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PoolLease")
            .field("endpoint", &self.endpoint)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .field("permit", &"<held>")
            .finish()
    }
}

mod autowake;
mod pool_db;
mod quota;
mod registry;
mod router;
mod util;

pub use autowake::{AutoWake, AutoWakePhase, AutoWakeSnapshot};
pub use pool_db::PoolEndpointStore;
pub use quota::{DEFAULT_QUOTA_PAUSE_MS, PoolSelection, QuotaGuard, QuotaGuardSnapshot};
pub use registry::{
    CodexAccount, CodexAccountRegistry, RateLimitSnapshot, RegistryError, prepare_isolated_home,
};
pub use router::{AmbiguousAlert, EndpointHealth, EndpointStatus, ManagedPoolRouter};

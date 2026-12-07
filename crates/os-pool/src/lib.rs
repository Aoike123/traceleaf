//! Unified official direct-connect traffic pool router (sticky API pools, CLI OAuth account pools, and media driver pools).
//! Strictly NO local reverse proxy: Track A selects endpoints in-process; Track B isolates CLI homes.

use async_trait::async_trait;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use thiserror::Error;
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LlmProtocol {
    OpenaiCompletions,
    OpenaiResponses,
    AnthropicMessages,
    GoogleGenerativeAi,
    Unknown(String),
}

impl LlmProtocol {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::OpenaiCompletions => "openai_completions",
            Self::OpenaiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
            Self::GoogleGenerativeAi => "google_generative_ai",
            Self::Unknown(raw) => raw.as_str(),
        }
    }

    #[must_use]
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }

    pub fn from_wire_str(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("llm protocol must not be empty".to_owned());
        }
        Ok(match trimmed {
            "openai_completions" => Self::OpenaiCompletions,
            "openai_responses" => Self::OpenaiResponses,
            "anthropic_messages" => Self::AnthropicMessages,
            "google_generative_ai" => Self::GoogleGenerativeAi,
            other => Self::Unknown(other.to_owned()),
        })
    }
}

impl Serialize for LlmProtocol {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LlmProtocol {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_wire_str(&raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliProtocol {
    Acp,
    CodexAppServer,
    DshHeadlessJson,
    DshRpc,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliAuthMode {
    #[default]
    IsolatedHome,
    ApiKeyIsolated,
    HostAuth,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CliBackend {
    Agy,
    Codex,
    Gemini,
    Dsh,
    Custom(String),
}

impl CliBackend {
    pub fn driver_id(&self) -> &str {
        match self {
            CliBackend::Agy => "agy",
            CliBackend::Codex => "codex",
            CliBackend::Gemini => "gemini",
            CliBackend::Dsh => "dsh",
            CliBackend::Custom(id) => id.as_str(),
        }
    }

    pub fn from_driver_id(raw: &str) -> Self {
        let trimmed = raw.trim();
        match trimmed {
            "agy" => CliBackend::Agy,
            "codex" => CliBackend::Codex,
            "gemini" => CliBackend::Gemini,
            "dsh" => CliBackend::Dsh,
            other => CliBackend::Custom(other.to_string()),
        }
    }
}

impl Serialize for CliBackend {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.driver_id())
    }
}

impl<'de> Deserialize<'de> for CliBackend {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(serde::de::Error::custom("cli backend must not be empty"));
        }
        Ok(Self::from_driver_id(trimmed))
    }
}

fn default_mcp_server_name() -> String {
    "studio".to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliDriverSpec {
    pub driver_id: String,
    pub display_name: String,
    pub protocol: CliProtocol,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub auth_mode: CliAuthMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_protocol: Option<LlmProtocol>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_env: BTreeMap<String, String>,
    #[serde(default = "default_mcp_server_name")]
    pub mcp_server_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sandbox_args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCliDriver {
    pub driver_id: String,
    pub protocol: CliProtocol,
    pub command: String,
    pub args: Vec<String>,
    pub auth_mode: CliAuthMode,
    pub isolated_home: Option<PathBuf>,
    pub account_id: Option<String>,
    pub api_key_env: Option<String>,
    pub base_url: Option<String>,
    pub api_protocol: Option<LlmProtocol>,
    pub extra_env: BTreeMap<String, String>,
    pub sandbox_args: Vec<String>,
}

pub fn builtin_cli_presets() -> Vec<CliDriverSpec> {
    vec![
        CliDriverSpec {
            driver_id: "agy".into(),
            display_name: "Antigravity CLI".into(),
            protocol: CliProtocol::Acp,
            command: "agy".into(),
            args: vec!["acp".into(), "--stdio".into()],
            auth_mode: CliAuthMode::HostAuth,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: BTreeMap::new(),
            mcp_server_name: "studio".into(),
            sandbox_args: vec!["--sandbox".into()],
        },
        CliDriverSpec {
            driver_id: "codex".into(),
            display_name: "OpenAI Codex CLI".into(),
            protocol: CliProtocol::CodexAppServer,
            command: "codex".into(),
            args: vec!["app-server".into()],
            auth_mode: CliAuthMode::IsolatedHome,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: BTreeMap::new(),
            mcp_server_name: "studio".into(),
            sandbox_args: Vec::new(),
        },
        CliDriverSpec {
            driver_id: "gemini".into(),
            display_name: "Gemini CLI".into(),
            protocol: CliProtocol::Acp,
            command: "gemini".into(),
            args: vec!["--acp".into()],
            auth_mode: CliAuthMode::IsolatedHome,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: BTreeMap::new(),
            mcp_server_name: "studio".into(),
            sandbox_args: Vec::new(),
        },
        CliDriverSpec {
            driver_id: "dsh".into(),
            display_name: "DeepSeek Harness".into(),
            protocol: CliProtocol::DshHeadlessJson,
            command: "dsh".into(),
            args: vec!["--profile".into(), "headless".into(), "--json".into()],
            auth_mode: CliAuthMode::ApiKeyIsolated,
            api_key_env: Some("MERIDIAN_DSH_API_KEY".into()),
            base_url: None,
            api_protocol: Some(LlmProtocol::OpenaiCompletions),
            extra_env: BTreeMap::new(),
            mcp_server_name: "studio".into(),
            sandbox_args: Vec::new(),
        },
    ]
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
    CliDriver {
        driver_id: String,
        protocol: CliProtocol,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        auth_mode: CliAuthMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        isolated_home: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key_env: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_protocol: Option<LlmProtocol>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        extra_env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sandbox_args: Vec<String>,
    },
    MediaDriver {
        driver_id: String,
        base_url: Option<String>,
    },
}

impl EndpointKind {
    pub fn resolve_cli_driver(&self) -> Option<ResolvedCliDriver> {
        match self {
            EndpointKind::CliOAuth {
                backend,
                isolated_home,
                account_id,
            } => {
                let (protocol, command, args, sandbox_args) = match backend {
                    CliBackend::Codex => (
                        CliProtocol::CodexAppServer,
                        "codex".to_string(),
                        vec!["app-server".to_string()],
                        Vec::new(),
                    ),
                    CliBackend::Gemini => (
                        CliProtocol::Acp,
                        "gemini".to_string(),
                        vec!["--acp".to_string()],
                        Vec::new(),
                    ),
                    CliBackend::Agy => (
                        CliProtocol::Acp,
                        "agy".to_string(),
                        vec!["acp".to_string(), "--stdio".to_string()],
                        vec!["--sandbox".to_string()],
                    ),
                    CliBackend::Dsh => (
                        CliProtocol::DshRpc,
                        "dsh".to_string(),
                        vec![
                            "--stdio".to_string(),
                            "--sandbox".to_string(),
                            "read-only".to_string(),
                        ],
                        Vec::new(),
                    ),
                    CliBackend::Custom(id) => (
                        CliProtocol::Acp,
                        id.clone(),
                        vec!["--acp".to_string()],
                        Vec::new(),
                    ),
                };
                Some(ResolvedCliDriver {
                    driver_id: backend.driver_id().to_string(),
                    protocol,
                    command,
                    args,
                    auth_mode: CliAuthMode::IsolatedHome,
                    isolated_home: Some(isolated_home.clone()),
                    account_id: Some(account_id.clone()),
                    api_key_env: None,
                    base_url: None,
                    api_protocol: None,
                    extra_env: BTreeMap::new(),
                    sandbox_args,
                })
            }
            EndpointKind::CliDriver {
                driver_id,
                protocol,
                command,
                args,
                auth_mode,
                isolated_home,
                account_id,
                api_key_env,
                base_url,
                api_protocol,
                extra_env,
                sandbox_args,
            } => Some(ResolvedCliDriver {
                driver_id: driver_id.clone(),
                protocol: protocol.clone(),
                command: command.clone(),
                args: args.clone(),
                auth_mode: auth_mode.clone(),
                isolated_home: isolated_home.clone(),
                account_id: account_id.clone(),
                api_key_env: api_key_env.clone(),
                base_url: base_url.clone(),
                api_protocol: api_protocol.clone(),
                extra_env: extra_env.clone(),
                sandbox_args: sandbox_args.clone(),
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingStrategy {
    #[default]
    StickyPriority,
    MostRemaining,
    ExpiringSoon,
    WeightedRoundRobin,
    LowestLatency,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndpointKindFilter {
    LlmApi,
    Cli,
    Dialogue,
    MediaDriver,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdaptiveCandidate {
    pub pool_id: String,
    pub endpoint_id: String,
    pub endpoint_kind: EndpointKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolAcquireRequest {
    pub pool_id: String,
    pub required_kind: Option<EndpointKindFilter>,
    pub model: Option<String>,
    pub thread_id: Option<String>,
    pub require_vision: bool,
    /// Selection policy when the managed pool has no configured strategy.
    pub strategy: RoutingStrategy,
    pub exclude_endpoint_ids: HashSet<String>,
}

/// Default owner-lease lifetime (in milliseconds) for a `submitting` dispatch ledger row.
///
/// Covers the outbound submit HTTP request and initial acknowledgement before a caller's
/// heartbeat or expiry takeover can transition an abandoned `'submitting'` row to `'ambiguous'`.
pub const DEFAULT_SUBMIT_LEASE_TTL_MS: i64 = 30_000;

/// Durable dispatch ledger intent persisted before sending an outbound media request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchIntent {
    pub job_id: String,
    pub request_key: Option<String>,
    pub dispatch_epoch: i64,
    pub pool_id: String,
    pub endpoint_id: String,
    pub endpoint_generation: u64,
    pub driver_id: String,
    pub output_rel_path: Option<String>,
}

/// Optional lease and fingerprint metadata attached to a [`DispatchIntent`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchIntentOptions {
    pub owner_lease_id: Option<String>,
    pub lease_ttl_ms: Option<i64>,
    pub request_fingerprint: Option<String>,
}

/// Type alias matching downstream media dispatch callers.
pub type NewDispatchIntent = DispatchIntent;

/// Lease, ambiguity-proof, and request-fingerprint metadata from migration `0008`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchLeaseMeta {
    #[serde(default)]
    pub owner_lease_id: Option<String>,
    #[serde(default)]
    pub lease_expires_at_ms: Option<i64>,
    #[serde(default)]
    pub ambiguous_ever: bool,
    #[serde(default)]
    pub upstream_unbilled_proof: bool,
    #[serde(default)]
    pub resolution_proof_json: Option<String>,
    #[serde(default)]
    pub request_fingerprint: Option<String>,
}

/// Durable row stored in `job_dispatch_ledger`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchLedgerEntry {
    pub job_id: String,
    pub request_key: Option<String>,
    pub dispatch_epoch: i64,
    pub pool_id: String,
    pub endpoint_id: String,
    pub endpoint_generation: u64,
    pub driver_id: String,
    pub remote_job_id: Option<String>,
    pub status: String,
    pub output_rel_path: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(flatten, default)]
    pub lease_meta: Box<DispatchLeaseMeta>,
}

impl DispatchLedgerEntry {
    /// Returns the owner lease identifier protecting an active `'submitting'` row.
    #[must_use]
    pub fn owner_lease_id(&self) -> Option<&str> {
        self.lease_meta.owner_lease_id.as_deref()
    }

    /// Returns the Unix-epoch millisecond expiry timestamp of the submit owner lease.
    #[must_use]
    pub fn lease_expires_at_ms(&self) -> Option<i64> {
        self.lease_meta.lease_expires_at_ms
    }

    /// Returns whether this dispatch row has ever entered `'ambiguous'` state.
    #[must_use]
    pub fn ambiguous_ever(&self) -> bool {
        self.lease_meta.ambiguous_ever
    }

    /// Returns whether human resolution supplied verifiable proof of upstream non-billing.
    #[must_use]
    pub fn upstream_unbilled_proof(&self) -> bool {
        self.lease_meta.upstream_unbilled_proof
    }

    /// Returns the JSON proof payload recorded during ambiguity resolution.
    #[must_use]
    pub fn resolution_proof_json(&self) -> Option<&str> {
        self.lease_meta.resolution_proof_json.as_deref()
    }

    /// Returns the canonical parameter fingerprint associated with this dispatch intent.
    #[must_use]
    pub fn request_fingerprint(&self) -> Option<&str> {
        self.lease_meta.request_fingerprint.as_deref()
    }
}

/// Precedence decision returned when probing all `#rN` dispatch slots under a base request key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchSlotDecision {
    Fresh {
        request_key: String,
        attempt_index: usize,
    },
    Resume {
        entry: DispatchLedgerEntry,
    },
    Replay {
        entry: DispatchLedgerEntry,
    },
    InProgress {
        job_id: String,
        lease_expires_at_ms: i64,
    },
    FrozenAmbiguous {
        job_id: String,
        reason: String,
    },
}

/// Drop automatically returns the concurrency semaphore permit and zeroes out the secret.
pub struct PoolLease {
    pub endpoint: PoolEndpoint,
    pub secret: Option<Zeroizing<String>>,
    pub permit: OwnedSemaphorePermit,
    pub generation: u64,
    pub attempt_id: u64,
    pub credential_digest: String,
    pub origin: Option<String>,
}

impl PoolLease {
    /// Constructs a [`PoolLease`] with computed credential digest and canonical origin.
    pub fn new(
        endpoint: PoolEndpoint,
        secret: Option<Zeroizing<String>>,
        permit: OwnedSemaphorePermit,
    ) -> Self {
        let credential_digest = compute_credential_digest(secret.as_deref().map(String::as_str));
        let origin = canonical_endpoint_origin(&endpoint.endpoint_kind);
        Self {
            endpoint,
            secret,
            permit,
            generation: 1,
            attempt_id: 0,
            credential_digest,
            origin,
        }
    }

    /// Attaches an explicit endpoint generation to this lease.
    #[must_use]
    pub fn with_generation(mut self, generation: u64) -> Self {
        self.generation = generation;
        self
    }

    /// Attaches a monotonic acquisition attempt identifier to this lease.
    #[must_use]
    pub fn with_attempt_id(mut self, attempt_id: u64) -> Self {
        self.attempt_id = attempt_id;
        self
    }

    /// Returns the actual acquired endpoint identifier.
    #[must_use]
    pub fn endpoint_id(&self) -> &str {
        &self.endpoint.id
    }

    /// Returns the endpoint configuration generation observed at acquire time.
    #[must_use]
    pub fn endpoint_generation(&self) -> u64 {
        self.generation
    }

    /// Returns the monotonic acquisition attempt identifier assigned to this lease.
    #[must_use]
    pub fn attempt_id(&self) -> u64 {
        self.attempt_id
    }
}

pub(crate) fn compute_credential_digest(secret: Option<&str>) -> String {
    use sha2::{Digest, Sha256};

    match secret {
        Some(value) => format!("sha256:{}", hex::encode(Sha256::digest(value.as_bytes()))),
        None => String::new(),
    }
}

pub(crate) fn canonical_endpoint_origin(kind: &EndpointKind) -> Option<String> {
    let raw = match kind {
        EndpointKind::LlmApi { base_url, .. } => Some(base_url.as_str()),
        EndpointKind::MediaDriver { base_url, .. } | EndpointKind::CliDriver { base_url, .. } => {
            base_url.as_deref()
        }
        EndpointKind::CliOAuth { .. } => None,
    }?;
    let trimmed = raw.trim();
    let (scheme_raw, rest) = trimmed.split_once("://")?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    if let Some(after_open) = authority.strip_prefix('[') {
        let (ipv6, tail) = after_open.split_once(']')?;
        let port = tail.strip_prefix(':').filter(|p| !p.is_empty());
        let is_default = matches!(
            (scheme.as_str(), port),
            ("http", Some("80")) | ("https", Some("443"))
        );
        let host_lower = ipv6.to_ascii_lowercase();
        if let Some(p) = port.filter(|_| !is_default) {
            Some(format!("{scheme}://[{host_lower}]:{p}"))
        } else {
            Some(format!("{scheme}://[{host_lower}]"))
        }
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) if !p.is_empty() => (h, Some(p)),
            Some((h, _)) => (h, None),
            None => (authority, None),
        };
        if host.is_empty() {
            return None;
        }
        let host_lower = host.trim_end_matches('.').to_ascii_lowercase();
        let is_default = matches!(
            (scheme.as_str(), port),
            ("http", Some("80")) | ("https", Some("443"))
        );
        if let Some(p) = port.filter(|_| !is_default) {
            Some(format!("{scheme}://{host_lower}:{p}"))
        } else {
            Some(format!("{scheme}://{host_lower}"))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    #[error("unsupported LLM protocol `{0}`")]
    UnsupportedProtocol(String),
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

    async fn acquire_preferred(
        &self,
        req: PoolAcquireRequest,
        _preferred_endpoint_id: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<PoolLease, PoolError> {
        self.acquire(req, cancel).await
    }

    /// Selects a healthy dialogue endpoint (`LlmApi | CliOAuth | CliDriver`) across `pool_chain`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::NoHealthyEndpoint`] when no eligible dialogue endpoint exists across
    /// `pool_chain`, or [`PoolError::Storage`] if fail-closed ambiguity state cannot be refreshed.
    fn resolve_adaptive_candidate(
        &self,
        pool_chain: &[String],
        _quota_guards: Option<&QuotaGuardRegistry>,
        _model: Option<&str>,
        _exclude_endpoint_ids: &HashSet<String>,
        _preferred_cli_backend: Option<&CliBackend>,
        _budget_check: Option<&dyn Fn(&str) -> bool>,
    ) -> Result<AdaptiveCandidate, PoolError> {
        Err(PoolError::NoHealthyEndpoint(
            pool_chain
                .first()
                .cloned()
                .unwrap_or_else(|| "adaptive".into()),
        ))
    }

    /// Context-aware variant of [`PoolRouter::resolve_adaptive_candidate`] honoring sticky thread
    /// affinity and vision capability requirements.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::NoHealthyEndpoint`] when no eligible dialogue endpoint exists across
    /// `pool_chain`, or [`PoolError::Storage`] if fail-closed ambiguity state cannot be refreshed.
    #[expect(
        clippy::too_many_arguments,
        reason = "trait signature matches adaptive router thread context"
    )]
    fn resolve_adaptive_candidate_for_thread(
        &self,
        pool_chain: &[String],
        quota_guards: Option<&QuotaGuardRegistry>,
        model: Option<&str>,
        exclude_endpoint_ids: &HashSet<String>,
        preferred_cli_backend: Option<&CliBackend>,
        budget_check: Option<&dyn Fn(&str) -> bool>,
        _thread_id: Option<&str>,
        _require_vision: bool,
    ) -> Result<AdaptiveCandidate, PoolError> {
        self.resolve_adaptive_candidate(
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            budget_check,
        )
    }

    /// Asynchronously selects a healthy dialogue endpoint across `pool_chain`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::NoHealthyEndpoint`] when no eligible dialogue endpoint exists across
    /// `pool_chain`, or [`PoolError::Storage`] if fail-closed breaker state cannot be refreshed.
    async fn resolve_adaptive_candidate_async(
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

    /// Async context-aware variant honoring sticky thread affinity and vision requirements.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::NoHealthyEndpoint`] when no eligible dialogue endpoint exists across
    /// `pool_chain`, or [`PoolError::Storage`] if fail-closed breaker state cannot be refreshed.
    #[expect(
        clippy::too_many_arguments,
        reason = "trait signature matches adaptive router thread context"
    )]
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
        let wrapper = budget_check.map(|f| move |id: &str| f(id));
        let sync_check = wrapper.as_ref().map(|w| w as &dyn Fn(&str) -> bool);
        self.resolve_adaptive_candidate_for_thread(
            pool_chain,
            quota_guards,
            model,
            exclude_endpoint_ids,
            preferred_cli_backend,
            sync_check,
            thread_id,
            require_vision,
        )
    }

    fn report(&self, endpoint_id: &str, outcome: EndpointOutcome);

    /// Reports an outcome tagged with the acquired lease's generation and attempt id.
    fn report_for_lease(&self, lease: &PoolLease, outcome: EndpointOutcome) {
        self.report(&lease.endpoint.id, outcome);
    }
}

/// Redacts the leased credential while still making error paths ergonomic.
impl std::fmt::Debug for PoolLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PoolLease")
            .field("endpoint", &self.endpoint)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .field("permit", &"<held>")
            .field("generation", &self.generation)
            .field("attempt_id", &self.attempt_id)
            .field("credential_digest", &self.credential_digest)
            .field("origin", &self.origin)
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
pub use quota::{
    DEFAULT_QUOTA_PAUSE_MS, PoolSelection, QuotaGuard, QuotaGuardRegistry, QuotaGuardSnapshot,
};
pub use registry::{
    CodexAccount, CodexAccountRegistry, RateLimitSnapshot, RegistryError, prepare_isolated_home,
};
pub use router::{AmbiguousAlert, EndpointHealth, EndpointStatus, ManagedPoolRouter};

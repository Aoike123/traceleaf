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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CliProtocol {
    Acp,
    CodexAppServer,
    DshHeadlessJson,
    DshRpc,
    Custom(String),
}

impl CliProtocol {
    /// Returns the wire identifier string for this CLI protocol.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Acp => "acp",
            Self::CodexAppServer => "codex_app_server",
            Self::DshHeadlessJson => "dsh_headless_json",
            Self::DshRpc => "dsh_rpc",
            Self::Custom(raw) => raw.as_str(),
        }
    }

    /// Returns `true` when this protocol is one of the built-in frame protocols.
    #[must_use]
    pub fn is_builtin(&self) -> bool {
        !matches!(self, Self::Custom(_))
    }

    /// Parses a wire protocol identifier, preserving unknown non-empty values as `Custom`.
    ///
    /// # Errors
    ///
    /// Returns an error when `raw` is empty or whitespace-only.
    pub fn from_wire_str(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("cli protocol must not be empty".to_owned());
        }
        Ok(match trimmed {
            "acp" => Self::Acp,
            "codex_app_server" => Self::CodexAppServer,
            "dsh_headless_json" => Self::DshHeadlessJson,
            "dsh_rpc" => Self::DshRpc,
            other => Self::Custom(other.to_owned()),
        })
    }
}

impl Serialize for CliProtocol {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for CliProtocol {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_wire_str(&raw).map_err(serde::de::Error::custom)
    }
}

/// Extensible metadata descriptor for an LLM API wire protocol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmProtocolDescriptor {
    pub id: String,
    pub display_name: String,
    pub wire_family: String,
    pub supports_responses: bool,
    pub is_builtin: bool,
}

/// Extensible metadata descriptor for a CLI framing protocol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliProtocolDescriptor {
    pub id: String,
    pub display_name: String,
    pub transport: String,
    pub is_builtin: bool,
}

/// Returns the built-in LLM API wire protocol descriptors.
#[must_use]
pub fn builtin_llm_protocol_descriptors() -> Vec<LlmProtocolDescriptor> {
    vec![
        LlmProtocolDescriptor {
            id: "openai_completions".into(),
            display_name: "OpenAI Chat Completions".into(),
            wire_family: "openai_completions".into(),
            supports_responses: false,
            is_builtin: true,
        },
        LlmProtocolDescriptor {
            id: "openai_responses".into(),
            display_name: "OpenAI Responses".into(),
            wire_family: "openai_responses".into(),
            supports_responses: true,
            is_builtin: true,
        },
        LlmProtocolDescriptor {
            id: "anthropic_messages".into(),
            display_name: "Anthropic Messages".into(),
            wire_family: "anthropic_messages".into(),
            supports_responses: false,
            is_builtin: true,
        },
        LlmProtocolDescriptor {
            id: "google_generative_ai".into(),
            display_name: "Google Generative AI".into(),
            wire_family: "google_generative_ai".into(),
            supports_responses: false,
            is_builtin: true,
        },
    ]
}

/// Returns the built-in CLI framing protocol descriptors.
#[must_use]
pub fn builtin_cli_protocol_descriptors() -> Vec<CliProtocolDescriptor> {
    vec![
        CliProtocolDescriptor {
            id: "acp".into(),
            display_name: "ACP (Stdio JSON-RPC)".into(),
            transport: "stdio_jsonrpc".into(),
            is_builtin: true,
        },
        CliProtocolDescriptor {
            id: "codex_app_server".into(),
            display_name: "Codex App Server".into(),
            transport: "stdio_jsonrpc".into(),
            is_builtin: true,
        },
        CliProtocolDescriptor {
            id: "dsh_headless_json".into(),
            display_name: "DSH Headless JSON".into(),
            transport: "stdio_jsonl".into(),
            is_builtin: true,
        },
        CliProtocolDescriptor {
            id: "dsh_rpc".into(),
            display_name: "DSH RPC".into(),
            transport: "stdio_jsonrpc".into(),
            is_builtin: true,
        },
    ]
}

/// Host-extensible registry of [`LlmProtocolDescriptor`] entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmProtocolRegistry {
    descriptors: Vec<LlmProtocolDescriptor>,
}

impl LlmProtocolRegistry {
    /// Creates an empty LLM protocol registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            descriptors: Vec::new(),
        }
    }

    /// Creates a registry seeded with all built-in LLM protocols.
    #[must_use]
    pub fn with_builtins() -> Self {
        Self {
            descriptors: builtin_llm_protocol_descriptors(),
        }
    }

    /// Registers a new LLM protocol descriptor, rejecting empty or duplicate IDs.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::UnsupportedProtocol`] if `descriptor.id` or `wire_family` is empty,
    /// or [`PoolError::Storage`] if an entry with the same ID already exists.
    pub fn try_register(&mut self, descriptor: LlmProtocolDescriptor) -> Result<(), PoolError> {
        let id = descriptor.id.trim();
        if id.is_empty() || descriptor.wire_family.trim().is_empty() {
            return Err(PoolError::UnsupportedProtocol(descriptor.id));
        }
        if self.descriptors.iter().any(|existing| existing.id == id) {
            return Err(PoolError::Storage(format!(
                "duplicate LLM protocol descriptor `{id}`"
            )));
        }
        self.descriptors.push(LlmProtocolDescriptor {
            id: id.to_owned(),
            ..descriptor
        });
        Ok(())
    }

    /// Looks up a registered LLM protocol descriptor by ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&LlmProtocolDescriptor> {
        let trimmed = id.trim();
        self.descriptors.iter().find(|d| d.id == trimmed)
    }

    /// Returns whether an LLM protocol ID is registered.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// Returns all registered descriptors in registration order.
    #[must_use]
    pub fn descriptors(&self) -> &[LlmProtocolDescriptor] {
        &self.descriptors
    }
}

impl Default for LlmProtocolRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

/// Host-extensible registry of [`CliProtocolDescriptor`] entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliProtocolRegistry {
    descriptors: Vec<CliProtocolDescriptor>,
}

impl CliProtocolRegistry {
    /// Creates an empty CLI protocol registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            descriptors: Vec::new(),
        }
    }

    /// Creates a registry seeded with all built-in CLI protocols.
    #[must_use]
    pub fn with_builtins() -> Self {
        Self {
            descriptors: builtin_cli_protocol_descriptors(),
        }
    }

    /// Registers a new CLI protocol descriptor, rejecting empty or duplicate IDs.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::UnsupportedProtocol`] if `descriptor.id` or `transport` is empty,
    /// or [`PoolError::Storage`] if an entry with the same ID already exists.
    pub fn try_register(&mut self, descriptor: CliProtocolDescriptor) -> Result<(), PoolError> {
        let id = descriptor.id.trim();
        if id.is_empty() || descriptor.transport.trim().is_empty() {
            return Err(PoolError::UnsupportedProtocol(descriptor.id));
        }
        if self.descriptors.iter().any(|existing| existing.id == id) {
            return Err(PoolError::Storage(format!(
                "duplicate CLI protocol descriptor `{id}`"
            )));
        }
        self.descriptors.push(CliProtocolDescriptor {
            id: id.to_owned(),
            ..descriptor
        });
        Ok(())
    }

    /// Looks up a registered CLI protocol descriptor by ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&CliProtocolDescriptor> {
        let trimmed = id.trim();
        self.descriptors.iter().find(|d| d.id == trimmed)
    }

    /// Returns whether a CLI protocol ID is registered.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// Returns all registered descriptors in registration order.
    #[must_use]
    pub fn descriptors(&self) -> &[CliProtocolDescriptor] {
        &self.descriptors
    }
}

impl Default for CliProtocolRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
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
            auth_mode: CliAuthMode::IsolatedHome,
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

/// Lease, ambiguity-proof, and request-fingerprint metadata from migrations `0008` and `0013`.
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
    #[serde(default)]
    pub active_request_key: Option<String>,
    #[serde(default)]
    pub protocol_transform_version: Option<String>,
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

    /// Returns the active logical request key guarding exclusive in-flight dispatch, if held.
    #[must_use]
    pub fn active_request_key(&self) -> Option<&str> {
        self.lease_meta.active_request_key.as_deref()
    }

    /// Returns the persisted protocol transform version associated with this dispatch, if any.
    #[must_use]
    pub fn protocol_transform_version(&self) -> Option<&str> {
        self.lease_meta.protocol_transform_version.as_deref()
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

/// Atomic slot-claim and intent-persistence decision returned by
/// [`ManagedPoolRouter::claim_dispatch_slot_and_intent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchClaimDecision {
    Claimed {
        entry: DispatchLedgerEntry,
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
    ConcurrentTakeover {
        job_id: String,
    },
}

/// Atomic poll/publish lease claim decision returned by
/// [`ManagedPoolRouter::claim_resume_poll_lease`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumePollLeaseDecision {
    Claimed {
        entry: DispatchLedgerEntry,
    },
    InProgress {
        job_id: String,
        lease_expires_at_ms: i64,
    },
    NotResumable(String),
}

/// Drop automatically returns the concurrency semaphore permit and zeroes out the secret.
pub struct PoolLease {
    pub(crate) endpoint: PoolEndpoint,
    pub(crate) secret: Option<Zeroizing<String>>,
    pub(crate) permit: OwnedSemaphorePermit,
    pub(crate) generation: u64,
    pub(crate) attempt_id: u64,
    pub(crate) credential_digest: String,
    pub(crate) origin: Option<String>,
}

impl PoolLease {
    /// Constructs a [`PoolLease`] with computed credential digest and canonical origin,
    /// validating identity invariants (`endpoint.id`, `endpoint.pool_id`, `generation >= 1`).
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] when `endpoint.id` or `endpoint.pool_id` is empty or
    /// `generation == 0`.
    pub fn try_new(
        endpoint: PoolEndpoint,
        secret: Option<Zeroizing<String>>,
        permit: OwnedSemaphorePermit,
        generation: u64,
        attempt_id: u64,
    ) -> Result<Self, PoolError> {
        if endpoint.id.trim().is_empty() || endpoint.pool_id.trim().is_empty() {
            return Err(PoolError::Storage(
                "pool lease requires non-empty endpoint id and pool_id".into(),
            ));
        }
        if generation == 0 {
            return Err(PoolError::Storage(
                "pool lease requires generation >= 1".into(),
            ));
        }
        let credential_digest = compute_credential_digest(secret.as_deref().map(String::as_str));
        let origin = canonical_endpoint_origin(&endpoint.endpoint_kind);
        Ok(Self {
            endpoint,
            secret,
            permit,
            generation,
            attempt_id,
            credential_digest,
            origin,
        })
    }

    /// Constructs a [`PoolLease`] with computed credential digest and canonical origin.
    #[must_use]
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
        self.generation = generation.max(1);
        self
    }

    /// Attaches a monotonic acquisition attempt identifier to this lease.
    #[must_use]
    pub fn with_attempt_id(mut self, attempt_id: u64) -> Self {
        self.attempt_id = attempt_id;
        self
    }

    /// Returns the leased endpoint configuration.
    #[must_use]
    pub fn endpoint(&self) -> &PoolEndpoint {
        &self.endpoint
    }

    /// Returns the resolved credential secret, if any.
    #[must_use]
    pub fn secret(&self) -> Option<&Zeroizing<String>> {
        self.secret.as_ref()
    }

    /// Returns the resolved credential secret as a string slice, if any.
    #[must_use]
    pub fn secret_str(&self) -> Option<&str> {
        self.secret.as_deref().map(String::as_str)
    }

    /// Returns the SHA-256 digest of the leased credential, or empty when unauthenticated.
    #[must_use]
    pub fn credential_digest(&self) -> &str {
        &self.credential_digest
    }

    /// Returns the canonical origin (`scheme://host[:port]`) of the leased endpoint, if HTTP(S).
    #[must_use]
    pub fn origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }

    /// Returns the endpoint configuration generation observed at acquire time.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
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

    /// Returns the number of concurrency semaphore permits held by this lease.
    #[must_use]
    pub fn permit_count(&self) -> usize {
        self.permit.num_permits()
    }
}

/// Decision returned when reporting an [`EndpointOutcome`] to a router.
///
/// Downstream callers (such as [`QuotaGuardRegistry`]) use [`OutcomeDecision::accepted`]
/// so stale generations or superseded out-of-order reports never mutate pool-level state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutcomeDecision {
    pub accepted: bool,
    pub pool_id: Option<String>,
    pub endpoint_id: String,
    pub quota_exhausted: bool,
    pub resets_at_ms: Option<i64>,
    pub window: Option<QuotaWindowKind>,
}

impl OutcomeDecision {
    pub(crate) fn rejected(endpoint_id: &str) -> Self {
        Self {
            accepted: false,
            pool_id: None,
            endpoint_id: endpoint_id.to_owned(),
            quota_exhausted: false,
            resets_at_ms: None,
            window: None,
        }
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
    os_core::net::parse_outbound_url(raw)
        .ok()
        .map(|parsed| parsed.canonical_origin_url())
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
        self.report(lease.endpoint_id(), outcome);
    }

    /// Reports a lease-scoped outcome and updates `quota_guards` strictly when accepted.
    ///
    /// Returns `true` when the outcome report was accepted for the endpoint's active generation
    /// and attempt ordering, or `false` when the report was rejected as stale/superseded.
    fn report_for_lease_with_guard(
        &self,
        lease: &PoolLease,
        outcome: EndpointOutcome,
        quota_guards: Option<&QuotaGuardRegistry>,
    ) -> bool {
        let quota_payload = match &outcome {
            EndpointOutcome::QuotaExhausted {
                resets_at_ms,
                window,
            } => Some((*resets_at_ms, *window)),
            _ => None,
        };
        self.report_for_lease(lease, outcome);
        if let (Some(guards), Some((resets_at_ms, window))) = (quota_guards, quota_payload) {
            guards.mark_exhausted(&lease.endpoint().pool_id, resets_at_ms, window);
        }
        true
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

#[cfg(test)]
mod lib_tests {
    use super::*;

    #[tokio::test]
    async fn pool_lease_try_new_validates_invariants_and_exposes_accessors() {
        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
        let permit = sem.clone().acquire_owned().await.unwrap();
        let valid_ep = PoolEndpoint {
            id: "ep-1".into(),
            pool_id: "pool-1".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiResponses,
                base_url: "https://api.example.invalid:8443/v1".into(),
            },
            credential_ref: "vault:k".into(),
            models: vec!["gpt-5".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        };

        let mut bad_id = valid_ep.clone();
        bad_id.id = "  ".into();
        let p_bad_id = sem.clone().acquire_owned().await.unwrap();
        assert!(PoolLease::try_new(bad_id, None, p_bad_id, 1, 1).is_err());

        let p_bad_gen = sem.clone().acquire_owned().await.unwrap();
        assert!(PoolLease::try_new(valid_ep.clone(), None, p_bad_gen, 0, 1).is_err());

        let lease = PoolLease::try_new(
            valid_ep,
            Some(Zeroizing::new("secret-xyz".into())),
            permit,
            3,
            7,
        )
        .unwrap();
        assert_eq!(lease.endpoint_id(), "ep-1");
        assert_eq!(lease.endpoint().pool_id, "pool-1");
        assert_eq!(lease.generation(), 3);
        assert_eq!(lease.endpoint_generation(), 3);
        assert_eq!(lease.attempt_id(), 7);
        assert_eq!(lease.secret_str(), Some("secret-xyz"));
        assert_eq!(lease.secret().map(|s| s.as_str()), Some("secret-xyz"));
        assert_eq!(lease.origin(), Some("https://api.example.invalid:8443"));
        assert!(lease.credential_digest().starts_with("sha256:"));
        assert!(!lease.credential_digest().contains("secret-xyz"));
    }

    #[test]
    fn extensible_protocols_and_agy_isolated_home_preset_contract() {
        let custom = CliProtocol::Custom("vendor_rpc_v2".into());
        let wire = serde_json::to_string(&custom).unwrap();
        assert_eq!(wire, "\"vendor_rpc_v2\"");
        let parsed: CliProtocol = serde_json::from_str(&wire).unwrap();
        assert_eq!(parsed, custom);
        assert!(!parsed.is_builtin());
        assert_eq!(CliProtocol::from_wire_str("acp").unwrap(), CliProtocol::Acp);
        assert!(CliProtocol::from_wire_str("   ").is_err());

        let mut llm_reg = LlmProtocolRegistry::with_builtins();
        assert_eq!(
            llm_reg.descriptors(),
            builtin_llm_protocol_descriptors().as_slice()
        );
        llm_reg
            .try_register(LlmProtocolDescriptor {
                id: "custom_llm".into(),
                display_name: "Custom LLM".into(),
                wire_family: "openai_completions".into(),
                supports_responses: false,
                is_builtin: false,
            })
            .unwrap();
        assert!(llm_reg.contains("custom_llm"));
        assert!(
            llm_reg
                .try_register(LlmProtocolDescriptor {
                    id: "custom_llm".into(),
                    display_name: "Dup".into(),
                    wire_family: "openai_completions".into(),
                    supports_responses: false,
                    is_builtin: false,
                })
                .is_err()
        );

        let mut cli_reg = CliProtocolRegistry::with_builtins();
        assert_eq!(
            cli_reg.descriptors(),
            builtin_cli_protocol_descriptors().as_slice()
        );
        cli_reg
            .try_register(CliProtocolDescriptor {
                id: "vendor_rpc_v2".into(),
                display_name: "Vendor RPC".into(),
                transport: "stdio_jsonrpc".into(),
                is_builtin: false,
            })
            .unwrap();
        assert!(cli_reg.contains("vendor_rpc_v2"));
        assert!(
            cli_reg
                .try_register(CliProtocolDescriptor {
                    id: "".into(),
                    display_name: "Bad".into(),
                    transport: "stdio".into(),
                    is_builtin: false,
                })
                .is_err()
        );

        let presets = builtin_cli_presets();
        let agy = presets
            .iter()
            .find(|p| p.driver_id == "agy")
            .expect("agy preset must exist");
        assert_eq!(agy.auth_mode, CliAuthMode::IsolatedHome);
    }
}

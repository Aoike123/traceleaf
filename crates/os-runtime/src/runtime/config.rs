//! Runtime configuration for studios, workspaces, CLI drivers, and delegation.

use crate::{DelegationPolicy, DelegationResolver, cli_orchestrator};
use os_pool::QuotaGuardRegistry;
use os_studio_sdk::StudioPlugin;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};
use zeroize::Zeroizing;

/// Configuration used to construct [`crate::AgentRuntimeImpl`].
#[derive(Default)]
pub struct RuntimeConfig {
    /// Host-controlled data directory used for default isolated CLI homes.
    pub data_dir: Option<PathBuf>,
    /// Fallback roots for workspaces not yet registered in `OsDb`.
    pub workspaces: HashMap<String, PathBuf>,
    /// Studio plugins keyed by studio ID.
    pub studios: HashMap<String, Arc<dyn StudioPlugin>>,
    /// Frame drivers for external CLI sessions, initially the four built-in protocols.
    pub cli_drivers: cli_orchestrator::CliDriverRegistry,
    /// Optional narrowing of each plugin's role-aware `list_tools` result.
    pub role_tools: HashMap<(String, String), HashSet<String>>,
    /// Optional resolver for cross-studio / cross-role child thread delegation.
    pub delegation_resolver: Option<Arc<dyn DelegationResolver>>,
    /// Depth and role-allowlist policy enforced on delegation calls.
    pub delegation_policy: DelegationPolicy,
    /// Optional registry of pool-level quota guards for subscription -> fallback rotation.
    pub quota_guards: Option<Arc<QuotaGuardRegistry>>,
    /// Base system prompt prepended to every turn's context sections.
    pub system_prompt: String,
    /// Skills SOP section injected into every turn's context.
    pub skills_sop: String,
    /// Subagent guidance section injected when delegation is enabled.
    pub subagents: String,
    /// Host secrets redacted from transcripts, deltas, and tool payloads.
    pub redaction_secrets: Vec<Zeroizing<String>>,
}

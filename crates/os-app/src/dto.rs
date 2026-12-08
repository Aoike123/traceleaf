use os_governance::{RoleBindingLevel, RoleRoute};
pub use os_pool::RoutingStrategy;
use os_pool::{CliDriverSpec, EndpointKind, PoolEndpoint};
use os_runtime::{ExecutionTrack, RuntimeEvent};
use os_scheduler::{
    AttentionSummary, Department, DepartmentStats, QaGateReport, TicketPriority, TicketState,
    VideoQaMetrics,
};
use os_studio_sdk::{StudioDescriptor, StudioManifest};
pub use os_telemetry::MediaJobTelemetry;
use os_telemetry::{CycleDrill, QuotaCycleSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use studio_video_drivers::DriverDescriptor;

pub const EVENT_ATTENTION_UPDATED: &str = "os://attention-updated";
pub const EVENT_RUNTIME_EVENT: &str = "os://runtime-event";
pub const EVENT_RUNTIME_LAGGED: &str = "os://runtime-lagged";
pub const EVENT_TELEMETRY_UPDATED: &str = "os://telemetry-updated";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub id: String,
    pub studio_id: String,
    pub root_path: String,
    pub display_name: String,
    pub fingerprint: Option<String>,
    pub created_at_ms: i64,
    pub last_opened_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub id: String,
    pub workspace_id: String,
    pub studio_id: String,
    pub parent_thread_id: Option<String>,
    pub role_id: String,
    pub title: String,
    pub active_leaf_id: Option<String>,
    pub track: ExecutionTrack,
    pub ext_session_id: Option<String>,
    pub isolation_ref: Option<String>,
    pub status: String,
    pub archived: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default)]
    pub combo_hub_id: Option<String>,
    #[serde(default)]
    pub employee_id: Option<String>,
    #[serde(default)]
    pub usage_priority: UsagePriority,
    #[serde(default)]
    pub usage_priority_explicit: bool,
    #[serde(default)]
    pub pinned_pool_id: Option<String>,
    #[serde(default)]
    pub missing_combo_hub: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadNodeView {
    pub id: String,
    pub thread_id: String,
    pub parent_node_id: Option<String>,
    pub turn_seq: i64,
    pub kind: String,
    pub payload_json: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadHistoryView {
    pub thread: ThreadSummary,
    pub nodes: Vec<ThreadNodeView>,
    pub branch_leaves: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PoolEndpointView {
    #[serde(flatten)]
    pub endpoint: PoolEndpoint,
    pub cooldown_until_ms: Option<i64>,
    pub cooldown_reason: Option<String>,
    pub auth_invalid_at_ms: Option<i64>,
    #[serde(default)]
    pub credential_bound: bool,
    #[serde(default)]
    pub supported_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_track: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProbeEndpointResult {
    pub endpoint_id: String,
    pub ok: bool,
    pub status: String,
    pub latency_ms: u64,
    pub http_status: Option<u16>,
    pub detected_models: Vec<String>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CliDriverPresetView {
    #[serde(flatten)]
    pub spec: CliDriverSpec,
    pub detected_path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertPoolEndpointRequest {
    pub id: String,
    pub pool_id: String,
    pub endpoint_kind: EndpointKind,
    #[serde(default)]
    pub credential_ref: String,
    #[serde(default)]
    pub models: Vec<String>,
    pub weight: Option<u32>,
    pub max_concurrency: Option<u32>,
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing)]
    pub secret: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleRouteView {
    #[serde(flatten)]
    pub route: RoleRoute,
    pub primary_track: Option<ExecutionTrack>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetRoleRouteRequest {
    pub role_id: String,
    pub studio_id: String,
    pub primary_pool_id: String,
    #[serde(default)]
    pub fallback_pool_ids: Vec<String>,
    #[serde(default)]
    pub primary_track: Option<ExecutionTrack>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionTelemetry {
    pub session_llm_call_count: u64,
    pub session_media_job_count: u64,
    pub session_input_tokens: u64,
    pub session_cache_read_tokens: u64,
    pub session_cache_write_tokens: u64,
    pub session_output_tokens: u64,
    pub session_reasoning_tokens: u64,
    pub session_llm_cost_usd: f64,
    pub session_media_cost_usd: f64,
    pub session_cost_usd: f64,
    #[serde(default)]
    pub cost_known: bool,
    #[serde(default)]
    pub unknown_cost_calls: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetryOverview {
    pub llm_call_count: u64,
    pub media_job_count: u64,
    pub total_input_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_cache_write_tokens: u64,
    pub total_output_tokens: u64,
    /// Tracked separately from `total_output_tokens` (never double-counted).
    pub total_reasoning_tokens: u64,
    pub total_llm_cost_usd: f64,
    pub total_media_cost_usd: f64,
    pub total_cost_usd: f64,
    #[serde(default)]
    pub cost_known: bool,
    #[serde(default)]
    pub unknown_cost_calls: u64,
    pub ambiguous_media_jobs: u64,
    pub quota_cycles: Vec<QuotaCycleSnapshot>,
    pub session_thread_id: Option<String>,
    #[serde(flatten)]
    pub session: Option<SessionTelemetry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BootstrapState {
    pub app_version: String,
    pub db_path: String,
    pub studios: Vec<StudioManifest>,
    pub workspaces: Vec<WorkspaceSummary>,
    pub threads: Vec<ThreadSummary>,
    pub attention_pending_count: usize,
    pub pool_endpoints: Vec<PoolEndpointView>,
    pub role_routes: Vec<RoleRouteView>,
    pub telemetry: TelemetryOverview,
    #[serde(default)]
    pub departments: Vec<DepartmentRecord>,
    #[serde(default)]
    pub employees: Vec<EmployeeRecord>,
    #[serde(default)]
    pub combo_hubs: Vec<ComboHubRecord>,
    #[serde(default)]
    pub method_combo_bindings: Vec<MethodComboBinding>,
    #[serde(default)]
    pub recent_media_jobs: Vec<MediaJobTelemetry>,
    #[serde(default)]
    pub studio_descriptors: Vec<StudioDescriptor>,
    #[serde(default)]
    pub media_driver_descriptors: Vec<DriverDescriptor>,
    #[serde(default)]
    pub cli_presets: Vec<CliDriverPresetView>,
    #[serde(default)]
    pub llm_protocol_descriptors: Vec<os_pool::LlmProtocolDescriptor>,
    #[serde(default)]
    pub cli_protocol_descriptors: Vec<os_pool::CliProtocolDescriptor>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SendTurnResult {
    pub thread_id: String,
    pub turn_id: String,
    pub user_node_id: String,
    pub turn_seq: i64,
    pub event: RuntimeEvent,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RenderJobView {
    pub id: String,
    pub project_id: String,
    pub state: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProfileBinding {
    #[serde(flatten)]
    pub profile: os_db::RoleProfile,
    pub responsibility: String,
    pub sandbox: String,
    pub primary_pool_id: String,
    pub fallback_pool_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProfileTier {
    pub id: String,
    pub display_name: String,
    pub bindings: Vec<ProfileBinding>,
}

#[derive(Clone, Debug, Serialize)]
pub struct UnifiedMethod {
    pub id: String,
    pub scope: String,
    pub title: String,
    pub active_version: i64,
    pub versions: Vec<Value>,
    pub canary: Option<CanaryView>,
    pub pending_change: Option<Value>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct CanaryView {
    pub version: i64,
    pub remaining: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PlaybookLaunchRequest {
    #[serde(alias = "workspaceId")]
    pub workspace_id: String,
    #[serde(alias = "worktreeId")]
    pub worktree_id: String,
    #[serde(alias = "methodId")]
    pub method_id: String,
    pub version: i64,
    pub instruction: String,
    pub scope: Option<Value>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlaybookRun {
    pub id: String,
    pub workspace_id: String,
    pub method_id: String,
    pub version: i64,
    pub step_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_override: Option<Value>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutAction {
    Canary,
    Rollback,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeKind {
    Workspace,
    Account,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ScopeRef {
    pub kind: ScopeKind,
    pub id: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MethodRef {
    pub id: String,
    pub version: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Override {
    #[serde(alias = "roleId")]
    pub role_id: Option<String>,
    #[serde(alias = "profileId")]
    pub profile_id: Option<String>,
    #[serde(alias = "tier_id", alias = "tierId")]
    pub tier: Option<String>,
    #[serde(alias = "pool_id", alias = "poolId", alias = "poolEndpointId")]
    pub pool_endpoint_id: Option<String>,
    pub model: Option<String>,
    #[serde(alias = "reasoningEffort")]
    pub reasoning_effort: Option<String>,
    #[serde(alias = "dailyTokenCap")]
    pub daily_token_cap: Option<i64>,
    pub sandbox: Option<String>,
    #[serde(alias = "requireHumanConfirm")]
    pub require_human_confirm: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ResolveRoleRequest {
    #[serde(alias = "roleId")]
    pub role_id: String,
    #[serde(alias = "workspaceId")]
    pub workspace_id: Option<String>,
    #[serde(alias = "accountId")]
    pub account_id: Option<String>,
    #[serde(alias = "methodId")]
    pub method_id: Option<String>,
    pub method: Option<MethodRef>,
    #[serde(default)]
    pub scopes: Vec<ScopeRef>,
    #[serde(alias = "runOverride")]
    pub run_override: Option<Override>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ResolvedBinding {
    #[serde(flatten)]
    pub binding: ProfileBinding,
    pub tier_id: String,
    pub source: RoleBindingLevel,
    pub require_human_confirm: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CalendarSlot {
    pub project_id: String,
    pub title: String,
    pub scheduled_at_ms: i64,
    pub status: String,
    pub method_id: Option<String>,
    pub thread_id: Option<String>,
    pub run: Option<PlaybookRun>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AccountView {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub workspace_id: Option<String>,
    pub tier_id: String,
    pub daily_spend_usd: f64,
    pub daily_cap_usd: f64,
    pub monthly_spend_usd: f64,
    pub monthly_cap_usd: f64,
    pub frozen: bool,
    pub circuit_reason: Option<String>,
    pub calendar: Vec<CalendarSlot>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TicketView {
    pub id: String,
    pub from_dept: Department,
    pub to_dept: Department,
    pub account_id: Option<String>,
    pub title: String,
    pub state: &'static str,
    pub status: TicketState,
    pub priority: TicketPriority,
    pub assigned_thread_id: Option<String>,
    pub payload_json: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct DepartmentDigest {
    #[serde(flatten)]
    pub stats: DepartmentStats,
    pub completed: usize,
    pub blocked: usize,
    pub pending: usize,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub generated_at_ms: i64,
    pub attention_items: Vec<AttentionSummary>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct EvaluateQaRequest {
    #[serde(alias = "projectId")]
    pub project_id: String,
    #[serde(alias = "methodId")]
    pub method_id: String,
    pub version: i64,
    pub metrics: Option<VideoQaMetrics>,
    #[serde(alias = "accountId")]
    pub account_id: Option<String>,
    #[serde(alias = "reportId")]
    pub report_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct QaArtifact {
    pub workspace_id: String,
    pub relative_path: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RubricItem {
    pub label: &'static str,
    pub detail: String,
    pub score: f64,
    pub maximum: u8,
    pub passed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct QaReportView {
    #[serde(flatten)]
    pub report: QaGateReport,
    pub threshold: u8,
    pub decision: &'static str,
    pub rubric: Vec<RubricItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<QaArtifact>,
}

pub type CycleDrillView = CycleDrill;

/* ---------- Phase 2 Clean-Room Contracts: AssetHub / Guardrails / Browser / Cleanup ---------- */

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlobalAssetCategory {
    Template,
    Voice,
    Media,
}

impl GlobalAssetCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Template => "template",
            Self::Voice => "voice",
            Self::Media => "media",
        }
    }

    pub fn from_str_checked(raw: &str) -> Option<Self> {
        match raw {
            "template" => Some(Self::Template),
            "voice" => Some(Self::Voice),
            "media" => Some(Self::Media),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GlobalAssetRecord {
    pub id: String,
    pub category: GlobalAssetCategory,
    pub pack: String,
    pub title: String,
    pub summary: String,
    pub source_rel_path: Option<String>,
    pub preview_url: Option<String>,
    pub tags: Vec<String>,
    pub duration_sec: Option<f64>,
    pub metadata_json: Value,
    pub trashed: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ListGlobalAssetsQuery {
    pub category: Option<GlobalAssetCategory>,
    pub search: Option<String>,
    pub include_trashed: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertGlobalAssetRequest {
    pub id: Option<String>,
    pub category: GlobalAssetCategory,
    pub pack: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    pub source_rel_path: Option<String>,
    pub preview_url: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub duration_sec: Option<f64>,
    pub metadata_json: Option<Value>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ApplyAssetResult {
    pub asset_id: String,
    pub workspace_id: String,
    pub target_rel_path: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct UpsertUnifiedMethodRequest {
    pub id: Option<String>,
    pub scope: String,
    pub title: String,
    pub summary: Option<String>,
    pub steps_json: Value,
    pub gates_json: Option<Value>,
    #[serde(default)]
    pub role_overrides: Option<Value>,
    #[serde(default)]
    pub clear_role_overrides: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectMethodBinding {
    pub workspace_id: String,
    pub method_id: Option<String>,
    pub method_version: Option<i64>,
    pub active_phase: Option<String>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserPolicy {
    OnDemand,
    Always,
    Off,
}

impl BrowserPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OnDemand => "on_demand",
            Self::Always => "always",
            Self::Off => "off",
        }
    }

    pub fn from_str_checked(raw: &str) -> Option<Self> {
        match raw {
            "on_demand" => Some(Self::OnDemand),
            "always" => Some(Self::Always),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

pub use os_runtime::SubagentPolicy;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExecutionGuardrails {
    pub browser_policy: BrowserPolicy,
    pub subagent_policy: SubagentPolicy,
    pub timeout_seconds: u32,
    pub codex_network_access: bool,
    pub auto_substitute: bool,
    pub execution_baseline: String,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserMode {
    Agent,
    HumanTakeover,
    PausedHandoff,
}

impl BrowserMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::HumanTakeover => "human_takeover",
            Self::PausedHandoff => "paused_handoff",
        }
    }

    pub fn from_str_checked(raw: &str) -> Option<Self> {
        match raw {
            "agent" => Some(Self::Agent),
            "human_takeover" => Some(Self::HumanTakeover),
            "paused_handoff" => Some(Self::PausedHandoff),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserCursorState {
    pub x: f64,
    pub y: f64,
    pub action: String,
    pub label: String,
    pub thinking: bool,
    pub ts_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserPendingApproval {
    pub approval_id: String,
    pub reason: String,
    pub target_url: String,
    pub waited_ms: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserSessionSnapshot {
    pub session_id: String,
    pub thread_id: String,
    pub mode: BrowserMode,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub visible: bool,
    pub interactive: bool,
    pub handoff_reason: Option<String>,
    pub frame_data_url: Option<String>,
    pub frame_width: u32,
    pub frame_height: u32,
    pub cursor: Option<BrowserCursorState>,
    pub pending_approval: Option<BrowserPendingApproval>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserCaptureResult {
    pub summary: String,
    pub image_path: String,
    pub url: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CleanupCandidateView {
    pub thread_id: String,
    pub workspace_id: String,
    pub studio_id: String,
    pub title: String,
    pub status: String,
    pub updated_at_ms: i64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    #[serde(default)]
    pub cost_known: bool,
    #[serde(default)]
    pub unknown_cost_calls: u64,
    pub is_active: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ExecuteCleanupRequest {
    pub thread_ids: Vec<String>,
    pub preserve_ledger: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExecuteCleanupResult {
    pub deleted_threads: usize,
    pub preserved_ledger: bool,
    pub skipped_active_ids: Vec<String>,
    #[serde(default)]
    pub failed_cleanup_thread_ids: Vec<String>,
    #[serde(default)]
    pub cleanup_errors: Vec<String>,
}

fn default_avatar_kind() -> String {
    "orb".to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EmployeeViewKind(pub String);

impl EmployeeViewKind {
    pub fn new(raw: impl Into<String>) -> Result<Self, String> {
        let trimmed = raw.into();
        let trimmed = trimmed.trim();
        if trimmed.is_empty() {
            return Err("view_kind must not be empty".into());
        }
        Ok(Self(trimmed.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for EmployeeViewKind {
    fn from(value: &str) -> Self {
        Self(value.trim().to_owned())
    }
}

impl From<String> for EmployeeViewKind {
    fn from(value: String) -> Self {
        Self(value.trim().to_owned())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamPriority {
    Panel,
    #[default]
    Role,
    Call,
}

impl ParamPriority {
    pub(crate) fn from_str_checked(raw: &str) -> Result<Self, String> {
        match raw {
            "panel" => Ok(Self::Panel),
            "role" => Ok(Self::Role),
            "call" => Ok(Self::Call),
            other => Err(format!("unknown param_priority `{other}`")),
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Role => "role",
            Self::Call => "call",
        }
    }
}

pub use os_core::UsagePriority;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoleCombinationSlot {
    pub role_id: String,
    pub label: String,
    pub primary_pool_id: String,
    pub fallback_pool_ids: Vec<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub tier: Option<String>,
    pub exclusive_group: Option<String>,
    pub priority: i32,
    pub auto_substitute: bool,
    pub preferred_patterns: Vec<String>,
    pub lock_model: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelCombinationHub {
    pub primary_track: Option<ExecutionTrack>,
    pub step_assignments: Vec<RoleCombinationSlot>,
    pub param_priority: ParamPriority,
    pub usage_priority: UsagePriority,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComboHubRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub primary_track: Option<ExecutionTrack>,
    pub step_assignments: Vec<RoleCombinationSlot>,
    #[serde(default)]
    pub param_priority: ParamPriority,
    pub is_builtin: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertComboHubRequest {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub primary_track: Option<ExecutionTrack>,
    #[serde(default)]
    pub step_assignments: Vec<RoleCombinationSlot>,
    #[serde(default)]
    pub param_priority: ParamPriority,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MethodComboBinding {
    pub method_id: String,
    pub combo_hub_id: String,
    pub is_recommended: bool,
    pub sort_order: i32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ResolvedConfigContext {
    pub combo_hub_id: Option<String>,
    pub combo_hub_source: String,
    pub usage_priority_source: String,
    pub pinned_account_source: String,
    pub missing_combo_hub: Option<String>,
    pub overrides_applied: Vec<String>,
    pub substituted_from: Option<String>,
    pub clamped_effort: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DepartmentRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub sort_order: i32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertDepartmentRequest {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub sort_order: Option<i32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmployeeRecord {
    pub id: String,
    pub department_id: String,
    pub name: String,
    pub persona_prompt: String,
    pub avatar_kind: String,
    pub role_id: String,
    pub method_id: Option<String>,
    pub combo_hub_id: Option<String>,
    pub model_hub: ModelCombinationHub,
    pub workspace_id: Option<String>,
    pub view_kind: EmployeeViewKind,
    pub status: String,
    pub sort_order: i32,
    #[serde(default)]
    pub missing_combo_hub: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertEmployeeRequest {
    pub id: Option<String>,
    pub department_id: String,
    pub name: String,
    #[serde(default)]
    pub persona_prompt: String,
    #[serde(default = "default_avatar_kind")]
    pub avatar_kind: String,
    pub role_id: String,
    pub method_id: Option<String>,
    pub combo_hub_id: Option<String>,
    pub model_hub: Option<ModelCombinationHub>,
    pub workspace_id: Option<String>,
    pub view_kind: EmployeeViewKind,
    pub sort_order: Option<i32>,
}

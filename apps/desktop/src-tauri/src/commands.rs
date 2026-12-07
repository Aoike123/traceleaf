//! Tauri command registration and the serialized desktop IPC contract.

mod attention;
mod catalog;
pub(crate) mod mcn;
pub(crate) mod playbooks;
mod sessions;
mod telemetry;

use attention::read_attention_item;
pub(crate) use attention::take_attention_updates;
pub use attention::{list_attention_queue_impl, resolve_attention_item_impl};
pub use catalog::{
    CliDriverPresetView, UpsertPoolEndpointRequest, get_bootstrap_state_impl,
    list_cli_driver_presets_impl, list_pool_endpoints_impl, list_role_routes_impl,
    set_role_route_impl, toggle_pool_endpoint_impl, upsert_pool_endpoint_impl,
};
pub use sessions::{
    code_call_tool_impl, create_thread_impl, fork_thread_impl, send_turn_impl, video_call_tool_impl,
};
pub use telemetry::get_telemetry_overview_impl;

use std::time::{SystemTime, UNIX_EPOCH};

use os_governance::{AttentionItem, AttentionKind, RoleRoute};
use os_pool::PoolEndpoint;
use os_runtime::{CreateThreadSpec, ExecutionTrack, RuntimeEvent, ThreadHandle, TurnInput};
use os_studio_sdk::{StudioManifest, StudioSessionCtx, ToolCall, ToolResult};
use os_telemetry::QuotaCycleSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};

use crate::state::AppState;

pub use mcn::{AccountView, DepartmentDigest, QaReportView, TicketView};
pub use playbooks::{ProfileTier, ResolveRoleRequest, ResolvedBinding, UnifiedMethod};

pub const EVENT_ATTENTION_UPDATED: &str = "os://attention-updated";
pub const EVENT_RUNTIME_EVENT: &str = "os://runtime-event";
pub const EVENT_TELEMETRY_UPDATED: &str = "os://telemetry-updated";

#[derive(Debug, thiserror::Error, Serialize)]
#[serde(tag = "code", content = "message", rename_all = "snake_case")]
pub enum CommandError {
    #[error("database error: {0}")]
    Database(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("studio error: {0}")]
    Studio(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("runtime error: {0}")]
    Runtime(String),
}

impl From<os_db::DbError> for CommandError {
    fn from(value: os_db::DbError) -> Self {
        match value {
            os_db::DbError::Conflict(message) => Self::Conflict(message),
            other => Self::Database(other.to_string()),
        }
    }
}

impl From<rusqlite::Error> for CommandError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Database(value.to_string())
    }
}

impl From<os_core::OsError> for CommandError {
    fn from(value: os_core::OsError) -> Self {
        match value {
            os_core::OsError::Conflict(message) => Self::Conflict(message),
            os_core::OsError::InvalidArgument(message) => Self::InvalidArgument(message),
            os_core::OsError::NotFound(message) => Self::NotFound(message),
            other => Self::Database(other.to_string()),
        }
    }
}

impl From<os_studio_sdk::StudioError> for CommandError {
    fn from(value: os_studio_sdk::StudioError) -> Self {
        Self::Studio(value.to_string())
    }
}

impl From<os_runtime::RuntimeError> for CommandError {
    fn from(value: os_runtime::RuntimeError) -> Self {
        Self::Runtime(value.to_string())
    }
}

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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PoolEndpointView {
    #[serde(flatten)]
    pub endpoint: PoolEndpoint,
    pub cooldown_until_ms: Option<i64>,
    pub cooldown_reason: Option<String>,
    pub auth_invalid_at_ms: Option<i64>,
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
    pub ambiguous_media_jobs: u64,
    pub quota_cycles: Vec<QuotaCycleSnapshot>,
    pub session_thread_id: Option<String>,
    #[serde(flatten)]
    pub session: Option<SessionTelemetry>,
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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SendTurnResult {
    pub thread_id: String,
    pub turn_id: String,
    pub user_node_id: String,
    pub turn_seq: i64,
    pub event: RuntimeEvent,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[tauri::command]
pub fn get_bootstrap_state(state: State<'_, AppState>) -> Result<BootstrapState, CommandError> {
    get_bootstrap_state_impl(&state)
}

#[tauri::command]
pub fn list_attention_queue(
    state: State<'_, AppState>,
    include_resolved: Option<bool>,
) -> Result<Vec<AttentionItem>, CommandError> {
    list_attention_queue_impl(&state, include_resolved)
}

#[tauri::command]
pub fn resolve_attention_item(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    resolution: Value,
) -> Result<AttentionItem, CommandError> {
    let item = resolve_attention_item_impl(&state, &id, resolution)?;
    if item.kind == AttentionKind::AmbiguousAlert {
        if let Ok(overview) = get_telemetry_overview_impl(&state, None) {
            let _ = app.emit(EVENT_TELEMETRY_UPDATED, &overview);
        }
    }
    Ok(item)
}

#[tauri::command]
pub fn get_telemetry_overview(
    state: State<'_, AppState>,
    thread_id: Option<String>,
) -> Result<TelemetryOverview, CommandError> {
    get_telemetry_overview_impl(&state, thread_id.as_deref())
}

#[tauri::command]
pub fn list_pool_endpoints(
    state: State<'_, AppState>,
) -> Result<Vec<PoolEndpointView>, CommandError> {
    list_pool_endpoints_impl(&state)
}

#[tauri::command]
pub fn list_cli_driver_presets() -> Result<Vec<CliDriverPresetView>, CommandError> {
    Ok(list_cli_driver_presets_impl())
}

#[tauri::command]
pub fn upsert_pool_endpoint(
    state: State<'_, AppState>,
    request: UpsertPoolEndpointRequest,
) -> Result<PoolEndpointView, CommandError> {
    upsert_pool_endpoint_impl(&state, request)
}

#[tauri::command]
pub fn toggle_pool_endpoint(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<PoolEndpointView, CommandError> {
    toggle_pool_endpoint_impl(&state, &id, enabled)
}

#[tauri::command]
pub fn list_role_routes(state: State<'_, AppState>) -> Result<Vec<RoleRouteView>, CommandError> {
    list_role_routes_impl(&state)
}

#[tauri::command]
pub fn set_role_route(
    state: State<'_, AppState>,
    route: SetRoleRouteRequest,
) -> Result<RoleRouteView, CommandError> {
    set_role_route_impl(&state, route)
}

#[tauri::command]
pub async fn create_thread(
    state: State<'_, AppState>,
    spec: CreateThreadSpec,
) -> Result<ThreadHandle, CommandError> {
    create_thread_impl(&state, spec).await
}

#[tauri::command]
pub fn fork_thread(
    state: State<'_, AppState>,
    thread_id: String,
    from_node_id: String,
    title: Option<String>,
) -> Result<ThreadHandle, CommandError> {
    fork_thread_impl(&state, &thread_id, &from_node_id, title)
}

#[tauri::command]
pub async fn send_turn(
    state: State<'_, AppState>,
    thread_id: String,
    input: TurnInput,
) -> Result<SendTurnResult, CommandError> {
    send_turn_impl(&state, &thread_id, input).await
}

#[tauri::command]
pub async fn video_call_tool(
    state: State<'_, AppState>,
    ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    video_call_tool_impl(&state, ctx, call).await
}

#[tauri::command]
pub async fn code_call_tool(
    state: State<'_, AppState>,
    ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    code_call_tool_impl(&state, ctx, call).await
}

#[tauri::command]
pub fn list_role_profiles(state: State<'_, AppState>) -> Result<Vec<ProfileTier>, CommandError> {
    playbooks::profiles(&state)
}

#[tauri::command]
pub fn list_unified_methods(
    state: State<'_, AppState>,
) -> Result<Vec<UnifiedMethod>, CommandError> {
    playbooks::methods(&state)
}

#[tauri::command]
pub fn resolve_role_binding(
    state: State<'_, AppState>,
    request: ResolveRoleRequest,
) -> Result<ResolvedBinding, CommandError> {
    playbooks::resolve(&state, request)
}

#[tauri::command]
pub fn list_accounts(state: State<'_, AppState>) -> Result<Vec<AccountView>, CommandError> {
    mcn::accounts(&state)
}

#[tauri::command]
pub fn list_dept_tickets(state: State<'_, AppState>) -> Result<Vec<TicketView>, CommandError> {
    mcn::tickets(&state)
}

#[tauri::command]
pub fn evaluate_qa_gate(
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<QaReportView, CommandError> {
    // The bridge sends flat named arguments. Decode the body as one typed request
    // so both projectId/methodId and project_id/method_id work over Tauri v2.
    let tauri::ipc::InvokeBody::Json(body) = request.body() else {
        return Err(CommandError::InvalidArgument(
            "QA expects JSON arguments".into(),
        ));
    };
    let args = mcn::EvaluateQaRequest::deserialize(body)
        .map_err(|e| CommandError::InvalidArgument(e.to_string()))?;
    mcn::evaluate(&state, args)
}

#[tauri::command]
pub fn list_ceo_digest(state: State<'_, AppState>) -> Result<Vec<DepartmentDigest>, CommandError> {
    mcn::digest(&state)
}

#[cfg(test)]
mod ipc_tests;

#[cfg(test)]
mod tests;

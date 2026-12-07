//! Thin Tauri IPC wrappers delegating to [`os_app::MeridianApp`].

use os_governance::{AttentionItem, AttentionKind};
use os_runtime::{CreateThreadSpec, ThreadHandle, TurnInput};
use os_studio_sdk::{StudioSessionCtx, ToolCall, ToolResult};
use serde::Deserialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};

use crate::state::AppState;

pub use os_app::dto::{
    AccountView, BootstrapState, CliDriverPresetView, DepartmentDigest,
    EVENT_ATTENTION_UPDATED, EVENT_RUNTIME_EVENT, EVENT_TELEMETRY_UPDATED, EvaluateQaRequest,
    PlaybookLaunchRequest, PlaybookRun, PoolEndpointView, ProfileTier, QaReportView,
    RenderJobView, ResolveRoleRequest, ResolvedBinding, RoleRouteView, RolloutAction,
    SendTurnResult, SessionTelemetry, SetRoleRouteRequest, TelemetryOverview, ThreadSummary,
    TicketView, UnifiedMethod, UpsertPoolEndpointRequest, WorkspaceSummary,
};
pub use os_app::error::AppError as CommandError;

#[tauri::command]
pub async fn get_bootstrap_state(
    state: State<'_, AppState>,
) -> Result<BootstrapState, CommandError> {
    state.app.get_bootstrap_state().await
}

#[tauri::command]
pub async fn list_attention_queue(
    state: State<'_, AppState>,
    include_resolved: Option<bool>,
) -> Result<Vec<AttentionItem>, CommandError> {
    state.app.list_attention_queue(include_resolved).await
}

#[tauri::command]
pub async fn resolve_attention_item(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    resolution: Value,
) -> Result<AttentionItem, CommandError> {
    let item = state.app.resolve_attention_item(&id, resolution).await?;
    if item.kind == AttentionKind::AmbiguousAlert
        && let Ok(overview) = state.app.get_telemetry_overview(None).await
    {
        let _ = app.emit(EVENT_TELEMETRY_UPDATED, &overview);
    }
    Ok(item)
}

#[tauri::command]
pub async fn get_telemetry_overview(
    state: State<'_, AppState>,
    thread_id: Option<String>,
) -> Result<TelemetryOverview, CommandError> {
    state
        .app
        .get_telemetry_overview(thread_id.as_deref())
        .await
}

#[tauri::command]
pub async fn list_pool_endpoints(
    state: State<'_, AppState>,
) -> Result<Vec<PoolEndpointView>, CommandError> {
    state.app.list_pool_endpoints().await
}

#[tauri::command]
pub fn list_cli_driver_presets(
    state: State<'_, AppState>,
) -> Result<Vec<CliDriverPresetView>, CommandError> {
    Ok(state.app.list_cli_driver_presets())
}

#[tauri::command]
pub async fn upsert_pool_endpoint(
    state: State<'_, AppState>,
    request: UpsertPoolEndpointRequest,
) -> Result<PoolEndpointView, CommandError> {
    state.app.upsert_pool_endpoint(request).await
}

#[tauri::command]
pub async fn toggle_pool_endpoint(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<PoolEndpointView, CommandError> {
    state.app.toggle_pool_endpoint(&id, enabled).await
}

#[tauri::command]
pub async fn list_role_routes(
    state: State<'_, AppState>,
) -> Result<Vec<RoleRouteView>, CommandError> {
    state.app.list_role_routes().await
}

#[tauri::command]
pub async fn set_role_route(
    state: State<'_, AppState>,
    route: SetRoleRouteRequest,
) -> Result<RoleRouteView, CommandError> {
    state.app.set_role_route(route).await
}

#[tauri::command]
pub async fn create_thread(
    state: State<'_, AppState>,
    spec: CreateThreadSpec,
) -> Result<ThreadHandle, CommandError> {
    state.app.create_thread(spec).await
}

#[tauri::command]
pub async fn fork_thread(
    state: State<'_, AppState>,
    thread_id: String,
    from_node_id: String,
    title: Option<String>,
) -> Result<ThreadHandle, CommandError> {
    state
        .app
        .fork_thread(&thread_id, &from_node_id, title)
        .await
}

#[tauri::command]
pub async fn send_turn(
    state: State<'_, AppState>,
    thread_id: String,
    input: TurnInput,
) -> Result<SendTurnResult, CommandError> {
    state.app.send_turn(&thread_id, input).await
}

#[tauri::command]
pub async fn studio_call_tool(
    state: State<'_, AppState>,
    studio_id: String,
    ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    state.app.studio_call_tool(&studio_id, ctx, call).await
}

#[tauri::command]
pub async fn cancel_queued_render(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<RenderJobView>, CommandError> {
    state.app.cancel_queued_render(&id).await
}

#[tauri::command]
pub async fn list_role_profiles(
    state: State<'_, AppState>,
) -> Result<Vec<ProfileTier>, CommandError> {
    state.app.list_role_profiles().await
}

#[tauri::command]
pub async fn list_unified_methods(
    state: State<'_, AppState>,
) -> Result<Vec<UnifiedMethod>, CommandError> {
    state.app.list_unified_methods().await
}

#[tauri::command]
pub async fn resolve_role_binding(
    state: State<'_, AppState>,
    request: ResolveRoleRequest,
) -> Result<ResolvedBinding, CommandError> {
    state.app.resolve_role_binding(request).await
}

#[tauri::command]
pub async fn request_method_change(
    state: State<'_, AppState>,
    method_id: String,
    action: RolloutAction,
    version: i64,
) -> Result<AttentionItem, CommandError> {
    state
        .app
        .request_method_change(&method_id, action, version)
        .await
}

#[tauri::command]
pub async fn launch_playbook_run(
    state: State<'_, AppState>,
    request: PlaybookLaunchRequest,
) -> Result<PlaybookRun, CommandError> {
    state.app.launch_playbook_run(request).await
}

#[tauri::command]
pub async fn set_run_tier(
    state: State<'_, AppState>,
    run_id: String,
    role_id: String,
    tier: Option<String>,
) -> Result<PlaybookRun, CommandError> {
    state.app.set_run_tier(&run_id, &role_id, tier).await
}

#[tauri::command]
pub async fn set_account_circuit_breaker(
    state: State<'_, AppState>,
    account_id: String,
    frozen: bool,
) -> Result<AccountView, CommandError> {
    state
        .app
        .set_account_circuit_breaker(&account_id, frozen)
        .await
}

#[tauri::command]
pub async fn list_accounts(state: State<'_, AppState>) -> Result<Vec<AccountView>, CommandError> {
    state.app.list_accounts().await
}

#[tauri::command]
pub async fn list_dept_tickets(
    state: State<'_, AppState>,
) -> Result<Vec<TicketView>, CommandError> {
    state.app.list_dept_tickets().await
}

#[tauri::command]
pub async fn evaluate_qa_gate(
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<QaReportView, CommandError> {
    let tauri::ipc::InvokeBody::Json(body) = request.body() else {
        return Err(CommandError::InvalidArgument(
            "QA expects JSON arguments".into(),
        ));
    };
    let args = EvaluateQaRequest::deserialize(body)
        .map_err(|e| CommandError::InvalidArgument(e.to_string()))?;
    state.app.evaluate_qa_gate(args).await
}

#[tauri::command]
pub async fn list_ceo_digest(
    state: State<'_, AppState>,
) -> Result<Vec<DepartmentDigest>, CommandError> {
    state.app.list_ceo_digest().await
}

#[cfg(test)]
mod ipc_tests;

#[cfg(test)]
mod tests;

//! Thin Tauri IPC wrappers delegating to [`os_app::MeridianApp`].

use std::collections::HashMap;

use os_governance::{AttentionItem, AttentionKind};
use os_runtime::{CreateThreadSpec, ExecutionTrack, SteerMessage, ThreadHandle, TurnInput};
use os_studio_sdk::{StudioSessionCtx, ToolCall, ToolResult};
use serde::Deserialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

use crate::state::AppState;

pub use os_app::dto::{
    AccountView, ApplyAssetResult, BootstrapState, BrowserCaptureResult, BrowserSessionSnapshot,
    CleanupCandidateView, CliDriverPresetView, ComboHubRecord, CycleDrillView, DepartmentDigest,
    DepartmentRecord, EVENT_ATTENTION_UPDATED, EVENT_RUNTIME_EVENT, EVENT_RUNTIME_LAGGED,
    EVENT_TELEMETRY_UPDATED, EmployeeRecord, EvaluateQaRequest, ExecuteCleanupRequest,
    ExecuteCleanupResult, ExecutionGuardrails, GlobalAssetRecord, ListGlobalAssetsQuery,
    MediaJobTelemetry, MethodComboBinding, ModelCombinationHub, PlaybookLaunchRequest, PlaybookRun,
    PoolEndpointView, ProbeEndpointResult, ProfileTier, ProjectMethodBinding, QaReportView,
    RenderJobView, ResolveRoleRequest, ResolvedBinding, RoleRouteView, RolloutAction,
    RoutingStrategy, SendTurnResult, SessionTelemetry, SetRoleRouteRequest, TelemetryOverview,
    ThreadHistoryView, ThreadNodeView, ThreadSummary, TicketView, UnifiedMethod,
    UpsertComboHubRequest, UpsertDepartmentRequest, UpsertEmployeeRequest,
    UpsertGlobalAssetRequest, UpsertPoolEndpointRequest, UpsertUnifiedMethodRequest, UsagePriority,
    WorkspaceSummary,
};
pub use os_app::error::AppError as CommandError;

#[tauri::command]
pub async fn get_bootstrap_state<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<BootstrapState, CommandError> {
    let bootstrap = state.app.get_bootstrap_state().await?;
    for workspace in &bootstrap.workspaces {
        if let Ok(root) = workspace.canonical_root() {
            allow_workspace_assets(&app, &root)?;
        }
    }
    Ok(bootstrap)
}

#[tauri::command]
pub async fn list_attention_queue(
    state: State<'_, AppState>,
    include_resolved: Option<bool>,
) -> Result<Vec<AttentionItem>, CommandError> {
    state.app.list_attention_queue(include_resolved).await
}

#[tauri::command]
pub async fn resolve_attention_item<R: Runtime>(
    app: AppHandle<R>,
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
    state.app.get_telemetry_overview(thread_id.as_deref()).await
}

#[tauri::command]
pub async fn list_pool_endpoints(
    state: State<'_, AppState>,
) -> Result<Vec<PoolEndpointView>, CommandError> {
    state.app.list_pool_endpoints().await
}

#[tauri::command]
pub fn list_pool_strategies(
    state: State<'_, AppState>,
) -> Result<HashMap<String, RoutingStrategy>, CommandError> {
    state.app.list_pool_strategies()
}

#[tauri::command]
pub async fn set_pool_strategy(
    state: State<'_, AppState>,
    pool_id: String,
    strategy: RoutingStrategy,
) -> Result<HashMap<String, RoutingStrategy>, CommandError> {
    let app = state.app.clone();
    tauri::async_runtime::spawn_blocking(move || app.set_pool_strategy(&pool_id, strategy))
        .await
        .map_err(|err| CommandError::Runtime(format!("set pool strategy failed: {err}")))?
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
pub async fn steer_turn(
    state: State<'_, AppState>,
    thread_id: String,
    message: SteerMessage,
) -> Result<(), CommandError> {
    state.app.steer_turn(&thread_id, message).await
}

#[tauri::command]
pub async fn cancel_turn(
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<(), CommandError> {
    state.app.cancel_turn(&thread_id).await
}

#[tauri::command]
pub async fn list_thread_nodes(
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<ThreadHistoryView, CommandError> {
    state.app.list_thread_nodes(&thread_id).await
}

#[tauri::command]
pub async fn switch_branch(
    state: State<'_, AppState>,
    thread_id: String,
    leaf_node_id: String,
) -> Result<ThreadSummary, CommandError> {
    state.app.switch_branch(&thread_id, &leaf_node_id).await
}

fn allow_workspace_assets<R: Runtime>(
    app: &AppHandle<R>,
    root: &std::path::Path,
) -> Result<(), CommandError> {
    app.asset_protocol_scope()
        .allow_directory(root, true)
        .map_err(|err| CommandError::Runtime(format!("allow workspace assets: {err}")))
}

#[tauri::command]
pub async fn register_workspace<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    studio_id: String,
    root_path: String,
    display_name: Option<String>,
) -> Result<WorkspaceSummary, CommandError> {
    let workspace = state
        .app
        .register_workspace(&studio_id, &root_path, display_name)
        .await?;
    allow_workspace_assets(&app, &workspace.canonical_root()?)?;
    Ok(workspace)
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

#[tauri::command]
pub async fn list_global_assets(
    state: State<'_, AppState>,
    query: Option<ListGlobalAssetsQuery>,
) -> Result<Vec<GlobalAssetRecord>, CommandError> {
    state.app.list_global_assets(query).await
}

#[tauri::command]
pub async fn upsert_global_asset(
    state: State<'_, AppState>,
    request: UpsertGlobalAssetRequest,
) -> Result<GlobalAssetRecord, CommandError> {
    state.app.upsert_global_asset(request).await
}

#[tauri::command]
pub async fn trash_global_asset(
    state: State<'_, AppState>,
    asset_id: String,
    permanent: Option<bool>,
) -> Result<(), CommandError> {
    state.app.trash_global_asset(&asset_id, permanent).await
}

#[tauri::command]
pub async fn restore_global_asset(
    state: State<'_, AppState>,
    asset_id: String,
) -> Result<GlobalAssetRecord, CommandError> {
    state.app.restore_global_asset(&asset_id).await
}

#[tauri::command]
pub async fn apply_asset_to_project(
    state: State<'_, AppState>,
    asset_id: String,
    workspace_id: String,
) -> Result<ApplyAssetResult, CommandError> {
    state
        .app
        .apply_asset_to_project(&asset_id, &workspace_id)
        .await
}

#[tauri::command]
pub async fn upsert_unified_method(
    state: State<'_, AppState>,
    request: UpsertUnifiedMethodRequest,
) -> Result<UnifiedMethod, CommandError> {
    state.app.upsert_unified_method(request).await
}

#[tauri::command]
pub async fn delete_unified_method(
    state: State<'_, AppState>,
    method_id: String,
) -> Result<(), CommandError> {
    state.app.delete_unified_method(&method_id).await
}

#[tauri::command]
pub async fn get_project_method_binding(
    state: State<'_, AppState>,
    workspace_id: String,
) -> Result<ProjectMethodBinding, CommandError> {
    state.app.get_project_method_binding(&workspace_id).await
}

#[tauri::command]
pub async fn bind_project_method(
    state: State<'_, AppState>,
    workspace_id: String,
    method_id: Option<String>,
) -> Result<ProjectMethodBinding, CommandError> {
    state
        .app
        .bind_project_method(&workspace_id, method_id)
        .await
}

#[tauri::command]
pub async fn get_execution_guardrails(
    state: State<'_, AppState>,
) -> Result<ExecutionGuardrails, CommandError> {
    state.app.get_execution_guardrails().await
}

#[tauri::command]
pub async fn update_execution_guardrails(
    state: State<'_, AppState>,
    guardrails: ExecutionGuardrails,
) -> Result<ExecutionGuardrails, CommandError> {
    state.app.update_execution_guardrails(guardrails).await
}

#[tauri::command]
pub async fn get_browser_session(
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<Option<BrowserSessionSnapshot>, CommandError> {
    state.app.get_browser_session(&thread_id).await
}

#[tauri::command]
pub async fn browser_navigate(
    state: State<'_, AppState>,
    thread_id: String,
    url: String,
) -> Result<BrowserSessionSnapshot, CommandError> {
    state.app.browser_navigate(&thread_id, &url).await
}

#[tauri::command]
pub async fn browser_takeover(
    state: State<'_, AppState>,
    thread_id: String,
    reason: Option<String>,
) -> Result<BrowserSessionSnapshot, CommandError> {
    state.app.browser_takeover(&thread_id, reason).await
}

#[tauri::command]
pub async fn browser_resume(
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<BrowserSessionSnapshot, CommandError> {
    state.app.browser_resume(&thread_id).await
}

#[tauri::command]
pub async fn browser_capture_to_thread(
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<BrowserCaptureResult, CommandError> {
    state.app.browser_capture_to_thread(&thread_id).await
}

#[tauri::command]
pub async fn resolve_browser_approval(
    state: State<'_, AppState>,
    thread_id: String,
    approval_id: String,
    allow: bool,
) -> Result<BrowserSessionSnapshot, CommandError> {
    state
        .app
        .resolve_browser_approval(&thread_id, &approval_id, allow)
        .await
}

#[tauri::command]
pub async fn list_cleanup_candidates(
    state: State<'_, AppState>,
) -> Result<Vec<CleanupCandidateView>, CommandError> {
    state.app.list_cleanup_candidates().await
}

#[tauri::command]
pub async fn execute_session_cleanup(
    state: State<'_, AppState>,
    request: ExecuteCleanupRequest,
) -> Result<ExecuteCleanupResult, CommandError> {
    state.app.execute_session_cleanup(request).await
}

#[tauri::command]
pub async fn get_quota_cycle_drill(
    state: State<'_, AppState>,
    cycle_id: String,
) -> Result<CycleDrillView, CommandError> {
    state.app.get_quota_cycle_drill(&cycle_id).await
}

#[tauri::command]
pub async fn switch_track(
    state: State<'_, AppState>,
    thread_id: String,
    track: ExecutionTrack,
    unpin_pool: Option<bool>,
) -> Result<ThreadSummary, CommandError> {
    state.app.switch_track(&thread_id, track, unpin_pool).await
}

#[tauri::command]
pub async fn probe_pool_endpoint(
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<ProbeEndpointResult, CommandError> {
    state.app.probe_pool_endpoint(&endpoint_id).await
}

#[tauri::command]
pub async fn delete_pool_endpoint(
    state: State<'_, AppState>,
    id: String,
) -> Result<(), CommandError> {
    state.app.delete_pool_endpoint(&id).await
}

#[tauri::command]
pub async fn list_recent_media_jobs(
    state: State<'_, AppState>,
    workspace_id: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<MediaJobTelemetry>, CommandError> {
    state
        .app
        .list_recent_media_jobs(workspace_id.as_deref(), limit)
        .await
}

#[tauri::command]
pub async fn list_departments(
    state: State<'_, AppState>,
) -> Result<Vec<DepartmentRecord>, CommandError> {
    state.app.list_departments().await
}

#[tauri::command]
pub async fn upsert_department(
    state: State<'_, AppState>,
    request: UpsertDepartmentRequest,
) -> Result<DepartmentRecord, CommandError> {
    state.app.upsert_department(request).await
}

#[tauri::command]
pub async fn delete_department(state: State<'_, AppState>, id: String) -> Result<(), CommandError> {
    state.app.delete_department(&id).await
}

#[tauri::command]
pub async fn list_employees(
    state: State<'_, AppState>,
    department_id: Option<String>,
) -> Result<Vec<EmployeeRecord>, CommandError> {
    state.app.list_employees(department_id.as_deref()).await
}

#[tauri::command]
pub async fn upsert_employee(
    state: State<'_, AppState>,
    request: UpsertEmployeeRequest,
) -> Result<EmployeeRecord, CommandError> {
    state.app.upsert_employee(request).await
}

#[tauri::command]
pub async fn delete_employee(state: State<'_, AppState>, id: String) -> Result<(), CommandError> {
    state.app.delete_employee(&id).await
}

#[tauri::command]
pub async fn set_employee_method_hub(
    state: State<'_, AppState>,
    employee_id: String,
    method_id: Option<String>,
    combo_hub_id: Option<String>,
    overrides: Option<ModelCombinationHub>,
) -> Result<EmployeeRecord, CommandError> {
    state
        .app
        .set_employee_method_hub(
            &employee_id,
            method_id.as_deref(),
            combo_hub_id.as_deref(),
            overrides,
        )
        .await
}

#[tauri::command]
pub async fn list_combo_hubs(
    state: State<'_, AppState>,
) -> Result<Vec<ComboHubRecord>, CommandError> {
    state.app.list_combo_hubs().await
}

#[tauri::command]
pub async fn upsert_combo_hub(
    state: State<'_, AppState>,
    request: UpsertComboHubRequest,
) -> Result<ComboHubRecord, CommandError> {
    state.app.upsert_combo_hub(request).await
}

#[tauri::command]
pub async fn delete_combo_hub(state: State<'_, AppState>, id: String) -> Result<(), CommandError> {
    state.app.delete_combo_hub(&id).await
}

#[tauri::command]
pub async fn link_method_combo_hub(
    state: State<'_, AppState>,
    method_id: String,
    combo_hub_id: String,
    is_recommended: Option<bool>,
    sort_order: Option<i32>,
    unlink: Option<bool>,
) -> Result<Vec<MethodComboBinding>, CommandError> {
    state
        .app
        .link_method_combo_hub(
            &method_id,
            &combo_hub_id,
            is_recommended,
            sort_order,
            unlink,
        )
        .await
}

#[tauri::command]
pub async fn switch_thread_combo_hub(
    state: State<'_, AppState>,
    thread_id: String,
    combo_hub_id: Option<String>,
    persist_for_employee_id: Option<String>,
    usage_priority: Option<UsagePriority>,
    pinned_pool_id: Option<String>,
) -> Result<ThreadSummary, CommandError> {
    state
        .app
        .switch_thread_combo_hub(
            &thread_id,
            combo_hub_id.as_deref(),
            persist_for_employee_id.as_deref(),
            usage_priority,
            pinned_pool_id.as_deref(),
        )
        .await
}

#[cfg(test)]
mod ipc_tests;

#[cfg(test)]
#[tokio::test]
async fn asset_protocol_allows_only_registered_workspace_roots_beyond_the_configured_scope() {
    use tauri::test::mock_app;

    let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert_eq!(
        config["app"]["security"]["assetProtocol"]["scope"],
        serde_json::json!([
            "$APPDATA/browser_captures/**",
            "$APPLOCALDATA/browser_captures/**"
        ])
    );
    let dir = std::env::temp_dir().join(format!("meridian-asset-scope-{}", uuid::Uuid::new_v4()));
    let root = dir.join("project");
    let media = root.join("nested").join("clip.mp4");
    let sibling = dir.join("clip.mp4");
    std::fs::create_dir_all(media.parent().unwrap()).unwrap();
    std::fs::write(&media, []).unwrap();
    std::fs::write(&sibling, []).unwrap();

    let state = AppState::in_memory().unwrap();
    let app = mock_app();
    app.manage(state.clone());
    let scope = app.asset_protocol_scope();
    assert!(!scope.is_allowed(&media));
    assert!(
        register_workspace(
            app.handle().clone(),
            app.state(),
            "unknown".into(),
            dir.to_string_lossy().into_owned(),
            None,
        )
        .await
        .is_err()
    );
    assert!(!scope.is_allowed(&sibling));
    register_workspace(
        app.handle().clone(),
        app.state(),
        "video".into(),
        root.to_string_lossy().into_owned(),
        None,
    )
    .await
    .unwrap();
    assert!(scope.is_allowed(&media));
    assert!(!scope.is_allowed(&sibling));

    let reopened = mock_app();
    reopened.manage(state);
    assert!(!reopened.asset_protocol_scope().is_allowed(&media));
    get_bootstrap_state(reopened.handle().clone(), reopened.state())
        .await
        .unwrap();
    assert!(reopened.asset_protocol_scope().is_allowed(&media));
    assert!(!reopened.asset_protocol_scope().is_allowed(&sibling));
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(test)]
mod tests;

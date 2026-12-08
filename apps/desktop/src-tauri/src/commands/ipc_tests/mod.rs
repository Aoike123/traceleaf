use os_db::{Account, ContentCalendarSlot, ScopeRoleBinding};

use os_scheduler::{Department, DeptTicket, TicketStore};

use serde_json::{Value, json};

use tauri::ipc::{CallbackFn, InvokeBody};

use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};

use tauri::webview::InvokeRequest;

use super::AppState;

const VIDEO: &str = "mcn-short-video-v1";

struct Ipc {
    _app: tauri::App<MockRuntime>,
    window: tauri::WebviewWindow<MockRuntime>,
}

impl Ipc {
    fn new(state: AppState) -> Self {
        let app = mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![
                super::get_bootstrap_state,
                super::list_attention_queue,
                super::resolve_attention_item,
                super::get_telemetry_overview,
                super::list_pool_endpoints,
                super::list_pool_strategies,
                super::set_pool_strategy,
                super::list_cli_driver_presets,
                super::upsert_pool_endpoint,
                super::toggle_pool_endpoint,
                super::list_role_routes,
                super::set_role_route,
                super::create_thread,
                super::fork_thread,
                super::send_turn,
                super::steer_turn,
                super::cancel_turn,
                super::list_thread_nodes,
                super::switch_branch,
                super::register_workspace,
                super::studio_call_tool,
                super::cancel_queued_render,
                super::list_role_profiles,
                super::list_unified_methods,
                super::resolve_role_binding,
                super::request_method_change,
                super::launch_playbook_run,
                super::set_run_tier,
                super::set_account_circuit_breaker,
                super::list_accounts,
                super::list_dept_tickets,
                super::evaluate_qa_gate,
                super::list_ceo_digest,
                super::list_global_assets,
                super::upsert_global_asset,
                super::trash_global_asset,
                super::restore_global_asset,
                super::apply_asset_to_project,
                super::upsert_unified_method,
                super::delete_unified_method,
                super::get_project_method_binding,
                super::bind_project_method,
                super::get_execution_guardrails,
                super::update_execution_guardrails,
                super::get_browser_session,
                super::browser_navigate,
                super::browser_takeover,
                super::browser_resume,
                super::browser_capture_to_thread,
                super::resolve_browser_approval,
                super::list_cleanup_candidates,
                super::execute_session_cleanup,
                super::get_quota_cycle_drill,
                super::switch_track,
                super::probe_pool_endpoint,
                super::delete_pool_endpoint,
                super::list_recent_media_jobs,
                super::list_departments,
                super::upsert_department,
                super::delete_department,
                super::list_employees,
                super::upsert_employee,
                super::delete_employee,
                super::set_employee_method_hub,
                super::list_combo_hubs,
                super::upsert_combo_hub,
                super::delete_combo_hub,
                super::link_method_combo_hub,
                super::switch_thread_combo_hub,
            ])
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { _app: app, window }
    }

    fn call(&self, name: &str, body: Value) -> Result<Value, Value> {
        let url = if cfg!(any(windows, target_os = "android")) {
            "http://tauri.localhost"
        } else {
            "tauri://localhost"
        };
        get_ipc_response(
            &self.window,
            InvokeRequest {
                cmd: name.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: url.parse().unwrap(),
                body: InvokeBody::Json(body),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            },
        )
        .map(|response| response.deserialize().unwrap())
    }
}

fn account(state: &AppState) {
    state
        .app
        .db()
        .insert_account(&Account {
            account_id: "channel".into(),
            name: "News".into(),
            platform: "video".into(),
            workspace_id: None,
            profile_tier: Some("Budget".into()),
            daily_budget_usd: 1.0,
            monthly_budget_usd: 20.0,
            spent_today_usd: 0.25,
            spent_month_usd: 2.5,
            circuit_broken: false,
            circuit_reason: None,
            status: "active".into(),
            created_at: 1,
            updated_at: os_core::time::now_ms(),
        })
        .unwrap();
}

fn studio_thread(state: &AppState, studio: &str) {
    state.app.db().with_conn(|conn| {
        conn.execute("INSERT INTO workspaces (id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
            VALUES (?1,?1,'/workspace','Workspace',1,1)", [studio])?;
        conn.execute("INSERT INTO threads (id,workspace_id,studio_id,role_id,title,track_json,status,created_at_ms,updated_at_ms)
            VALUES (?1,?2,?2,'director','Approval','{}','ready',1,1)", os_db::rusqlite::params![format!("{studio}-thread"), studio])?;
        Ok(())
    }).unwrap();
}

struct IpcMockBrowserDriver;

#[async_trait::async_trait]
impl os_app::BrowserDriver for IpcMockBrowserDriver {
    async fn navigate(
        &self,
        _thread_id: &str,
        url: &str,
    ) -> Result<os_app::BrowserNavigationOutput, os_app::error::AppError> {
        const PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGMwdgkFAAF6AM0Ec3WuAAAAAElFTkSuQmCC";
        Ok(os_app::BrowserNavigationOutput {
            final_url: url.to_owned(),
            title: format!("IPC {url}"),
            frame_data_url: Some(format!("data:image/png;base64,{PIXEL_PNG}")),
            frame_width: 1,
            frame_height: 1,
        })
    }
}

struct IpcMockTransport;

struct IpcOnceBody(Option<Vec<u8>>);

#[async_trait::async_trait]
impl os_runtime::wire::WireBody for IpcOnceBody {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, os_runtime::wire::WireError> {
        Ok(self.0.take())
    }
}

#[async_trait::async_trait]
impl os_runtime::wire::WireTransport for IpcMockTransport {
    async fn send(
        &self,
        _request: os_runtime::wire::WireRequest,
    ) -> Result<Box<dyn os_runtime::wire::WireBody>, os_runtime::wire::WireError> {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ipc ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );
        Ok(Box::new(IpcOnceBody(Some(sse.as_bytes().to_vec()))))
    }
}

struct IpcBlockingRenderRunner;

#[async_trait::async_trait]
impl studio_video_bridge::RenderRunner for IpcBlockingRenderRunner {
    async fn run(
        &self,
        _spec: &studio_video_bridge::RenderJobSpec,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<String, String> {
        cancel.cancelled().await;
        Err("cancelled".into())
    }
}

mod catalog_and_governance;

mod accounts_and_launches;

mod workspace_and_turns;

mod commands_and_parity;

mod media_org_and_probe;

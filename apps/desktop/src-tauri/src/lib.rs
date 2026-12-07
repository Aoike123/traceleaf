pub mod commands;
pub mod state;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager};
use tokio::sync::broadcast::error::RecvError;

pub use commands::{
    EVENT_ATTENTION_UPDATED, EVENT_RUNTIME_EVENT, EVENT_RUNTIME_LAGGED, EVENT_TELEMETRY_UPDATED,
};
pub use state::AppState;

fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_item = MenuItem::with_id(app, "show", "Show Meridian", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("meridian-tray")
        .menu(&menu)
        .tooltip("Meridian")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    Ok(())
}

fn forward_events<R: tauri::Runtime>(app: &tauri::AppHandle<R>, state: &AppState) {
    let app_core = state.app.clone();
    let wakeup = app_core.db().subscribe_attention_wakeup();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let notified = wakeup.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            match app_core.take_attention_updates().await {
                Ok(items) => {
                    for item in items {
                        let _ = handle.emit(EVENT_ATTENTION_UPDATED, item);
                    }
                }
                Err(e) => eprintln!("Reading attention updates failed: {e}"),
            }
            notified.await;
        }
    });

    tauri::async_runtime::spawn(forward_runtime_events(
        app.clone(),
        state.app.runtime().subscribe(),
    ));
}

async fn forward_runtime_events<R: tauri::Runtime>(
    handle: tauri::AppHandle<R>,
    mut events: tokio::sync::broadcast::Receiver<os_runtime::RuntimeEvent>,
) {
    loop {
        match events.recv().await {
            Ok(event) => {
                let _ = handle.emit(EVENT_RUNTIME_EVENT, &event);
                let thread_id = match &event {
                    os_runtime::RuntimeEvent::UsageRecorded { call } => call.thread_id.clone(),
                    os_runtime::RuntimeEvent::TurnCompleted { thread_id, .. } => thread_id.clone(),
                    _ => continue,
                };
                if let Ok(overview) = handle
                    .state::<AppState>()
                    .app
                    .get_telemetry_overview(Some(&thread_id))
                    .await
                {
                    let _ = handle.emit(EVENT_TELEMETRY_UPDATED, overview);
                }
            }
            Err(RecvError::Lagged(skipped)) => {
                let _ = handle.emit(
                    EVENT_RUNTIME_LAGGED,
                    serde_json::json!({ "skipped": skipped }),
                );
            }
            Err(RecvError::Closed) => break,
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let fallback = app.path().app_data_dir().ok();
            let app_state = AppState::open_default(fallback, &app.path().resource_dir()?)
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;
            app.manage(app_state);
            forward_events(app.handle(), &app.state::<AppState>());
            setup_tray(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap_state,
            commands::list_attention_queue,
            commands::resolve_attention_item,
            commands::get_telemetry_overview,
            commands::list_pool_endpoints,
            commands::list_pool_strategies,
            commands::set_pool_strategy,
            commands::list_cli_driver_presets,
            commands::upsert_pool_endpoint,
            commands::toggle_pool_endpoint,
            commands::list_role_routes,
            commands::set_role_route,
            commands::create_thread,
            commands::fork_thread,
            commands::send_turn,
            commands::steer_turn,
            commands::cancel_turn,
            commands::list_thread_nodes,
            commands::switch_branch,
            commands::register_workspace,
            commands::studio_call_tool,
            commands::cancel_queued_render,
            commands::list_role_profiles,
            commands::list_unified_methods,
            commands::resolve_role_binding,
            commands::request_method_change,
            commands::launch_playbook_run,
            commands::set_run_tier,
            commands::set_account_circuit_breaker,
            commands::list_accounts,
            commands::list_dept_tickets,
            commands::evaluate_qa_gate,
            commands::list_ceo_digest,
            commands::list_global_assets,
            commands::upsert_global_asset,
            commands::trash_global_asset,
            commands::restore_global_asset,
            commands::apply_asset_to_project,
            commands::upsert_unified_method,
            commands::delete_unified_method,
            commands::get_project_method_binding,
            commands::bind_project_method,
            commands::get_execution_guardrails,
            commands::update_execution_guardrails,
            commands::get_browser_session,
            commands::browser_navigate,
            commands::browser_takeover,
            commands::browser_resume,
            commands::browser_capture_to_thread,
            commands::resolve_browser_approval,
            commands::list_cleanup_candidates,
            commands::execute_session_cleanup,
            commands::get_quota_cycle_drill,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Meridian desktop shell")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event
                && let Some(state) = app.try_state::<AppState>()
            {
                let errors = tauri::async_runtime::block_on(state.app.shutdown());
                for (studio_id, err) in errors {
                    eprintln!("Shutting down studio `{studio_id}` failed: {err}");
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use os_app::AppOptions;
    use os_governance::{AttentionItem, AttentionKind, AttentionQueue};
    use os_pool::{EndpointKind, LlmProtocol, PoolEndpoint};
    use os_runtime::wire::{WireBody, WireError, WireRequest, WireTransport};
    use os_runtime::{CreateThreadSpec, ExecutionTrack, TurnInput};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use studio_video_bridge::VideoWorkerConfig;
    use tauri::Listener;
    use tokio::sync::mpsc;

    #[derive(Default)]
    struct LocalProvider(Mutex<Vec<Value>>);

    struct Body(Option<Vec<u8>>);
    #[async_trait::async_trait]
    impl WireBody for Body {
        async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
            Ok(self.0.take())
        }
    }
    #[async_trait::async_trait]
    impl WireTransport for LocalProvider {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.0.lock().unwrap().push(request.body);
            let stream = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"local answer\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":7}}\n\n",
                "data: [DONE]\n\n"
            );
            Ok(Box::new(Body(Some(stream.as_bytes().to_vec()))))
        }
    }

    #[tokio::test]
    async fn runtime_lag_reports_skipped_count_then_forwards_retained_events() {
        let app = tauri::test::mock_app();
        let (tx, mut received) = mpsc::unbounded_channel();
        for name in [EVENT_RUNTIME_LAGGED, EVENT_RUNTIME_EVENT] {
            let tx = tx.clone();
            app.listen_any(name, move |event| {
                tx.send((
                    name,
                    serde_json::from_str::<Value>(event.payload()).unwrap(),
                ))
                .unwrap();
            });
        }
        let (sender, events) = tokio::sync::broadcast::channel(2);
        for n in 0..5 {
            sender
                .send(os_runtime::RuntimeEvent::StreamDelta {
                    thread_id: "thread".into(),
                    turn_id: "turn".into(),
                    channel: os_runtime::DeltaChannel::Text,
                    text: n.to_string(),
                })
                .unwrap();
        }
        drop(sender);
        forward_runtime_events(app.handle().clone(), events).await;
        assert_eq!(
            received.try_recv().unwrap(),
            ("os://runtime-lagged", json!({"skipped": 3}))
        );
        for n in ["3", "4"] {
            let (name, event) = received.try_recv().unwrap();
            assert_eq!(name, EVENT_RUNTIME_EVENT);
            assert_eq!(event["text"], n);
        }
    }

    #[tokio::test]
    async fn tauri_forwards_committed_attention_and_real_runtime_events() {
        let app = tauri::test::mock_app();
        let provider = Arc::new(LocalProvider::default());
        let state = AppState::in_memory_with_options(
            VideoWorkerConfig::default(),
            AppOptions {
                transport: Some(provider.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        state
            .app
            .db()
            .insert_workspace(&os_db::Workspace {
                id: "ws".into(),
                studio_id: "video".into(),
                root_path: root.to_str().unwrap().into(),
                display_name: "Video".into(),
                fingerprint: None,
                created_at_ms: 1,
                last_opened_ms: 1,
            })
            .unwrap();
        let thread = state
            .app
            .create_thread(CreateThreadSpec {
                workspace_id: "ws".into(),
                studio_id: "video".into(),
                role_id: "director".into(),
                title: "Local provider".into(),
                parent_thread_id: None,
                track: ExecutionTrack::Native {
                    pool_id: "api".into(),
                    model: "local".into(),
                    reasoning_effort: None,
                },
            })
            .await
            .unwrap();
        app.manage(state.clone());
        let (tx, mut rx) = mpsc::unbounded_channel();
        for name in [
            EVENT_ATTENTION_UPDATED,
            EVENT_RUNTIME_EVENT,
            EVENT_TELEMETRY_UPDATED,
        ] {
            let tx = tx.clone();
            app.listen_any(name, move |e| {
                let _ = tx.send((name, serde_json::from_str::<Value>(e.payload()).unwrap()));
            });
        }
        forward_events(app.handle(), &state);
        state
            .app
            .db()
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                tx.execute(
                    "INSERT INTO attention_queue
                    VALUES ('rolled-back','video','ws',?1,'approval',1,'rollback','{}','pending',1,NULL)",
                    [&thread.thread_id],
                )?;
                tx.rollback()?;
                Ok(())
            })
            .unwrap();
        state
            .app
            .attention_queue()
            .enqueue(AttentionItem {
                id: "approval".into(),
                studio_id: "video".into(),
                workspace_id: "ws".into(),
                thread_id: thread.thread_id.clone(),
                kind: AttentionKind::Approval,
                priority: 1,
                summary: "Approve".into(),
                payload_json: json!({}),
                status: "pending".into(),
                created_at_ms: 1,
            })
            .await
            .unwrap();
        let (name, item) = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(name, EVENT_ATTENTION_UPDATED);
        assert_eq!(item["id"], "approval");

        state
            .app
            .db()
            .save_pool_endpoint(&os_db::PoolEndpoint {
                id: "ep".into(),
                pool_id: "api".into(),
                kind: "llm_api".into(),
                protocol: "openai_completions".into(),
                base_url: Some("https://provider.invalid".into()),
                credential_ref: String::new(),
                config_json: json!({"models":["local"]}).to_string(),
                weight: 10,
                max_concurrency: 1,
                enabled: true,
                cooldown_until_ms: None,
                cooldown_reason: None,
                auth_invalid_at_ms: None,
                created_at_ms: 1,
                updated_at_ms: 1,
            })
            .unwrap();
        state.app.pool_router().upsert_endpoint(PoolEndpoint {
            id: "ep".into(),
            pool_id: "api".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://provider.invalid".into(),
            },
            credential_ref: String::new(),
            models: vec!["local".into()],
            weight: 10,
            max_concurrency: 1,
            enabled: true,
        });

        let turn = state
            .app
            .send_turn(
                &thread.thread_id,
                TurnInput {
                    text: "ping".into(),
                    image_paths: vec![],
                    focus_json: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(turn.thread_id, thread.thread_id);

        let mut saw_runtime_delta = false;
        let mut saw_telemetry = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(4);
        while !(saw_runtime_delta && saw_telemetry) && tokio::time::Instant::now() < deadline {
            if let Ok(Some((event_name, payload))) =
                tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv()).await
            {
                if event_name == EVENT_RUNTIME_EVENT
                    && payload["type"] == "stream_delta"
                    && payload["text"] == "local answer"
                {
                    saw_runtime_delta = true;
                }
                if event_name == EVENT_TELEMETRY_UPDATED && payload["total_output_tokens"] == 7 {
                    saw_telemetry = true;
                }
            }
        }
        assert!(saw_runtime_delta, "expected real StreamDelta from runtime");
        assert!(saw_telemetry, "expected real TelemetryOverview update");
    }
}

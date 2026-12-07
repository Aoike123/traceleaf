pub mod commands;
mod leases;
mod runtime;
pub mod state;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager};
use tokio::sync::broadcast::error::RecvError;

pub use commands::{EVENT_ATTENTION_UPDATED, EVENT_RUNTIME_EVENT, EVENT_TELEMETRY_UPDATED};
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
    let mut updates = state.attention_updates.subscribe();
    let db = state.db.clone();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match commands::take_attention_updates(&db) {
                Ok(items) => {
                    for item in items {
                        let _ = handle.emit(EVENT_ATTENTION_UPDATED, item);
                    }
                }
                Err(e) => eprintln!("Reading attention updates failed: {e}"),
            }
            if matches!(updates.recv().await, Err(RecvError::Closed)) {
                break;
            }
        }
    });

    let mut events = state.runtime_services.events.subscribe();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    let _ = handle.emit(EVENT_RUNTIME_EVENT, &event);
                    let thread_id = match &event {
                        os_runtime::RuntimeEvent::UsageRecorded { call } => &call.thread_id,
                        os_runtime::RuntimeEvent::TurnCompleted { thread_id, .. } => thread_id,
                        _ => continue,
                    };
                    if let Ok(overview) = commands::get_telemetry_overview_impl(
                        &handle.state::<AppState>(),
                        Some(thread_id),
                    ) {
                        let _ = handle.emit(EVENT_TELEMETRY_UPDATED, overview);
                    }
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });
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
            commands::list_cli_driver_presets,
            commands::upsert_pool_endpoint,
            commands::toggle_pool_endpoint,
            commands::list_role_routes,
            commands::set_role_route,
            commands::create_thread,
            commands::fork_thread,
            commands::send_turn,
            commands::video_call_tool,
            commands::code_call_tool,
            commands::list_role_profiles,
            commands::list_unified_methods,
            commands::resolve_role_binding,
            commands::playbooks::request_method_change,
            commands::playbooks::launch_playbook_run,
            commands::playbooks::set_run_tier,
            commands::mcn::set_account_circuit_breaker,
            commands::list_accounts,
            commands::list_dept_tickets,
            commands::evaluate_qa_gate,
            commands::list_ceo_digest,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Meridian desktop shell")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event
                && let Some(state) = app.try_state::<AppState>()
                && let Err(e) = tauri::async_runtime::block_on(state.video_studio.shutdown())
            {
                eprintln!("Stopping video exports failed: {e}");
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use os_governance::{AttentionItem, AttentionKind, AttentionQueue};
    use os_pool::{EndpointKind, LlmProtocol, PoolEndpoint};
    use os_runtime::wire::{WireBody, WireError, WireRequest, WireTransport};
    use os_runtime::{CreateThreadSpec, ExecutionTrack, TurnInput};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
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
    async fn tauri_forwards_committed_attention_and_real_runtime_events() {
        let app = tauri::test::mock_app();
        let mut state = AppState::in_memory().unwrap();
        let provider = Arc::new(LocalProvider::default());
        state.runtime_services.transport = provider.clone();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        state
            .db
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
        let thread = commands::create_thread_impl(
            &state,
            CreateThreadSpec {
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
            },
        )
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
        state.db.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute("INSERT INTO attention_queue
                VALUES ('rolled-back','video','ws',?1,'approval',1,'rollback','{}','pending',1,NULL)", [&thread.thread_id])?;
            tx.rollback()?;
            Ok(())
        }).unwrap();
        state
            .attention_queue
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
        assert_eq!(item["status"], "pending");

        assert!(state.pool_router.add_endpoint(PoolEndpoint {
            id: "ep".into(),
            pool_id: "api".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "http://fixture.invalid/v1".into(),
            },
            credential_ref: "test".into(),
            enabled: true,
            models: vec!["local".into()],
            weight: 1,
            max_concurrency: 1,
        }));
        let mut thread_id = thread.thread_id;
        for (index, question) in ["first question", "fork question"].into_iter().enumerate() {
            let turn = commands::send_turn_impl(
                &state,
                &thread_id,
                TurnInput {
                    text: question.into(),
                    image_paths: vec![],
                    focus_json: None,
                },
            )
            .await
            .unwrap();
            let node = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                let mut events = Vec::new();
                let mut completed = None;
                let mut ledger = false;
                loop {
                    let (name, event) = rx.recv().await.unwrap();
                    if name == EVENT_RUNTIME_EVENT {
                        let kind = event["type"].as_str().unwrap();
                        if kind == "usage_recorded" {
                            assert_eq!(event["call"]["thread_id"], thread_id);
                        } else {
                            assert_eq!(event["thread_id"], thread_id);
                            assert_eq!(event["turn_id"], turn.turn_id);
                        }
                        events.push(kind.to_owned());
                        if kind == "turn_completed" {
                            let sessions = state.sessions.lock().await;
                            let session = &sessions[&thread_id];
                            assert_eq!(
                                event["status"],
                                "completed",
                                "{:?}",
                                session
                                    .runtime
                                    .turn_error(&session.runtime_id, &turn.turn_id)
                            );
                            completed = event["node_id"].as_str().map(str::to_owned);
                        }
                    } else if name == EVENT_TELEMETRY_UPDATED
                        && event["session_thread_id"] == thread_id
                    {
                        assert_eq!(event["session_llm_call_count"], 1);
                        assert_eq!(event["llm_call_count"], index + 1);
                        ledger = true;
                    }
                    if ledger && let Some(node) = completed.take() {
                        for expected in [
                            "turn_started",
                            "context_snapshot",
                            "stream_delta",
                            "usage_recorded",
                            "turn_completed",
                        ] {
                            assert!(
                                events.iter().any(|s| s == expected),
                                "missing {expected} in {events:?}"
                            );
                        }
                        break node;
                    }
                }
            })
            .await
            .expect("runtime and ledger events");
            assert_eq!(
                state.db.thread(&thread_id).unwrap().unwrap().active_leaf_id,
                Some(node.clone())
            );
            if index == 0 {
                thread_id = commands::fork_thread_impl(&state, &thread_id, &node, None)
                    .unwrap()
                    .thread_id;
            }
        }
        let requests = provider.0.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let history = requests[1]["messages"].to_string();
        for text in ["first question", "local answer", "fork question"] {
            assert!(history.contains(text));
        }
    }
}

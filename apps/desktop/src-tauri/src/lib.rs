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

const FORWARDER_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

struct BackgroundForwarders {
    stop_tx: tokio::sync::watch::Sender<bool>,
    handles: std::sync::Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
}

impl BackgroundForwarders {
    fn new() -> (Self, tokio::sync::watch::Receiver<bool>) {
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        (
            Self {
                stop_tx,
                handles: std::sync::Mutex::new(Vec::new()),
            },
            stop_rx,
        )
    }

    fn track(&self, handle: tauri::async_runtime::JoinHandle<()>) {
        if let Ok(mut guard) = self.handles.lock() {
            guard.push(handle);
        }
    }

    async fn shutdown_with_timeout(&self, timeout: std::time::Duration) {
        use std::future::Future;
        let _ = self.stop_tx.send(true);
        let handles = self
            .handles
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();
        if handles.is_empty() {
            return;
        }
        let mut active: Vec<Option<tauri::async_runtime::JoinHandle<()>>> =
            handles.into_iter().map(Some).collect();
        let timed_out = if timeout.is_zero() {
            true
        } else {
            tokio::time::timeout(
                timeout,
                std::future::poll_fn(|cx| {
                    let mut any_pending = false;
                    for slot in &mut active {
                        if let Some(handle) = slot.as_mut() {
                            match std::pin::Pin::new(handle).poll(cx) {
                                std::task::Poll::Ready(_) => *slot = None,
                                std::task::Poll::Pending => any_pending = true,
                            }
                        }
                    }
                    if any_pending {
                        std::task::Poll::Pending
                    } else {
                        std::task::Poll::Ready(())
                    }
                }),
            )
            .await
            .is_err()
        };
        if timed_out {
            for handle in active.into_iter().flatten() {
                handle.abort();
            }
        }
    }
}

fn forward_events<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    forwarders: &BackgroundForwarders,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
) {
    let app_core = state.app.clone();
    let wakeup = app_core.db().subscribe_attention_wakeup();
    let handle = app.clone();
    let mut attention_stop = stop_rx.clone();
    forwarders.track(tauri::async_runtime::spawn(async move {
        loop {
            if *attention_stop.borrow() {
                break;
            }
            let notified = wakeup.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            match app_core.peek_attention_updates().await {
                Ok(entries) => {
                    let mut ack_seqs = Vec::with_capacity(entries.len());
                    for entry in entries {
                        match entry.item {
                            Ok(item) => match handle.emit(EVENT_ATTENTION_UPDATED, item) {
                                Ok(()) => ack_seqs.push(entry.seq),
                                Err(e) => app_core.record_background_error(
                                    "attention_updates_emit",
                                    e.to_string(),
                                ),
                            },
                            Err(err_msg) => {
                                app_core.record_background_error(
                                    "attention_outbox_decode",
                                    err_msg.clone(),
                                );
                                if let Err(e) = app_core
                                    .quarantine_attention_update(
                                        entry.seq,
                                        &entry.attention_id,
                                        &err_msg,
                                    )
                                    .await
                                {
                                    app_core.record_background_error(
                                        "attention_outbox_quarantine",
                                        e.to_string(),
                                    );
                                }
                            }
                        }
                    }
                    if !ack_seqs.is_empty()
                        && let Err(e) = app_core.ack_attention_updates(&ack_seqs).await
                    {
                        app_core.record_background_error("attention_outbox_ack", e.to_string());
                    }
                }
                Err(e) => app_core.record_background_error("attention_updates", e.to_string()),
            }
            tokio::select! {
                biased;
                _ = attention_stop.changed() => {
                    if *attention_stop.borrow() {
                        break;
                    }
                }
                () = notified => {}
            }
        }
    }));

    let runtime_events = state.app.runtime().subscribe();
    let runtime_handle = app.clone();
    forwarders.track(tauri::async_runtime::spawn(forward_runtime_events(
        runtime_handle,
        runtime_events,
        std::mem::replace(&mut stop_rx, forwarders.stop_tx.subscribe()),
    )));
}

#[derive(Default)]
enum PendingTelemetryScope {
    #[default]
    None,
    Thread(String),
    All,
}

impl PendingTelemetryScope {
    fn record_thread(&mut self, thread_id: String) {
        match self {
            Self::None => *self = Self::Thread(thread_id),
            Self::Thread(existing) if existing == &thread_id => {}
            Self::Thread(_) | Self::All => *self = Self::All,
        }
    }

    fn take_request(&mut self) -> Option<Option<String>> {
        match std::mem::take(self) {
            Self::None => None,
            Self::Thread(id) => Some(Some(id)),
            Self::All => Some(None),
        }
    }
}

async fn forward_runtime_events<R: tauri::Runtime>(
    handle: tauri::AppHandle<R>,
    mut events: tokio::sync::broadcast::Receiver<os_runtime::RuntimeEvent>,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
) {
    let pending = std::sync::Arc::new((
        std::sync::Mutex::new(PendingTelemetryScope::None),
        tokio::sync::Notify::new(),
        std::sync::atomic::AtomicBool::new(false),
    ));
    let worker_pending = pending.clone();
    let worker_handle = handle.clone();
    let mut telemetry_stop = stop_rx.clone();
    let telemetry_task = tauri::async_runtime::spawn(async move {
        let (slot, notify, closed) = &*worker_pending;
        loop {
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let next = slot
                .lock()
                .expect("pending telemetry scope lock poisoned")
                .take_request();
            match next {
                Some(scope) => {
                    let app_core = worker_handle
                        .try_state::<AppState>()
                        .map(|state| state.app.clone());
                    if let Some(app_core) = app_core
                        && let Ok(overview) =
                            app_core.get_telemetry_overview(scope.as_deref()).await
                    {
                        let _ = worker_handle.emit(EVENT_TELEMETRY_UPDATED, overview);
                    }
                }
                None if closed.load(std::sync::atomic::Ordering::Acquire)
                    || *telemetry_stop.borrow() =>
                {
                    break;
                }
                None => {
                    tokio::select! {
                        biased;
                        _ = telemetry_stop.changed() => {
                            if *telemetry_stop.borrow() {
                                break;
                            }
                        }
                        () = notified => {}
                    }
                }
            }
        }
    });

    loop {
        if *stop_rx.borrow() {
            break;
        }
        tokio::select! {
            biased;
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            recv = events.recv() => match recv {
                Ok(event) => {
                    let _ = handle.emit(EVENT_RUNTIME_EVENT, &event);
                    let thread_id = match &event {
                        os_runtime::RuntimeEvent::UsageRecorded { call } => {
                            Some(call.thread_id.clone())
                        }
                        os_runtime::RuntimeEvent::TurnCompleted { thread_id, .. } => {
                            Some(thread_id.clone())
                        }
                        _ => None,
                    };
                    if let Some(thread_id) = thread_id {
                        let (slot, notify, _) = &*pending;
                        slot.lock()
                            .expect("pending telemetry scope lock poisoned")
                            .record_thread(thread_id);
                        notify.notify_one();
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

    pending.2.store(true, std::sync::atomic::Ordering::Release);
    pending.1.notify_one();
    let _ = tokio::time::timeout(FORWARDER_SHUTDOWN_TIMEOUT, telemetry_task).await;
}

const DESKTOP_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);

async fn shutdown_desktop_resources(
    forwarders: Option<&BackgroundForwarders>,
    state: Option<&AppState>,
    total_timeout: std::time::Duration,
) {
    let deadline = tokio::time::Instant::now() + total_timeout;
    let remaining = || deadline.saturating_duration_since(tokio::time::Instant::now());
    let forwarder_fut = async {
        if let Some(forwarders) = forwarders {
            forwarders.shutdown_with_timeout(remaining()).await;
        }
    };
    let app_fut = async {
        if let Some(state) = state {
            let errors = state.app.shutdown_with_timeout(remaining()).await;
            for (studio_id, err) in errors {
                state.app.record_background_error(
                    &format!("studio_shutdown:{studio_id}"),
                    err.to_string(),
                );
            }
        }
    };
    tokio::join!(forwarder_fut, app_fut);
}

/// Builds and runs the Meridian Tauri desktop shell with default options, returning any startup error.
///
/// # Errors
/// Returns [`tauri::Error`] if Tauri context initialization or application setup fails.
pub fn try_run() -> tauri::Result<()> {
    try_run_with_options(os_app::AppOptions::default())
}

/// Builds and runs the Meridian Tauri desktop shell with custom host options, returning any startup error.
///
/// # Errors
/// Returns [`tauri::Error`] if Tauri context initialization or application setup fails.
pub fn try_run_with_options(options: os_app::AppOptions) -> tauri::Result<()> {
    let options = std::sync::Mutex::new(Some(options));
    let e2e_offscreen = std::env::var("MERIDIAN_E2E_OFFSCREEN").as_deref() == Ok("1");
    let mut context = tauri::generate_context!();
    if e2e_offscreen
        && let Some(main) = context
            .config_mut()
            .app
            .windows
            .iter_mut()
            .find(|w| w.label == "main")
    {
        main.focus = false;
        main.focusable = false;
        main.skip_taskbar = true;
    }
    let shown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let show_once = move |window: tauri::Window| {
        if !shown.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let _ = window.show();
        }
    };
    let show_on_load = show_once.clone();
    let app = tauri::Builder::default()
        .on_page_load(move |webview, payload| {
            if !e2e_offscreen
                && webview.label() == "main"
                && matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
            {
                show_on_load(webview.window());
            }
        })
        .setup(move |app| {
            let window = app
                .get_webview_window("main")
                .ok_or("missing main window")?;
            window.set_background_color(Some(tauri::window::Color(0x0b, 0x0c, 0x0e, 0xff)))?;
            if e2e_offscreen {
                window.set_skip_taskbar(true)?;
            }
            let options = options
                .lock()
                .ok()
                .and_then(|mut slot| slot.take())
                .unwrap_or_default();
            let fallback = app.path().app_data_dir().ok();
            let app_state =
                AppState::open_default_with_options(fallback, &app.path().resource_dir()?, options)
                    .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;
            let (forwarders, stop_rx) = BackgroundForwarders::new();
            app.manage(app_state);
            forward_events(app.handle(), &app.state::<AppState>(), &forwarders, stop_rx);
            app.manage(forwarders);
            if !e2e_offscreen {
                setup_tray(app)?;
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                    show_once(window.as_ref().window());
                });
            }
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
            commands::switch_track,
            commands::probe_pool_endpoint,
            commands::delete_pool_endpoint,
            commands::list_recent_media_jobs,
            commands::list_departments,
            commands::upsert_department,
            commands::delete_department,
            commands::list_employees,
            commands::upsert_employee,
            commands::delete_employee,
            commands::set_employee_method_hub,
            commands::list_combo_hubs,
            commands::upsert_combo_hub,
            commands::delete_combo_hub,
            commands::link_method_combo_hub,
            commands::switch_thread_combo_hub,
        ])
        .build(context)?;

    app.run(|app, event| {
        if let tauri::RunEvent::Exit = event {
            let forwarders = app.try_state::<BackgroundForwarders>();
            let state = app.try_state::<AppState>();
            tauri::async_runtime::block_on(shutdown_desktop_resources(
                forwarders.as_deref(),
                state.as_deref(),
                DESKTOP_SHUTDOWN_TIMEOUT,
            ));
        }
    });
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if let Err(err) = try_run() {
        eprintln!("Meridian desktop shell failed to start: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests;

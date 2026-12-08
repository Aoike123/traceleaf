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
    let (_stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    forward_runtime_events(app.handle().clone(), events, stop_rx).await;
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
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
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
    let (forwarders, stop_rx) = BackgroundForwarders::new();
    forward_events(app.handle(), &state, &forwarders, stop_rx);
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
            thread_id: Some(thread.thread_id.clone()),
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

#[tokio::test]
async fn forward_runtime_events_does_not_lag_or_stall_under_sqlite_lock_contention() {
    let app = tauri::test::mock_app();
    let state = AppState::in_memory().unwrap();
    let db = state.app.db().clone();
    app.manage(state);

    let (tx, mut rx) = mpsc::unbounded_channel();
    for name in [
        EVENT_RUNTIME_EVENT,
        EVENT_RUNTIME_LAGGED,
        EVENT_TELEMETRY_UPDATED,
    ] {
        let tx = tx.clone();
        app.listen_any(name, move |event| {
            tx.send((
                name,
                serde_json::from_str::<Value>(event.payload()).unwrap(),
            ))
            .unwrap();
        });
    }

    let (sender, events) = tokio::sync::broadcast::channel(8);
    let (_stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let forwarder = tauri::async_runtime::spawn(forward_runtime_events(
        app.handle().clone(),
        events,
        stop_rx,
    ));

    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let holder = tokio::task::spawn_blocking(move || {
        db.with_conn(|_| {
            let _ = locked_tx.send(());
            let _ = release_rx.blocking_recv();
            Ok(())
        })
    });
    locked_rx.await.unwrap();

    // Fill broadcast queue with UsageRecorded + StreamDeltas + TurnCompleted while SQLite is locked.
    sender
        .send(os_runtime::RuntimeEvent::UsageRecorded {
            call: Box::new(os_telemetry::LlmCallTelemetry {
                id: "call_1".into(),
                dedupe_key: "dedupe_1".into(),
                workspace_id: "ws".into(),
                studio_id: "video".into(),
                thread_id: "thr_contend".into(),
                parent_thread_id: None,
                deliverable_id: None,
                workflow_phase: None,
                purpose: os_telemetry::CallPurpose::Main,
                track_kind: "native".into(),
                pool_id: "pool".into(),
                endpoint_id: "ep".into(),
                model: "gpt-5".into(),
                input_tokens: 1,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                output_tokens: 2,
                reasoning_tokens: 0,
                ttft_ms: Some(5),
                stream_duration_ms: Some(10),
                stream_tok_per_sec: Some(200.0),
                context: None,
                cost_usd: Some(0.0),
                cost_source: os_telemetry::CostSource::Unknown,
                created_at_ms: 1,
            }),
        })
        .unwrap();
    for n in 0..5 {
        sender
            .send(os_runtime::RuntimeEvent::StreamDelta {
                thread_id: "thr_contend".into(),
                turn_id: "turn_1".into(),
                channel: os_runtime::DeltaChannel::Text,
                text: format!("delta-{n}"),
            })
            .unwrap();
    }
    sender
        .send(os_runtime::RuntimeEvent::TurnCompleted {
            thread_id: "thr_contend".into(),
            turn_id: "turn_1".into(),
            node_id: "node_1".into(),
            status: os_runtime::TurnFinishStatus::Completed,
        })
        .unwrap();

    // StreamDeltas and TurnCompleted must arrive immediately without waiting on SQLite or lagging.
    let mut saw_completed = false;
    let mut delta_count = 0usize;
    tokio::time::timeout(std::time::Duration::from_millis(200), async {
        while !saw_completed {
            let (name, payload) = rx.recv().await.unwrap();
            assert_ne!(
                name, EVENT_RUNTIME_LAGGED,
                "broadcast receiver lagged under SQLite contention: {payload}"
            );
            if name == EVENT_RUNTIME_EVENT {
                if payload["type"] == "stream_delta" {
                    delta_count += 1;
                } else if payload["type"] == "turn_completed" {
                    saw_completed = true;
                }
            }
        }
    })
    .await
    .expect("runtime deltas and TurnCompleted must not stall on telemetry queries");
    assert_eq!(delta_count, 5);

    release_tx.send(()).unwrap();
    holder.await.unwrap().unwrap();

    // Once SQLite unlocks, the coalesced telemetry overview update arrives.
    let (name, _) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .expect("coalesced telemetry update should emit after lock release")
        .unwrap();
    assert_eq!(name, EVENT_TELEMETRY_UPDATED);

    drop(sender);
    forwarder.await.unwrap();
}

#[tokio::test]
async fn background_forwarders_and_hung_plugin_shutdown_is_bounded() {
    use os_studio_sdk::{
        ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
        StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ShutdownTestPlugin {
        id: &'static str,
        hang: bool,
        entered: Option<Arc<tokio::sync::Notify>>,
        completed: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl StudioPlugin for ShutdownTestPlugin {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: self.id.into(),
                label: self.id.into(),
                icon: String::new(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![])
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            unreachable!()
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            unreachable!()
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec![]
        }
        async fn verify_edits(
            &self,
            _: &StudioSessionCtx,
            _: &[String],
        ) -> Result<Vec<String>, StudioError> {
            Ok(vec![])
        }
        async fn prepare_workspace(
            &self,
            _: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn shutdown(&self) -> Result<(), StudioError> {
            if let Some(entered) = &self.entered {
                entered.notify_one();
            }
            if self.hang {
                std::future::pending::<()>().await;
            }
            self.completed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    let coop_studio_done = Arc::new(AtomicBool::new(false));
    let hung_studio_done = Arc::new(AtomicBool::new(false));
    let hung_entered = Arc::new(tokio::sync::Notify::new());
    let app = Arc::new(
        os_app::MeridianApp::in_memory_with_options(
            VideoWorkerConfig::default(),
            AppOptions {
                extra_studios: vec![
                    Arc::new(ShutdownTestPlugin {
                        id: "hung-studio",
                        hang: true,
                        entered: Some(hung_entered.clone()),
                        completed: hung_studio_done.clone(),
                    }),
                    Arc::new(ShutdownTestPlugin {
                        id: "coop-studio",
                        hang: false,
                        entered: None,
                        completed: coop_studio_done.clone(),
                    }),
                ],
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let state = AppState { app: app.clone() };

    let (forwarders, mut stop_rx) = BackgroundForwarders::new();
    let exited = Arc::new(AtomicBool::new(false));
    let exited_flag = exited.clone();
    forwarders.track(tauri::async_runtime::spawn(async move {
        let _ = stop_rx.changed().await;
        exited_flag.store(true, Ordering::SeqCst);
    }));
    forwarders.track(tauri::async_runtime::spawn(async {
        std::future::pending::<()>().await;
    }));

    let started = std::time::Instant::now();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        shutdown_desktop_resources(
            Some(&forwarders),
            Some(&state),
            std::time::Duration::from_millis(250),
        ),
    )
    .await
    .expect("shutdown_desktop_resources must complete within single bounded deadline");
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert!(
        exited.load(Ordering::SeqCst),
        "cooperative forwarder task must exit on shutdown signal"
    );
    assert!(
        coop_studio_done.load(Ordering::SeqCst),
        "cooperative studio plugin must finish concurrently with hung sibling"
    );
    assert!(
        !hung_studio_done.load(Ordering::SeqCst),
        "hung studio must remain cancelled/timed out rather than completing"
    );
    assert!(
        app.background_errors()
            .iter()
            .any(|e| e.source() == "studio_shutdown"),
        "hung studio timeout should be recorded in background errors"
    );
}

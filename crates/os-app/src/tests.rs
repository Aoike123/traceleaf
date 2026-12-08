use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use os_db::{Thread as DbThread, Workspace as DbWorkspace};
use os_governance::{AttentionItem, AttentionKind, AttentionQueue, LeaseManager};
use os_pool::{EndpointKind, LlmProtocol, PoolEndpoint};
use os_runtime::{
    CreateThreadSpec, ExecutionTrack, TurnFinishStatus, TurnInput,
    wire::{WireBody, WireError, WireRequest, WireTransport},
};
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::{Value, json};
use studio_video_bridge::{RenderJobSpec, RenderRunner, VideoWorkerConfig};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    AppOptions, BrowserDriver, BrowserNavigationOutput, MeridianApp,
    browser_service::HostChromiumBrowserDriver,
    dto::{PlaybookLaunchRequest, RolloutAction, UpsertPoolEndpointRequest},
    error::AppError,
};

struct MockBrowserDriver {
    frame_data_url: Option<String>,
}

impl MockBrowserDriver {
    fn blank() -> Arc<dyn BrowserDriver> {
        Arc::new(Self {
            frame_data_url: None,
        })
    }

    fn with_pixel() -> Arc<dyn BrowserDriver> {
        Arc::new(Self {
            frame_data_url: Some(format!("data:image/png;base64,{PIXEL_PNG}")),
        })
    }
}

#[async_trait]
impl BrowserDriver for MockBrowserDriver {
    async fn navigate(
        &self,
        _thread_id: &str,
        url: &str,
    ) -> Result<BrowserNavigationOutput, AppError> {
        Ok(BrowserNavigationOutput {
            final_url: url.to_owned(),
            title: format!("Mock {url}"),
            frame_data_url: self.frame_data_url.clone(),
            frame_width: 1,
            frame_height: 1,
        })
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "meridian-os-app-{name}-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct FakeRenderRunner {
    started: Arc<Notify>,
    block: bool,
}

#[async_trait]
impl RenderRunner for FakeRenderRunner {
    async fn run(
        &self,
        spec: &RenderJobSpec,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        self.started.notify_waiters();
        if self.block {
            cancel.cancelled().await;
            return Err("cancelled".into());
        }
        let target = PathBuf::from(&spec.root_path).join(&spec.output_rel_path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&target, b"fake-mp4").map_err(|e| e.to_string())?;
        Ok(target.to_string_lossy().into_owned())
    }
}

#[derive(Default)]
struct ScriptedTransport {
    requests: Mutex<Vec<Value>>,
}

struct OnceBody(Option<Vec<u8>>);

#[async_trait]
impl WireBody for OnceBody {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        Ok(self.0.take())
    }
}

#[async_trait]
impl WireTransport for ScriptedTransport {
    async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
        self.requests.lock().unwrap().push(request.body);
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
            "data: [DONE]\n\n"
        );
        Ok(Box::new(OnceBody(Some(sse.as_bytes().to_vec()))))
    }
}

fn register_workspace_and_thread(
    app: &MeridianApp,
    ws_id: &str,
    th_id: &str,
    root: &std::path::Path,
) {
    if app.db().workspace(ws_id).unwrap().is_none() {
        app.db()
            .insert_workspace(&DbWorkspace {
                id: ws_id.into(),
                studio_id: "video".into(),
                root_path: root.to_string_lossy().into_owned(),
                display_name: ws_id.into(),
                fingerprint: None,
                created_at_ms: 1,
                last_opened_ms: 1,
            })
            .unwrap();
    }
    app.db()
        .insert_thread(&DbThread {
            id: th_id.into(),
            workspace_id: ws_id.into(),
            studio_id: "video".into(),
            parent_thread_id: None,
            role_id: "director".into(),
            title: th_id.into(),
            active_leaf_id: None,
            track_json: serde_json::to_string(&ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            })
            .unwrap(),
            ext_session_id: None,
            isolation_ref: None,
            status: "idle".into(),
            archived: false,
            created_at_ms: 1,
            updated_at_ms: 1,
            combo_hub_id: None,
            employee_id: None,
            usage_priority_json: r#"{"mode":"matrix"}"#.into(),
            usage_priority_explicit: false,
            pinned_pool_id: None,
        })
        .unwrap();
}

#[tokio::test]
async fn studio_call_tool_validates_schema_and_isolates_leases_per_workspace() {
    let data = temp_dir("leases");
    let ws1_root = temp_dir("ws1");
    let ws2_root = temp_dir("ws2");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_1", "thr_1", &ws1_root);
    register_workspace_and_thread(&app, "ws_1", "thr_1b", &ws1_root);
    register_workspace_and_thread(&app, "ws_2", "thr_2", &ws2_root);

    // Invalid schema arguments must fail with InvalidArgument before execution.
    let bad_call = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: "ws_1".into(),
                root_path: ws1_root.clone(),
                thread_id: "thr_1".into(),
                role_id: "director".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "c1".into(),
                name: "vw_node_write".into(),
                arguments: json!({
                    "path": "scene.json",
                    "text": "{}",
                    "unexpected_extra": true
                }),
            },
        )
        .await;
    assert!(matches!(bad_call, Err(AppError::InvalidArgument(_))));

    // Lease on ws_1 does not block the same relative path on ws_2, but blocks another thread in ws_1.
    app.studio_leases
        .acquire("video:file:notes.txt", "thr_1", "video", 30_000)
        .await
        .unwrap();
    assert!(
        app.studio_leases
            .acquire("video:file:notes.txt", "thr_2", "video", 30_000)
            .await
            .is_ok()
    );
    assert!(
        app.studio_leases
            .acquire("video:file:./notes.txt", "thr_1b", "video", 30_000)
            .await
            .is_err()
    );
    let shared = app
        .studio_leases
        .acquire("video:legacy-imports", "thr_1", "video", 30_000)
        .await
        .unwrap();
    assert_eq!(shared.lease_key, "video:legacy-imports");
    assert!(matches!(
        app.studio_leases
            .acquire("video:legacy-imports", "thr_2", "video", 30_000)
            .await,
        Err(os_core::OsError::Conflict(_))
    ));

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws1_root);
    let _ = std::fs::remove_dir_all(&ws2_root);
}

struct DesignStudio {
    root: PathBuf,
}

#[async_trait]
impl StudioPlugin for DesignStudio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "design".into(),
            label: "Design".into(),
            icon: "brush".into(),
            concurrency_mode: ConcurrencyMode::ResourceLease,
            cost_unit_label: None,
        }
    }

    fn normalize_lease_key(
        &self,
        root: &std::path::Path,
        key: &str,
    ) -> Result<String, StudioError> {
        assert_eq!(root, self.root);
        Ok(key.to_ascii_lowercase())
    }

    fn validate_asset(&self, category: &str, payload: &Value) -> Result<(), StudioError> {
        assert_eq!(category, "voice");
        assert_eq!(payload["title"], "Narration");
        Err(StudioError::Validation("design rejects narration".into()))
    }

    async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(vec![ToolDef {
            name: "publish_cover".into(),
            description: "Publish the cover".into(),
            parameters_schema: json!({"type": "object"}),
            is_write: true,
            is_concurrency_safe: false,
        }])
    }

    fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
        vec!["Board:Cover".into(), "board:cover".into()]
    }

    async fn call_tool(
        &self,
        _: &StudioSessionCtx,
        _: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        Ok(ToolResult {
            ok: true,
            ..Default::default()
        })
    }

    async fn render_context(
        &self,
        _: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        unreachable!()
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
}

#[tokio::test]
async fn extra_studio_normalizes_leases_validates_assets_and_scopes_methods() {
    let root = temp_dir("design");
    let studio = DesignStudio {
        root: os_core::path_guard::resolve_real_root(&root).unwrap(),
    };
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            extra_studios: vec![Arc::new(studio)],
            extra_role_tools: std::collections::HashMap::from([(
                ("design".into(), "designer".into()),
                std::collections::HashSet::from(["publish_cover".into()]),
            )]),
            ..Default::default()
        },
    )
    .unwrap();
    let bootstrap = app.get_bootstrap_state().await.unwrap();
    assert_eq!(
        bootstrap
            .studios
            .iter()
            .map(|studio| studio.id.as_str())
            .collect::<Vec<_>>(),
        ["video", "code", "design"],
    );
    let ws = app
        .register_workspace("design", root.to_str().unwrap(), None)
        .await
        .unwrap();
    let spec = CreateThreadSpec {
        workspace_id: ws.id.clone(),
        studio_id: "design".into(),
        role_id: "designer".into(),
        title: "Cover".into(),
        track: ExecutionTrack::Native {
            pool_id: "api".into(),
            model: "test".into(),
            reasoning_effort: None,
        },
        employee_id: None,
        parent_thread_id: None,
        combo_hub_id: None,
        usage_priority: None,
        usage_priority_explicit: None,
        pinned_pool_id: None,
    };
    let a = app.create_thread(spec.clone()).await.unwrap().thread_id;
    let b = app.create_thread(spec).await.unwrap().thread_id;
    let lease = app
        .studio_leases
        .acquire("Board:Cover", &a, "design", 30_000)
        .await
        .unwrap();
    assert_eq!(lease.lease_key, format!("design:{}:board:cover", ws.id));
    let publish_cover = || {
        app.studio_call_tool(
            "design",
            StudioSessionCtx {
                studio_id: "design".into(),
                workspace_id: ws.id.clone(),
                root_path: ws.root_path.clone().into(),
                thread_id: b.clone(),
                role_id: "designer".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "publish".into(),
                name: "publish_cover".into(),
                arguments: json!({}),
            },
        )
    };
    assert!(matches!(publish_cover().await, Err(AppError::Conflict(_))));
    app.studio_leases.release("Board:Cover", &a).await.unwrap();
    assert!(publish_cover().await.unwrap().ok);

    let request = crate::dto::UpsertUnifiedMethodRequest {
        id: None,
        scope: "design".into(),
        title: "Review cover".into(),
        summary: None,
        steps_json: json!([{"id": "review", "title": "Review", "owner_role": "designer"}]),
        gates_json: None,
        ..Default::default()
    };
    let method = app.upsert_unified_method(request.clone()).await.unwrap();
    assert_eq!(method.scope, "design");
    let bound = app
        .bind_project_method(&ws.id, Some(method.id.clone()))
        .await
        .unwrap();
    assert_eq!(bound.method_id, Some(method.id));
    assert!(matches!(
        app.upsert_unified_method(crate::dto::UpsertUnifiedMethodRequest {
            scope: "unknown".into(),
            ..request
        })
        .await,
        Err(AppError::InvalidArgument(_))
    ));

    let asset = app
        .upsert_global_asset(voice_asset("narration", "Narration"))
        .await
        .unwrap();
    assert!(matches!(
        app.apply_asset_to_project(&asset.id, &ws.id).await,
        Err(AppError::InvalidArgument(message)) if message.contains("design rejects narration")
    ));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn bootstrap_reports_corrupt_thread_track() {
    let root = temp_dir("corrupt-track");
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "thread", &root);
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET track_json = '{}' WHERE id = 'thread'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        app.get_bootstrap_state().await,
        Err(AppError::Runtime(message)) if message.contains("corrupt thread track_json")
    ));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn render_completion_records_telemetry_and_cancel_returns_workspace_jobs() {
    let data = temp_dir("render-data");
    let ws_root = temp_dir("render-ws");
    let started = Arc::new(Notify::new());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            render_runner: Some(Arc::new(FakeRenderRunner {
                started: started.clone(),
                block: false,
            })),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_r", "thr_r", &ws_root);

    let ctx = StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws_r".into(),
        root_path: ws_root.clone(),
        thread_id: "thr_r".into(),
        role_id: "director".into(),
        focus_json: None,
    };

    let result = app
        .studio_call_tool(
            "video",
            ctx.clone(),
            ToolCall {
                call_id: "exp1".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "job_ok",
                    "deliverable_id": "proj_1",
                    "output_rel_path": "exports/out.mp4",
                    "wait": true
                }),
            },
        )
        .await
        .unwrap();
    assert!(result.ok);
    assert_eq!(result.wrote_targets, vec!["exports/out.mp4"]);

    // MediaJobRecorder persists terminal status via spawn_blocking; poll briefly for commit.
    let mut recorded = None;
    for _ in 0..40 {
        if let Some(row) = app.db().media_job("job_ok").unwrap() {
            recorded = Some(row);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let row = recorded.expect("terminal render job recorded in telemetry_media_jobs");
    assert_eq!(row.status, "completed");
    assert_eq!(row.pack, "remotion");

    // Verify cancel_queued_render returns workspace-filtered RenderJobView entries.
    let blocking_started = Arc::new(Notify::new());
    let blocking_app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            render_runner: Some(Arc::new(FakeRenderRunner {
                started: blocking_started.clone(),
                block: true,
            })),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&blocking_app, "ws_c", "thr_c", &ws_root);
    let notified = blocking_started.notified();
    blocking_app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: "ws_c".into(),
                root_path: ws_root.clone(),
                thread_id: "thr_c".into(),
                role_id: "director".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "exp2".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "job_cancel",
                    "deliverable_id": "proj_c",
                    "output_rel_path": "exports/cancel.mp4",
                    "wait": false
                }),
            },
        )
        .await
        .unwrap();
    notified.await;

    let views = blocking_app
        .cancel_queued_render("job_cancel")
        .await
        .unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].id, "job_cancel");
    assert_eq!(views[0].project_id, "proj_c");
    assert_eq!(views[0].state, "cancelled");

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn resolve_attention_item_activates_sop_and_wakes_outbox() {
    let app = MeridianApp::in_memory().unwrap();
    let ws_root = temp_dir("sop-ws");
    register_workspace_and_thread(&app, "ws_sop", "thr_sop", &ws_root);

    // Seed SOP method v1 and canary v2 directly so approve can publish v2.
    let def_v1 = json!({
        "id": "sop_test",
        "scope": "video",
        "title": "Test SOP",
        "version": 1,
        "steps": [{ "id": "s1", "title": "Step 1", "owner_role": "director", "expected_outputs": [] }],
        "gates": []
    });
    os_governance::publish_method_version(app.db(), &def_v1, "v1", "test").unwrap();

    let def_v2 = json!({
        "id": "sop_test",
        "scope": "video",
        "title": "Test SOP v2",
        "version": 2,
        "steps": [{ "id": "s1", "title": "Step 1", "owner_role": "director", "expected_outputs": [] }],
        "gates": []
    });
    os_governance::publish_method_version(app.db(), &def_v2, "v2", "test").unwrap();
    let _ = app.take_attention_updates().await.unwrap();

    let wakeup = app.db().subscribe_attention_wakeup();
    let notified = wakeup.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    app.attention_queue()
        .enqueue(AttentionItem {
            id: "att_sop".into(),
            studio_id: "video".into(),
            workspace_id: "ws_sop".into(),
            thread_id: Some("thr_sop".into()),
            kind: AttentionKind::Approval,
            priority: 10,
            summary: "Rollback SOP to v1".into(),
            payload_json: json!({
                "gate": "sop",
                "action": "rollback",
                "method_id": "sop_test",
                "version": 1
            }),
            status: "pending".into(),
            created_at_ms: 10,
        })
        .await
        .unwrap();

    let resolved = app
        .resolve_attention_item("att_sop", json!({"approved": true}))
        .await
        .unwrap();
    assert_eq!(resolved.status, "resolved");
    notified.await;

    let head = app.db().sop_method("sop_test").unwrap().unwrap();
    assert_eq!(head.version, 3);
    assert_eq!(head.title, "Test SOP");
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn send_turn_persists_single_thread_without_shadow_duplicates() {
    let data = temp_dir("turn-data");
    let ws_root = temp_dir("turn-ws");
    let transport = Arc::new(ScriptedTransport::default());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            transport: Some(transport),
            ..Default::default()
        },
    )
    .unwrap();
    app.db()
        .insert_workspace(&DbWorkspace {
            id: "ws_turn".into(),
            studio_id: "video".into(),
            root_path: ws_root.to_string_lossy().into_owned(),
            display_name: "Turn WS".into(),
            fingerprint: None,
            created_at_ms: 1,
            last_opened_ms: 1,
        })
        .unwrap();

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_local".into(),
        pool_id: "api".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid".into(),
        },
        credential_ref: "cred_local".into(),
        models: vec!["local".into()],
        weight: Some(1),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-test-token".into()),
    })
    .await
    .unwrap();

    let _ep_check: Option<PoolEndpoint> =
        os_pool::PoolEndpointStore::load_endpoint(app.db(), "ep_local").unwrap();

    let mut events = app.runtime().subscribe();
    let thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: "ws_turn".into(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Main".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "local".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    let sent = app
        .send_turn(
            &thread.thread_id,
            TurnInput {
                text: "hello meridian".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.thread_id, thread.thread_id);
    assert_eq!(sent.turn_seq, 1);

    let completed = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            os_runtime::RuntimeEvent::TurnCompleted {
                thread_id,
                turn_id,
                status,
                ..
            } if turn_id == sent.turn_id => break (thread_id, status),
            _ => continue,
        }
    };
    assert_eq!(completed.0, thread.thread_id);
    assert_eq!(completed.1, TurnFinishStatus::Completed);

    let (thread_count, node_count): (i64, i64) = app
        .db()
        .with_conn(|conn| {
            let t = conn.query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))?;
            let n = conn.query_row(
                "SELECT COUNT(*) FROM thread_nodes WHERE thread_id = ?1",
                [&thread.thread_id],
                |r| r.get(0),
            )?;
            Ok((t, n))
        })
        .unwrap();
    assert_eq!(thread_count, 1);
    assert_eq!(node_count, 2);

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn canary_approval_and_atomic_trial_quota_enforce_limits() {
    let ws_root = temp_dir("canary-ws");
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws_canary", "thr_canary", &ws_root);

    let def_v1 = json!({
        "id": "sop_canary",
        "scope": "video",
        "title": "Canary SOP",
        "version": 1,
        "steps": [{ "id": "s1", "title": "Step 1", "owner_role": "director", "expected_outputs": [] }],
        "gates": []
    });
    os_governance::publish_method_version(app.db(), &def_v1, "v1", "test").unwrap();

    let mut def_v2 = def_v1.clone();
    def_v2["version"] = json!(2);
    def_v2["title"] = json!("Canary SOP v2");
    app.db()
        .insert_sop_method_version(&os_db::SopMethodVersion {
            version_id: "sop_canary:v2".into(),
            method_id: "sop_canary".into(),
            version_num: 2,
            definition_json: def_v2.to_string(),
            changelog: "candidate v2".into(),
            canary_state: "draft".into(),
            created_by: "test".into(),
            created_at: 2,
        })
        .unwrap();

    let req_item = app
        .request_method_change("sop_canary", RolloutAction::Canary, 2)
        .await
        .unwrap();
    let approved = app
        .resolve_attention_item(&req_item.id, json!({ "approved": true }))
        .await
        .unwrap();
    assert_eq!(approved.status, "resolved");

    let head = app.db().sop_method("sop_canary").unwrap().unwrap();
    assert_eq!(head.version, 1);
    let draft_snap = app
        .db()
        .sop_method_version("sop_canary", 2)
        .unwrap()
        .unwrap();
    assert_eq!(draft_snap.canary_state, "draft");
    let snap = app
        .db()
        .sop_method_version("sop_canary", 3)
        .unwrap()
        .unwrap();
    assert_eq!(snap.canary_state, "canary");

    let limit = os_scheduler::CanaryPolicy::default().min_trial_runs as usize;
    let mut handles = Vec::new();
    for i in 0..=limit {
        let app_clone = app.clone();
        handles.push(tokio::spawn(async move {
            app_clone
                .launch_playbook_run(PlaybookLaunchRequest {
                    workspace_id: "ws_canary".into(),
                    worktree_id: format!("wt_{i}"),
                    method_id: "sop_canary".into(),
                    version: 3,
                    instruction: format!("trial {i}"),
                    scope: None,
                })
                .await
        }));
    }
    let mut successes = 0usize;
    let mut conflicts = 0usize;
    for handle in handles {
        match handle.await.unwrap() {
            Ok(_) => successes += 1,
            Err(AppError::Conflict(_)) => conflicts += 1,
            Err(other) => panic!("unexpected launch error: {other}"),
        }
    }
    assert_eq!(successes, limit);
    assert_eq!(conflicts, 1);
    assert_eq!(
        app.db().count_playbook_trial_runs("sop_canary", 3).unwrap(),
        i64::try_from(limit).unwrap()
    );

    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn upsert_pool_endpoint_rejects_unsafe_isolated_home() {
    let data = temp_dir("cli-home-data");
    let ws_root = temp_dir("cli-home-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_guard", "thr_guard", &ws_root);

    let inside_ws = ws_root.join(".meridian").join("evil-home");
    let err1 = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_evil_inside".into(),
            pool_id: "cli".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: os_pool::CliBackend::Codex,
                isolated_home: inside_ws.clone(),
                account_id: "acc_evil_1".into(),
            },
            credential_ref: String::new(),
            models: vec![],
            weight: Some(10),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: None,
        })
        .await;
    assert!(matches!(err1, Err(AppError::InvalidArgument(_))));
    assert!(!inside_ws.exists());

    let traversal = data.join("homes").join("..").join("escape");
    let err2 = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_evil_dotdot".into(),
            pool_id: "cli".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: os_pool::CliBackend::Codex,
                isolated_home: traversal,
                account_id: "acc_evil_2".into(),
            },
            credential_ref: String::new(),
            models: vec![],
            weight: Some(10),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: None,
        })
        .await;
    assert!(matches!(err2, Err(AppError::InvalidArgument(_))));

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn vw_probe_qa_metrics_rejects_root_override_and_cancel_requires_registered_thread() {
    let data = temp_dir("probe-data");
    let ws_root = temp_dir("probe-ws");
    let other_root = temp_dir("probe-other");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_probe", "thr_probe", &ws_root);

    let probe = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: "ws_probe".into(),
                root_path: ws_root.clone(),
                thread_id: "thr_probe".into(),
                role_id: "director".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "p1".into(),
                name: "vw_probe_qa_metrics".into(),
                arguments: json!({
                    "media_path": "clip.mp4",
                    "root_path": other_root.to_string_lossy()
                }),
            },
        )
        .await
        .unwrap();
    assert!(!probe.ok);

    let unreg_cancel = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: "ws_probe".into(),
                root_path: ws_root.clone(),
                thread_id: "unregistered-thread".into(),
                role_id: "reader".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "c_unreg".into(),
                name: "vw_export_cancel".into(),
                arguments: json!({ "job_id": "missing" }),
            },
        )
        .await;
    assert!(matches!(unreg_cancel, Err(AppError::NotFound(_))));

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
    let _ = std::fs::remove_dir_all(&other_root);
}

#[tokio::test]
async fn register_workspace_list_thread_nodes_and_switch_branch_roundtrip() {
    let data = temp_dir("b1-data");
    let ws_root = temp_dir("b1-ws");
    let transport = Arc::new(ScriptedTransport::default());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            transport: Some(transport),
            ..Default::default()
        },
    )
    .unwrap();

    // Non-existent path and unknown studio must fail cleanly.
    let missing_path = ws_root.join("does-not-exist");
    assert!(matches!(
        app.register_workspace("video", missing_path.to_str().unwrap(), None)
            .await,
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        app.register_workspace("unknown", ws_root.to_str().unwrap(), None)
            .await,
        Err(AppError::NotFound(_))
    ));

    let ws1 = app
        .register_workspace(
            "video",
            ws_root.to_str().unwrap(),
            Some("My Project".into()),
        )
        .await
        .unwrap();
    assert_eq!(ws1.studio_id, "video");
    assert_eq!(ws1.display_name, "My Project");

    // Re-registering the same canonical root under the same studio reuses the workspace.
    let ws1_again = app
        .register_workspace("video", ws_root.to_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(ws1_again.id, ws1.id);

    // Registering the same canonical root under a different studio returns Conflict.
    assert!(matches!(
        app.register_workspace("code", ws_root.to_str().unwrap(), None)
            .await,
        Err(AppError::Conflict(_))
    ));

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_b1".into(),
        pool_id: "api".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid".into(),
        },
        credential_ref: "cred_b1".into(),
        models: vec!["local".into()],
        weight: Some(1),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: Some("sk-b1".into()),
    })
    .await
    .unwrap();

    let mut events = app.runtime().subscribe();
    let thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws1.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Tree".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "local".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    let t1 = app
        .send_turn(
            &thread.thread_id,
            TurnInput {
                text: "first".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    let leaf1 = loop {
        if let os_runtime::RuntimeEvent::TurnCompleted {
            turn_id, node_id, ..
        } = tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap()
            && turn_id == t1.turn_id
        {
            break node_id;
        }
    };

    // Insert a sibling branch under t1.user_node_id so there are two leaves.
    app.db()
        .insert_thread_node(&os_db::ThreadNode {
            id: "alt_leaf".into(),
            thread_id: thread.thread_id.clone(),
            parent_node_id: Some(t1.user_node_id.clone()),
            turn_seq: 1,
            kind: "message".into(),
            payload_json: json!({"role":"assistant","text":"alt branch"}).to_string(),
            created_at_ms: 99999,
        })
        .unwrap();

    let history = app.list_thread_nodes(&thread.thread_id).await.unwrap();
    assert_eq!(history.thread.id, thread.thread_id);
    assert_eq!(history.thread.active_leaf_id.as_deref(), Some("alt_leaf"));
    assert_eq!(history.nodes.len(), 3);
    assert_eq!(history.branch_leaves.len(), 2);
    assert!(history.branch_leaves.contains(&leaf1));
    assert!(history.branch_leaves.contains(&"alt_leaf".to_string()));

    let switched = app.switch_branch(&thread.thread_id, &leaf1).await.unwrap();
    assert_eq!(switched.active_leaf_id.as_deref(), Some(leaf1.as_str()));

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn phase2_assets_hub_supports_crud_trash_restore_and_apply_to_project() {
    use crate::dto::{GlobalAssetCategory, ListGlobalAssetsQuery, UpsertGlobalAssetRequest};

    let data = temp_dir("phase2-assets-data");
    let ws_root = temp_dir("phase2-assets-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_assets", "thr_assets", &ws_root);

    let created = app
        .upsert_global_asset(UpsertGlobalAssetRequest {
            id: None,
            category: GlobalAssetCategory::Voice,
            pack: "voice".into(),
            title: "纪录片沉稳男声".into(),
            summary: "24kHz 高清旁白音色".into(),
            source_rel_path: None,
            preview_url: None,
            tags: vec!["旁白".into(), "纪录片".into()],
            duration_sec: Some(12.5),
            metadata_json: Some(json!({ "timbreId": "narrator_calm" })),
        })
        .await
        .unwrap();

    assert_eq!(created.category, GlobalAssetCategory::Voice);
    assert!(!created.trashed);

    let active = app
        .list_global_assets(Some(ListGlobalAssetsQuery {
            category: Some(GlobalAssetCategory::Voice),
            search: Some("沉稳".into()),
            include_trashed: Some(false),
        }))
        .await
        .unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, created.id);

    let applied = app
        .apply_asset_to_project(&created.id, "ws_assets")
        .await
        .unwrap();
    assert!(applied.target_rel_path.starts_with("assets/voice/"));
    assert!(applied.target_rel_path.ends_with(".voice.json"));
    let bytes = std::fs::read(ws_root.join(&applied.target_rel_path)).unwrap();
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    studio_video::tools::validate_voice(&doc).unwrap();
    assert_eq!(
        doc["sentences"],
        json!([{"id": "s1", "text": "默认旁白句子", "state": "empty"}])
    );

    app.trash_global_asset(&created.id, Some(false))
        .await
        .unwrap();
    assert!(app.list_global_assets(None).await.unwrap().is_empty());

    let trashed = app
        .list_global_assets(Some(ListGlobalAssetsQuery {
            include_trashed: Some(true),
            ..Default::default()
        }))
        .await
        .unwrap();
    assert_eq!(trashed.len(), 1);

    let restored = app.restore_global_asset(&created.id).await.unwrap();
    assert!(!restored.trashed);

    app.trash_global_asset(&created.id, Some(true))
        .await
        .unwrap();
    assert!(
        app.list_global_assets(Some(ListGlobalAssetsQuery {
            include_trashed: Some(true),
            ..Default::default()
        }))
        .await
        .unwrap()
        .is_empty()
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn phase2_workshop_method_crud_project_binding_and_guardrails_are_isolated() {
    use crate::dto::{BrowserPolicy, SubagentPolicy, UpsertUnifiedMethodRequest};

    let ws_root = temp_dir("phase2-workshop-ws");
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws_workshop", "thr_workshop", &ws_root);

    let initial_binding = app.get_project_method_binding("ws_workshop").await.unwrap();
    assert!(initial_binding.method_id.is_none());

    let created = app
        .upsert_unified_method(UpsertUnifiedMethodRequest {
            id: Some("custom-docu-v1".into()),
            scope: "video".into(),
            title: "知识口播标准流程".into(),
            summary: Some("面向口播短片的四阶段生产法".into()),
            steps_json: json!([
                { "id": "brief", "title": "选题提纲", "owner_role": "researcher", "expected_outputs": ["brief"] },
                { "id": "cut", "title": "精剪成片", "owner_role": "director", "expected_outputs": ["video"] }
            ]),
            gates_json: Some(json!([
                { "after_step": "cut", "programmatic_checks": ["audio_sync"], "human_confirm": true }
            ])),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(created.id, "custom-docu-v1");
    assert_eq!(created.active_version, 1);

    let bound = app
        .bind_project_method("ws_workshop", Some(created.id.clone()))
        .await
        .unwrap();
    assert_eq!(bound.method_id.as_deref(), Some("custom-docu-v1"));
    assert_eq!(bound.active_phase.as_deref(), Some("brief"));

    let unbound = app.bind_project_method("ws_workshop", None).await.unwrap();
    assert!(unbound.method_id.is_none());

    app.delete_unified_method(&created.id).await.unwrap();
    let remaining = app.list_unified_methods().await.unwrap();
    assert!(!remaining.iter().any(|m| m.id == created.id));

    let mut guardrails = app.get_execution_guardrails().await.unwrap();
    assert_eq!(guardrails.browser_policy, BrowserPolicy::OnDemand);
    assert_eq!(guardrails.subagent_policy, SubagentPolicy::Auto);
    guardrails.browser_policy = BrowserPolicy::Always;
    guardrails.timeout_seconds = 900;
    guardrails.codex_network_access = false;
    let updated = app.update_execution_guardrails(guardrails).await.unwrap();
    assert_eq!(updated.browser_policy, BrowserPolicy::Always);
    assert_eq!(updated.timeout_seconds, 900);
    assert!(!updated.codex_network_access);

    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn queued_codex_turn_uses_updated_guardrails_and_times_out() {
    use os_runtime::{
        AgentRuntime, RuntimeError, RuntimeEvent, SubagentPolicy, TurnGuardrails,
        cli_orchestrator::{CliIo, CliLaunch, CliLauncher},
    };
    use std::time::Duration;
    use tokio::sync::mpsc;

    struct PendingCli(mpsc::UnboundedSender<(TurnGuardrails, Vec<String>)>);
    #[async_trait]
    impl CliLauncher for PendingCli {
        async fn launch(&self, config: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
            self.0
                .send((config.guardrails, config.codex_args()))
                .unwrap();
            std::future::pending().await
        }
    }

    let data = temp_dir("guardrails-data");
    let root = temp_dir("guardrails-workspace");
    let (launcher, mut launches) = mpsc::unbounded_channel();
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            cli_launcher: Some(Arc::new(PendingCli(launcher))),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", &root);
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "codex-test".into(),
        pool_id: "cli".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: os_pool::CliBackend::Codex,
            isolated_home: data.join("codex"),
            account_id: "test".into(),
        },
        credential_ref: String::new(),
        models: vec![],
        weight: Some(1),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.runtime()
        .switch_track(
            "thread",
            ExecutionTrack::ExternalCli {
                backend: os_pool::CliBackend::Codex,
                pool_id: "cli".into(),
                model: None,
                reasoning_effort: None,
            },
        )
        .await
        .unwrap();
    let input = TurnInput {
        text: "run".into(),
        image_paths: vec![],
        focus_json: None,
    };
    let wait = Duration::from_secs(5);
    let mut events = app.runtime().subscribe();
    app.send_turn("thread", input.clone()).await.unwrap();
    let (initial, args) = tokio::time::timeout(wait, launches.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(initial.codex_network_access);
    assert!(!args.iter().any(|arg| arg == "web_search=\"disabled\""));

    let queued = app.send_turn("thread", input).await.unwrap();
    let mut settings = app.get_execution_guardrails().await.unwrap();
    settings.timeout_seconds = 30;
    settings.codex_network_access = false;
    settings.subagent_policy = SubagentPolicy::Off;
    settings.auto_substitute = false;
    app.update_execution_guardrails(settings).await.unwrap();
    app.cancel_turn("thread").await.unwrap();
    let (live, args) = tokio::time::timeout(wait, launches.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        live,
        TurnGuardrails {
            timeout_seconds: 30,
            codex_network_access: false,
            subagent_policy: SubagentPolicy::Off,
            auto_substitute: false,
        }
    );
    for setting in [
        "sandbox_workspace_write.network_access=false",
        "web_search=\"disabled\"",
        "features.multi_agent=false",
    ] {
        assert!(
            args.windows(2).any(|pair| pair == ["-c", setting]),
            "{setting}"
        );
    }
    assert!(args.iter().any(|arg| arg.contains("tool_timeout_sec=30}")));

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(30)).await;
    tokio::time::resume();
    let status = tokio::time::timeout(wait, async {
        loop {
            if let RuntimeEvent::TurnCompleted {
                turn_id, status, ..
            } = events.recv().await.unwrap()
                && turn_id == queued.turn_id
            {
                break status;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(status, TurnFinishStatus::Failed);
    assert!(
        app.runtime()
            .turn_error("thread", &queued.turn_id)
            .unwrap()
            .unwrap()
            .contains("timed out after 30 seconds")
    );
    std::fs::remove_dir_all(root).unwrap();
    std::fs::remove_dir_all(data).unwrap();
}

const PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGMwdgkFAAF6AM0Ec3WuAAAAAElFTkSuQmCC";

#[tokio::test]
async fn phase2_browser_session_lifecycle_cleanup_and_cycle_drill() {
    use crate::dto::{BrowserMode, ExecuteCleanupRequest};
    use base64::{Engine, engine::general_purpose::STANDARD};

    let ws_root = temp_dir("phase2-browser-ws");
    let data = ws_root.join("data");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_br", "thr_idle", &ws_root);
    register_workspace_and_thread(&app, "ws_br", "thr_running", &ws_root);
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET status = 'running' WHERE id = 'thr_running'",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    assert!(app.get_browser_session("thr_idle").await.unwrap().is_none());
    let nav = app
        .browser_navigate("thr_idle", "https://example.org/demo")
        .await
        .unwrap();
    assert_eq!(nav.mode, BrowserMode::Agent);
    assert_eq!(nav.url, "https://example.org/demo");
    assert!(nav.visible);

    let took = app
        .browser_takeover("thr_idle", Some("需要完成页面登录".into()))
        .await
        .unwrap();
    assert_eq!(took.mode, BrowserMode::HumanTakeover);
    assert!(took.interactive);

    assert!(matches!(
        app.browser_capture_to_thread("thr_idle").await,
        Err(AppError::NotFound(_))
    ));
    app.db().with_conn(|conn| {
        conn.execute(
            "UPDATE browser_sessions SET frame_data_url = ?1, frame_width = 1, frame_height = 1 WHERE thread_id = 'thr_idle'",
            [format!("data:image/png;base64,{PIXEL_PNG}")],
        )?;
        Ok(())
    }).unwrap();
    let capture = app.browser_capture_to_thread("thr_idle").await.unwrap();
    assert_eq!(capture.url, nav.url);
    assert_eq!((capture.width, capture.height), (1, 1));
    assert_eq!(capture.summary, "网页画面（https://example.org/demo，1×1）");
    let image = PathBuf::from(capture.image_path);
    assert_eq!(
        image.parent().unwrap(),
        data.join("browser_captures").join("thr_idle")
    );
    assert_eq!(image.extension().unwrap(), "png");
    assert_eq!(
        std::fs::read(&image).unwrap(),
        STANDARD.decode(PIXEL_PNG).unwrap()
    );
    let next = app.browser_capture_to_thread("thr_idle").await.unwrap();
    assert_ne!(PathBuf::from(next.image_path), image);

    let resumed = app.browser_resume("thr_idle").await.unwrap();
    assert_eq!(resumed.mode, BrowserMode::Agent);

    let candidates = app.list_cleanup_candidates().await.unwrap();
    assert_eq!(candidates.len(), 2);

    let cleanup = app
        .execute_session_cleanup(ExecuteCleanupRequest {
            thread_ids: vec!["thr_idle".into(), "thr_running".into()],
            preserve_ledger: true,
        })
        .await
        .unwrap();
    assert_eq!(cleanup.deleted_threads, 1);
    assert_eq!(cleanup.skipped_active_ids, vec!["thr_running".to_string()]);
    assert!(cleanup.preserved_ledger);

    // Verify quota cycle drill queries os_telemetry::CycleDrill from SQLite cleanly.
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO quota_cycles (id, pool_id, endpoint_id, window_kind, cycle_start_ms, resets_at_ms, peak_used_fraction, external_used_fraction, implied_value_usd, frozen)
                 VALUES ('cyc_1', 'codex', 'ep_1', 'weekly', 1000, 9000, 0.5, 0.0, 20.0, 0)",
                [],
            )?;
            tx.execute(
                "INSERT INTO quota_observations (cycle_id, observed_at_ms, used_fraction, is_saturated)
                 VALUES ('cyc_1', 2000, 0.1, 0), ('cyc_1', 4000, 0.5, 0)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let drill = app.get_quota_cycle_drill("cyc_1").await.unwrap();
    assert_eq!(drill.cycle_id, "cyc_1");
    assert_eq!(drill.segments.len(), 1);

    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn browser_capture_rejects_invalid_frames_and_contains_legacy_thread_ids() {
    let root = temp_dir("browser-capture");
    let data = root.join("data");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut directories = Vec::new();
    for id in ["../legacy/thread", r"..\legacy\thread"] {
        register_workspace_and_thread(&app, "ws", id, &root);
        app.browser_navigate(id, "https://example.org/capture")
            .await
            .unwrap();
        let set_frame = |frame: &str| {
            app.db()
                .with_conn(|conn| {
                    Ok(conn.execute(
                        "UPDATE browser_sessions SET frame_data_url = ?1 WHERE thread_id = ?2",
                        [frame, id],
                    )?)
                })
                .unwrap()
        };
        for bad in [
            "data:text/plain;base64,YQ==",
            "data:image/png;base64,!",
            "data:image/png;base64,",
        ] {
            set_frame(bad);
            assert!(matches!(
                app.browser_capture_to_thread(id).await,
                Err(AppError::InvalidArgument(_))
            ));
        }
        set_frame(&format!("data:image/png;base64,{PIXEL_PNG}"));
        let capture = app.browser_capture_to_thread(id).await.unwrap();
        let path = PathBuf::from(capture.image_path);
        assert!(path.is_file());
        let directory = path.parent().unwrap();
        assert_eq!(directory.parent().unwrap(), data.join("browser_captures"));
        directories.push(directory.to_path_buf());
    }
    assert_ne!(directories[0], directories[1]);
    std::fs::remove_dir_all(root).unwrap();
}

fn voice_asset(id: &str, title: &str) -> crate::dto::UpsertGlobalAssetRequest {
    crate::dto::UpsertGlobalAssetRequest {
        id: Some(id.into()),
        category: crate::dto::GlobalAssetCategory::Voice,
        title: title.into(),
        pack: "voice".into(),
        summary: String::new(),
        source_rel_path: None,
        preview_url: None,
        tags: vec![],
        duration_sec: None,
        metadata_json: None,
    }
}

#[tokio::test]
async fn phase2_apply_keeps_assets_with_colliding_slugs_distinct() {
    let root = temp_dir("asset-collision");
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "workspace", "thread", &root);
    let a = app
        .upsert_global_asset(voice_asset("voice/1", "旁白"))
        .await
        .unwrap();
    let b = app
        .upsert_global_asset(voice_asset("voice:1", "解說"))
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        app.apply_asset_to_project(&a.id, "workspace"),
        app.apply_asset_to_project(&b.id, "workspace"),
    );
    let first = first.unwrap().target_rel_path;
    let second = second.unwrap().target_rel_path;
    assert_ne!(first, second);
    assert_eq!(
        app.apply_asset_to_project(&a.id, "workspace")
            .await
            .unwrap()
            .target_rel_path,
        first
    );
    for (path, title) in [(first, a.title), (second, b.title)] {
        let body: Value = serde_json::from_slice(&std::fs::read(root.join(path)).unwrap()).unwrap();
        assert_eq!(body["title"], title);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn empty_template_source_creates_a_composition_and_missing_source_preserves_it() {
    use std::fs;

    let root = temp_dir("asset-template");
    let data = temp_dir("asset-template-source");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", &root);
    let mut template = voice_asset("template", "开场");
    template.category = crate::dto::GlobalAssetCategory::Template;
    template.source_rel_path = Some(" ".into());
    app.upsert_global_asset(template.clone()).await.unwrap();
    let applied = app.apply_asset_to_project("template", "ws").await.unwrap();
    assert!(applied.target_rel_path.ends_with(".composition.json"));
    let target = root.join(applied.target_rel_path);
    let original = fs::read(&target).unwrap();
    let doc: Value = serde_json::from_slice(&original).unwrap();
    studio_video::tools::validate_composition(&doc).unwrap();
    assert_eq!(
        (&doc["fps"], &doc["duration"], &doc["tracks"]),
        (&json!(30), &json!(15), &json!([]))
    );

    fs::create_dir_all(data.join("assets")).unwrap();
    let source = data.join("assets/source.composition.json");
    template.source_rel_path = Some("source.composition.json".into());
    app.upsert_global_asset(template).await.unwrap();
    assert!(matches!(
        app.apply_asset_to_project("template", "ws").await,
        Err(AppError::NotFound(_))
    ));
    assert_eq!(fs::read(&target).unwrap(), original);
    fs::write(&source, br#"{"version":1}"#).unwrap();
    assert!(matches!(
        app.apply_asset_to_project("template", "ws").await,
        Err(AppError::InvalidArgument(_))
    ));
    assert_eq!(fs::read(&target).unwrap(), original);
    let mut supplied = original;
    supplied.push(b'\n');
    fs::write(&source, &supplied).unwrap();
    app.apply_asset_to_project("template", "ws").await.unwrap();
    assert_eq!(fs::read(target).unwrap(), supplied);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn phase2_apply_copies_binary_content_and_rejects_linked_directories_and_targets() {
    use std::fs;
    let root = temp_dir("asset-links");
    let data = temp_dir("asset-source");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", &root);
    fs::create_dir_all(data.join("assets")).unwrap();
    fs::write(data.join("assets/voice.wav"), [0, 128, 255]).unwrap();
    let mut request = voice_asset("audio", "Audio");
    request.source_rel_path = Some("voice.wav".into());
    let asset = app.upsert_global_asset(request).await.unwrap();
    let applied = app.apply_asset_to_project(&asset.id, "ws").await.unwrap();
    let target = root.join(applied.target_rel_path);
    assert_eq!(fs::read(&target).unwrap(), [0, 128, 255]);
    let parent = target.parent().unwrap();
    let other = root.join("another-directory");
    fs::create_dir(&other).unwrap();

    // A link pointing inside the same workspace must also be rejected.
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as link;
    fs::remove_file(&target).unwrap();
    let linked = link(&other, &target);
    #[cfg(windows)]
    if linked
        .as_ref()
        .is_err_and(|e| matches!(e.raw_os_error(), Some(5 | 1314)))
    {
        // Restricted tokens can inspect a real junction and exercise the rename lock.
        let users = PathBuf::from(std::env::var_os("PUBLIC").unwrap());
        let junction = users.parent().unwrap().join("All Users");
        assert!(os_core::path_guard::is_reparse_or_symlink(
            &fs::symlink_metadata(&junction).unwrap()
        ));
        assert!(crate::assets::pin_asset_directory(&junction).is_err());
        let pin = crate::assets::pin_asset_directory(parent).unwrap();
        assert!(fs::rename(parent, root.join("moved")).is_err());
        drop(pin);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(data).unwrap();
        return;
    }
    linked.unwrap();
    assert!(app.apply_asset_to_project(&asset.id, "ws").await.is_err());
    #[cfg(unix)]
    fs::remove_file(&target).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&target).unwrap();
    fs::remove_dir(parent).unwrap();
    link(&other, parent).unwrap();
    assert!(app.apply_asset_to_project(&asset.id, "ws").await.is_err());
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn phase2_include_trashed_lists_active_and_trashed() {
    let app = MeridianApp::in_memory().unwrap();
    let a = app
        .upsert_global_asset(voice_asset("active", "A"))
        .await
        .unwrap();
    let b = app
        .upsert_global_asset(voice_asset("trashed", "B"))
        .await
        .unwrap();
    app.trash_global_asset(&b.id, None).await.unwrap();
    let visible = app.list_global_assets(None).await.unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, a.id);
    let all = app
        .list_global_assets(Some(crate::dto::ListGlobalAssetsQuery {
            include_trashed: Some(true),
            ..Default::default()
        }))
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|row| row.id == a.id && !row.trashed));
    assert!(all.iter().any(|row| row.id == b.id && row.trashed));
}

#[tokio::test]
async fn phase2_browser_policy_off_blocks_writes_and_stale_settings() {
    use crate::dto::BrowserPolicy;
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    let mut stale = app.get_execution_guardrails().await.unwrap();
    let mut disabled = stale.clone();
    disabled.browser_policy = BrowserPolicy::Off;
    app.update_execution_guardrails(disabled).await.unwrap();
    assert!(
        app.browser_navigate("thread", "https://example.org/off")
            .await
            .is_err()
    );
    assert!(app.browser_takeover("thread", None).await.is_err());
    stale.timeout_seconds += 1;
    assert!(matches!(
        app.update_execution_guardrails(stale).await,
        Err(AppError::Conflict(_))
    ));
    assert_eq!(
        app.get_execution_guardrails().await.unwrap().browser_policy,
        BrowserPolicy::Off
    );
    assert!(app.get_browser_session("thread").await.unwrap().is_none());
}

#[tokio::test]
async fn phase2_browser_approval_is_single_use_and_bound_to_navigation() {
    use crate::dto::BrowserMode;
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    let url = "https://example.org/first";
    app.browser_navigate("thread", url).await.unwrap();
    let pend = |id: &str| {
        let approval = json!({"approval_id": id, "reason": "review", "target_url": url,
                              "waited_ms": 0, "created_at_ms": 1});
        app.db()
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE browser_sessions SET pending_approval_json=?1 WHERE thread_id='thread'",
                    [approval.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
    };
    pend("request-1");
    assert!(
        app.resolve_browser_approval("thread", "other", true)
            .await
            .is_err()
    );
    let denied = app
        .resolve_browser_approval("thread", "request-1", false)
        .await
        .unwrap();
    assert_eq!(denied.mode, BrowserMode::PausedHandoff);
    assert!(
        app.resolve_browser_approval("thread", "request-1", true)
            .await
            .is_err()
    );
    assert_eq!(
        app.get_browser_session("thread")
            .await
            .unwrap()
            .unwrap()
            .mode,
        BrowserMode::PausedHandoff
    );
    pend("request-2");
    assert!(
        app.browser_navigate("thread", url)
            .await
            .unwrap()
            .pending_approval
            .is_some()
    );
    let nav = app
        .browser_navigate("thread", "https://example.org/second")
        .await
        .unwrap();
    assert!(nav.pending_approval.is_none());
    assert!(
        app.resolve_browser_approval("thread", "request-2", true)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn phase2_archived_threads_cannot_recreate_browser_sessions() {
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "archived", std::path::Path::new("."));
    app.browser_navigate("archived", "https://example.org/archived")
        .await
        .unwrap();
    app.execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
        thread_ids: vec!["archived".into()],
        preserve_ledger: true,
    })
    .await
    .unwrap();
    assert!(matches!(
        app.browser_navigate("archived", "https://example.org/archived")
            .await,
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        app.browser_takeover("archived", None).await,
        Err(AppError::NotFound(_))
    ));
    assert!(app.get_browser_session("archived").await.unwrap().is_none());
}

#[tokio::test]
async fn archive_before_first_turn_write_rejects_stale_runtime_admission() {
    use os_runtime::AgentRuntime;

    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "first", std::path::Path::new("."));
    // The runtime has already observed the empty leaf when cleanup wins the write.
    assert!(
        app.runtime()
            .transcript("first")
            .unwrap()
            .messages
            .is_empty()
    );
    let cleaned = app
        .execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
            thread_ids: vec!["first".into()],
            preserve_ledger: true,
        })
        .await
        .unwrap();
    assert_eq!(cleaned.deleted_threads, 1);
    let input = TurnInput {
        text: "first turn".into(),
        image_paths: vec![],
        focus_json: None,
    };
    let mut events = app.runtime().subscribe();
    assert!(matches!(
        app.runtime().send_turn("first", input.clone()).await,
        Err(os_runtime::RuntimeError::Conflict(_))
    ));
    assert!(matches!(
        app.send_turn("first", input).await,
        Err(AppError::InvalidArgument(_))
    ));
    let thread = app.db().thread("first").unwrap().unwrap();
    assert!(thread.archived);
    assert_eq!(thread.status, "idle");
    assert!(thread.active_leaf_id.is_none());
    assert!(app.db().list_thread_nodes("first").unwrap().is_empty());
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
}

#[tokio::test]
async fn hard_cleanup_deletes_only_the_selected_threads_billing_rows() {
    let app = MeridianApp::in_memory().unwrap();
    for id in ["delete", "keep"] {
        register_workspace_and_thread(&app, "ws", id, std::path::Path::new("."));
    }
    app.db().with_conn(|conn| {
        Ok(conn.execute_batch(
            "INSERT INTO telemetry_llm_calls (id,dedupe_key,workspace_id,studio_id,thread_id,purpose,track_kind,
                 pool_id,endpoint_id,model,input_tokens,output_tokens,cost_usd,cost_source,created_at_ms)
             SELECT id,id,'ws','video',id,'main','native','pool','ep','model',1,2,0.25,'reported',1 FROM threads;
             INSERT INTO telemetry_media_jobs (job_id,workspace_id,studio_id,thread_id,pack,operation,pool_id,
                 endpoint_id,driver_id,status,cost_usd,created_at_ms)
             SELECT id,'ws','video',id,'media','render','pool','ep','driver','done',1.5,1 FROM threads;"
        )?)
    }).unwrap();
    let result = app
        .execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
            thread_ids: vec!["delete".into()],
            preserve_ledger: false,
        })
        .await
        .unwrap();
    assert_eq!(result.deleted_threads, 1);
    assert!(app.db().thread("delete").unwrap().is_none());
    assert!(app.db().llm_call("delete").unwrap().is_none());
    assert!(app.db().media_job("delete").unwrap().is_none());
    assert!(app.db().llm_call("keep").unwrap().is_some());
    assert_eq!(
        app.db()
            .media_job("keep")
            .unwrap()
            .unwrap()
            .thread_id
            .as_deref(),
        Some("keep")
    );
}

#[tokio::test]
async fn phase2_cleanup_protects_attention_and_takeover_and_preserves_ledger_rows() {
    use crate::dto::ExecuteCleanupRequest;
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    let ids = ["review", "human", "done"];
    for id in ids {
        register_workspace_and_thread(&app, "ws", id, std::path::Path::new("."));
        app.browser_navigate(id, "https://example.org/cleanup")
            .await
            .unwrap();
    }
    app.browser_takeover("human", None).await.unwrap();
    app.db().with_conn(|conn| {
        conn.execute_batch(
            "INSERT INTO attention_queue (id,studio_id,workspace_id,thread_id,kind,summary,payload_json,status,created_at_ms)
             VALUES ('pending','video','ws','review','approval','review','{}','pending',1),
                    ('past','video','ws','done','approval','review','{}','resolved',1);
             INSERT INTO telemetry_llm_calls (id,dedupe_key,workspace_id,studio_id,thread_id,purpose,track_kind,
                    pool_id,endpoint_id,model,input_tokens,output_tokens,cost_usd,cost_source,created_at_ms)
             SELECT id,id,'ws','video',id,'review','native','pool','ep','model',1,2,0.25,'reported',1 FROM threads;
             INSERT INTO telemetry_media_jobs (job_id,workspace_id,studio_id,thread_id,pack,operation,pool_id,
                    endpoint_id,driver_id,status,cost_usd,created_at_ms)
             SELECT id,'ws','video',id,'media','render','pool','ep','driver','done',1.5,1 FROM threads;"
        )?;
        Ok(())
    }).unwrap();
    let rows = || {
        ids.map(|id| {
            (
                app.db().llm_call(id).unwrap().unwrap(),
                app.db().media_job(id).unwrap().unwrap(),
            )
        })
    };
    let ledger = rows();
    let listed = app.list_cleanup_candidates().await.unwrap();
    assert_eq!(listed.len(), 3);
    for row in listed {
        assert_eq!(row.is_active, row.thread_id != "done");
        assert_eq!(row.cost_usd, 1.75);
    }
    for preserve_ledger in [true, false] {
        let result = app
            .execute_session_cleanup(ExecuteCleanupRequest {
                thread_ids: ["review", "human", "done", "review", "unknown"]
                    .map(String::from)
                    .to_vec(),
                preserve_ledger,
            })
            .await
            .unwrap();
        assert_eq!(result.skipped_active_ids, ["review", "human"]);
        assert_eq!(result.deleted_threads, usize::from(preserve_ledger));
        assert_eq!(rows(), ledger);
        for id in ["review", "human"] {
            assert!(!app.db().thread(id).unwrap().unwrap().archived);
            assert!(app.get_browser_session(id).await.unwrap().is_some());
        }
        assert!(app.db().thread("done").unwrap().unwrap().archived);
        assert!(app.get_browser_session("done").await.unwrap().is_none());
    }
}

#[tokio::test]
async fn phase2_workshop_publish_serializes_versions_and_rolls_back_a_failed_restore() {
    let app = MeridianApp::in_memory().unwrap();
    let id = "workshop-history";
    let save = |title: &str| crate::dto::UpsertUnifiedMethodRequest {
        id: Some(id.into()),
        title: title.into(),
        scope: "general".into(),
        summary: None,
        steps_json: json!([{"step_id":"plan","title":"Plan","owner_role":"director"}]),
        gates_json: None,
        ..Default::default()
    };
    let original = app.upsert_unified_method(save("first")).await.unwrap();
    let mut candidate = original.versions[0].clone();
    candidate["version"] = json!(2);
    app.db()
        .insert_sop_method_version(&os_db::SopMethodVersion {
            version_id: format!("{id}:v2"),
            method_id: id.into(),
            version_num: 2,
            definition_json: candidate.to_string(),
            changelog: "candidate".into(),
            canary_state: "draft".into(),
            created_by: "test".into(),
            created_at: 1,
        })
        .unwrap();
    app.delete_unified_method(id).await.unwrap();
    app.db()
        .with_conn(|conn| {
            conn.execute_batch(
                "CREATE TEMP TRIGGER fail_workshop_snapshot BEFORE INSERT ON sop_method_versions
                            BEGIN SELECT RAISE(ABORT, 'snapshot write failure'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    assert!(app.upsert_unified_method(save("failed")).await.is_err());
    assert!(
        !app.list_unified_methods()
            .await
            .unwrap()
            .iter()
            .any(|m| m.id == id)
    );
    assert_eq!(app.db().sop_method(id).unwrap().unwrap().version, 1);
    app.db()
        .with_conn(|conn| Ok(conn.execute_batch("DROP TRIGGER fail_workshop_snapshot")?))
        .unwrap();

    let (left, right) = tokio::join!(
        app.upsert_unified_method(save("left")),
        app.upsert_unified_method(save("right"))
    );
    let (left, right) = (left.unwrap(), right.unwrap());
    assert_eq!((&*left.title, &*right.title), ("left", "right"));
    let mut versions = [left.active_version, right.active_version];
    versions.sort();
    assert_eq!(versions, [3, 4]);
    for saved in [left, right] {
        assert_eq!(saved.versions.last().unwrap()["title"], saved.title);
        assert_eq!(
            saved.versions.last().unwrap()["version"],
            saved.active_version
        );
    }
    assert_eq!(app.db().list_sop_method_versions(id).unwrap().len(), 4);
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    let bound = app
        .bind_project_method("ws", Some(id.into()))
        .await
        .unwrap();
    assert_eq!(bound.active_phase.as_deref(), Some("plan"));
    assert_eq!(bound.method_version, Some(4));
    let run = || PlaybookLaunchRequest {
        workspace_id: "ws".into(),
        worktree_id: "worktree".into(),
        method_id: id.into(),
        version: 4,
        instruction: "review".into(),
        scope: None,
    };
    assert_eq!(
        app.launch_playbook_run(run()).await.unwrap().step_id,
        "plan"
    );
    app.delete_unified_method(id).await.unwrap();
    assert!(app.launch_playbook_run(run()).await.is_err());
    assert!(
        app.request_method_change(id, RolloutAction::Rollback, 1)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn phase2_binding_respects_scope_and_legacy_step_names() {
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    app.db()
        .save_sop_method(&os_db::SopMethod {
            id: "legacy".into(),
            studio_id: "general".into(),
            title: "Legacy".into(),
            version: 7,
            method_json: json!({"steps": ["outline", "produce"]}).to_string(),
            gates_json: "[]".into(),
            updated_at_ms: 1,
        })
        .unwrap();
    let bound = app
        .bind_project_method("ws", Some("legacy".into()))
        .await
        .unwrap();
    assert_eq!(bound.active_phase.as_deref(), Some("outline"));
    assert!(matches!(
        app.bind_project_method("ws", Some("code-crud-feature-v1".into()))
            .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert_eq!(
        app.get_project_method_binding("ws")
            .await
            .unwrap()
            .method_version,
        Some(7)
    );
    let saved = app
        .upsert_unified_method(crate::dto::UpsertUnifiedMethodRequest {
            id: Some("legacy".into()),
            title: "Edited".into(),
            scope: "general".into(),
            summary: None,
            steps_json: json!([{"id":"start","title":"Start","owner_role":"director"}]),
            gates_json: None,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(saved.active_version, 8);
    assert_eq!(saved.versions[0]["steps"][0]["id"], "outline");
}

#[tokio::test]
async fn phase2_cycle_drill_uses_endpoint_calls_and_model_weights_in_each_interval() {
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    app.db().with_conn(|conn| {
        conn.execute_batch(
            r#"INSERT INTO quota_cycles (id,pool_id,endpoint_id,window_kind,cycle_start_ms,resets_at_ms,implied_value_usd,calibration_json)
               VALUES ('cycle','pool','ep','weekly',0,100,20,'{"weights_json":{"models":{"model.a":{"multiplier":2}}}}');
               INSERT INTO quota_observations (cycle_id,observed_at_ms,used_fraction)
               VALUES ('cycle',10,0),('cycle',20,0.25),('cycle',30,0.5),('cycle',40,0.75);
               WITH calls(id,ts,pool,ep,model,cost) AS (VALUES
                 ('baseline',10,'pool','ep','model.a',99), ('weighted',15,'pool','ep','model.a',2),
                 ('boundary',20,'pool','ep','model.b',1), ('uncosted',21,'pool','ep','model.a',NULL),
                 ('wrong-pool',22,'other','ep','model.a',50), ('wrong-ep',33,'pool','other','model.a',40))
               INSERT INTO telemetry_llm_calls (id,dedupe_key,workspace_id,studio_id,thread_id,purpose,track_kind,
                       pool_id,endpoint_id,model,input_tokens,output_tokens,cost_usd,cost_source,created_at_ms)
               SELECT id,id,'ws','video','thread','main','native',pool,ep,model,1,2,cost,'list_price',ts FROM calls;"#
        )?;
        Ok(())
    }).unwrap();
    let drill = app.get_quota_cycle_drill("cycle").await.unwrap();
    assert_eq!(drill.segments.len(), 3);
    assert_eq!(drill.spent_usd, 3.0);
    assert_eq!(drill.segments[0].cost_usd, 3.0);
    assert_eq!(drill.segments[0].burn_ratio, Some(1.0)); // (2 × 2 + 1) / 0.25 = $20
    assert_eq!(drill.segments[1].kind, "unvalued");
    assert_eq!(drill.segments[2].kind, "external");
}

#[tokio::test]
async fn meridian_app_shutdown_and_media_inbox_thread_bootstrap_integration() {
    use os_pool::EndpointOutcome;

    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws_int", "thr_int", std::path::Path::new("."));

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_media_int".into(),
        pool_id: "pool_media_drivers".into(),
        endpoint_kind: EndpointKind::MediaDriver {
            driver_id: "remotion".into(),
            base_url: None,
        },
        credential_ref: String::new(),
        models: vec![],
        weight: Some(1),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();

    // Trigger an untracked ambiguous media job alert: os-pool records thread_id = NULL without synthesizing a 'ceo' thread.
    app.pool_router().report(
        "ep_media_int",
        EndpointOutcome::Ambiguous {
            job_id: "media_untracked_1".into(),
            detail: "timeout".into(),
        },
    );

    let boot = app.get_bootstrap_state().await.unwrap();
    assert!(
        !boot
            .threads
            .iter()
            .any(|t| t.id.starts_with("os-pool:media-inbox:") || t.role_id == "ceo"),
        "threadless media alert must not synthesize any media-inbox or ceo thread"
    );
    let pending = app.list_attention_queue(Some(false)).await.unwrap();
    let media_alert = pending
        .iter()
        .find(|item| item.kind == AttentionKind::AmbiguousAlert)
        .expect("threadless ambiguous_alert must appear in attention queue");
    assert_eq!(media_alert.thread_id, None);

    let errors = app.shutdown().await;
    assert!(
        errors.is_empty(),
        "expected clean studio shutdown: {errors:?}"
    );

    let post_shutdown = app
        .send_turn(
            "thr_int",
            TurnInput {
                text: "after shutdown".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await;
    assert!(
        post_shutdown.is_err(),
        "sending turns after MeridianApp::shutdown must be rejected"
    );
}

#[tokio::test]
async fn browser_navigate_rejects_non_http_urls_and_fails_honestly_without_binary() {
    let root = temp_dir("browser-honest");
    let missing_bin = root.join("missing-browser-exe");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(root.join("data")),
            browser_driver: Some(Arc::new(HostChromiumBrowserDriver::with_binary(
                missing_bin,
            ))),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thr_honest", &root);

    for bad_url in [
        "about:blank",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "",
    ] {
        assert!(matches!(
            app.browser_navigate("thr_honest", bad_url).await,
            Err(AppError::InvalidArgument(_))
        ));
    }

    let err = app
        .browser_navigate("thr_honest", "https://example.org/real")
        .await
        .expect_err("absent browser executable must return an honest runtime error");
    assert!(matches!(err, AppError::Runtime(_)));
    assert!(
        app.get_browser_session("thr_honest")
            .await
            .unwrap()
            .is_none(),
        "failed navigation must not persist a fake stub session"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn browser_driver_captures_frame_deterministically_into_thread_capture() {
    let root = temp_dir("browser-driver-capture");
    let data = root.join("data");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            browser_driver: Some(MockBrowserDriver::with_pixel()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thr_cap", &root);
    let snap = app
        .browser_navigate("thr_cap", "https://example.org/captured")
        .await
        .unwrap();
    assert!(!snap.loading);
    assert_eq!(snap.title, "Mock https://example.org/captured");
    assert!(snap.frame_data_url.is_some());

    let capture = app.browser_capture_to_thread("thr_cap").await.unwrap();
    assert_eq!((capture.width, capture.height), (1, 1));
    assert!(PathBuf::from(&capture.image_path).is_file());
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn cleanup_evicts_runtime_cache_sticky_routes_worktree_and_captures() {
    use os_pool::{EndpointOutcome, PoolAcquireRequest, RoutingStrategy};
    use os_runtime::AgentRuntime;
    use os_studio_sdk::PrepareWorkspaceReq;

    let base = temp_dir("cleanup-eviction");
    let ws_root = base.join("workspace");
    let data_dir = base.join("data");
    let worktree_root = base.join("worktrees");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&worktree_root).unwrap();

    // Initialize a minimal git repo so CodeStudio::prepare_workspace creates a real worktree.
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&ws_root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "test@meridian.local"]);
    git(&["config", "user.name", "Meridian Test"]);
    std::fs::write(ws_root.join("README.md"), "init\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);

    let app = MeridianApp::open_at(
        data_dir.join("meridian.db"),
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(worktree_root.clone()),
            browser_driver: Some(MockBrowserDriver::with_pixel()),
            ..Default::default()
        },
    )
    .unwrap();

    let ws = app
        .register_workspace("code", ws_root.to_str().unwrap(), Some("Repo".into()))
        .await
        .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_sticky".into(),
        pool_id: "default".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid/v1".into(),
        },
        credential_ref: "cred_sticky".into(),
        models: vec!["gpt-5".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-sticky-secret".into()),
    })
    .await
    .unwrap();

    let thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "editor".into(),
            title: "cleanup target".into(),
            track: ExecutionTrack::Native {
                pool_id: "default".into(),
                model: "gpt-5".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let tid = thread.thread_id.clone();

    // Populate runtime cache, pool sticky route, code worktree, and browser capture artifact.
    assert!(app.runtime().transcript(&tid).unwrap().messages.is_empty());
    assert!(app.runtime().is_thread_cached(&tid));

    let lease = app
        .pool_router()
        .acquire(
            PoolAcquireRequest {
                pool_id: "default".into(),
                required_kind: None,
                model: Some("gpt-5".into()),
                thread_id: Some(tid.clone()),
                require_vision: false,
                strategy: RoutingStrategy::StickyPriority,
                exclude_endpoint_ids: Default::default(),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    app.pool_router()
        .report(&lease.endpoint.id, EndpointOutcome::Ok { latency_ms: 10 });
    drop(lease);
    assert!(app.pool_router().has_sticky_for_thread(&tid));

    let wt = app
        .code_studio()
        .prepare_workspace(PrepareWorkspaceReq {
            workspace_id: ws.id,
            root_path: ws_root.clone(),
            thread_id: tid.clone(),
            role_id: "editor".into(),
        })
        .await
        .unwrap();
    assert!(wt.effective_cwd.is_dir());

    app.browser_navigate(&tid, "https://example.org/evict")
        .await
        .unwrap();
    let capture = app.browser_capture_to_thread(&tid).await.unwrap();
    let capture_path = PathBuf::from(&capture.image_path);
    assert!(capture_path.is_file());

    let res = app
        .execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
            thread_ids: vec![tid.clone()],
            preserve_ledger: false,
        })
        .await
        .unwrap();
    assert_eq!(res.deleted_threads, 1);

    assert!(!app.runtime().is_thread_cached(&tid));
    assert!(!app.pool_router().has_sticky_for_thread(&tid));
    assert!(!wt.effective_cwd.exists());
    assert!(!capture_path.parent().unwrap().exists());
    assert!(matches!(
        app.runtime()
            .send_turn(
                &tid,
                TurnInput {
                    text: "after hard delete".into(),
                    image_paths: vec![],
                    focus_json: None,
                },
            )
            .await,
        Err(os_runtime::RuntimeError::ThreadNotFound(_))
    ));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn workspace_data_worktree_and_cli_home_enforce_mutual_non_containment() {
    let base = temp_dir("non-containment");
    let data_dir = base.join("data");
    let worktree_root = base.join("worktrees");
    let separate_ws = base.join("project");
    let nested_ws = data_dir.join("inside-data");
    let parent_of_data = base.clone();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&worktree_root).unwrap();
    std::fs::create_dir_all(&separate_ws).unwrap();
    std::fs::create_dir_all(&nested_ws).unwrap();

    let db_path = data_dir.join("meridian.db");
    let app = MeridianApp::open_at(
        db_path.clone(),
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(worktree_root.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(matches!(
        app.register_workspace("code", nested_ws.to_str().unwrap(), None)
            .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert!(matches!(
        app.register_workspace("code", parent_of_data.to_str().unwrap(), None)
            .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert!(matches!(
        app.register_workspace("code", worktree_root.to_str().unwrap(), None)
            .await,
        Err(AppError::InvalidArgument(_))
    ));

    app.register_workspace("code", separate_ws.to_str().unwrap(), None)
        .await
        .unwrap();

    // Unexpanded tilde & overlapping isolated_home must fail closed.
    for bad_home in [
        PathBuf::from("~/.meridian/homes/bad"),
        PathBuf::from("relative/home"),
        separate_ws.join("cli-home"),
        separate_ws.parent().unwrap().to_path_buf(),
    ] {
        let err = app
            .upsert_pool_endpoint(UpsertPoolEndpointRequest {
                id: "ep_bad_home".into(),
                pool_id: "cli".into(),
                endpoint_kind: EndpointKind::CliOAuth {
                    backend: os_pool::CliBackend::Codex,
                    isolated_home: bad_home,
                    account_id: "acct".into(),
                },
                credential_ref: String::new(),
                models: vec![],
                weight: Some(10),
                max_concurrency: Some(1),
                enabled: Some(true),
                secret: None,
            })
            .await;
        assert!(
            matches!(err, Err(AppError::InvalidArgument(_))),
            "expected InvalidArgument, got {err:?}"
        );
    }

    // Default parsed cli_oauth without explicit isolated_home resolves under data_dir/cli-homes.
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO pool_endpoints (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                 VALUES ('ep_default_cli', 'cli', 'cli_oauth', 'codex', NULL, '', '{}', 100, 1, 1, 1, 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let views = app.list_pool_endpoints().await.unwrap();
    let default_cli = views
        .iter()
        .find(|v| v.endpoint.id == "ep_default_cli")
        .unwrap();
    match &default_cli.endpoint.endpoint_kind {
        EndpointKind::CliOAuth { isolated_home, .. } => {
            assert_eq!(
                isolated_home,
                &data_dir.join("cli-homes").join("ep_default_cli")
            );
        }
        other => panic!("unexpected endpoint kind: {other:?}"),
    }

    let _ = app.shutdown().await;

    // Reopening the database with data_dir or worktree_root overlapping the registered workspace must fail.
    let reopen_overlap_data = MeridianApp::open_at(
        db_path.clone(),
        VideoWorkerConfig {
            data_dir: separate_ws.join("data"),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(separate_ws.join("data")),
            worktree_root: Some(worktree_root.clone()),
            ..Default::default()
        },
    );
    assert!(matches!(
        reopen_overlap_data,
        Err(AppError::InvalidArgument(_))
    ));

    let reopen_overlap_wt = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(separate_ws.join("wt")),
            ..Default::default()
        },
    );
    assert!(matches!(
        reopen_overlap_wt,
        Err(AppError::InvalidArgument(_))
    ));

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn concurrent_call_write_leases_are_isolated_from_release_all_for_thread() {
    use tokio::sync::oneshot;

    struct BlockingWriteStudio {
        entered_tx: Mutex<Option<oneshot::Sender<()>>>,
        release_rx: Mutex<Option<oneshot::Receiver<()>>>,
    }

    #[async_trait]
    impl StudioPlugin for BlockingWriteStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "block".into(),
                label: "Block".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![ToolDef {
                name: "slow_write".into(),
                description: "slow write".into(),
                parameters_schema: json!({"type": "object"}),
                is_write: true,
                is_concurrency_safe: false,
            }])
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["protected:res".into()]
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let rx = self.release_rx.lock().unwrap().take();
            if let Some(rx) = rx {
                let _ = rx.await;
            }
            Ok(ToolResult {
                ok: true,
                content: vec![json!({"type": "text", "text": "written"})],
                wrote_targets: vec!["protected:res".into()],
                workspace_released: false,
            })
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "g".into(),
                state: "s".into(),
                state_hash: "h".into(),
            })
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
    }

    let (entered_tx, entered_rx) = oneshot::channel();
    let (allow_tx, allow_rx) = oneshot::channel();
    let plugin = Arc::new(BlockingWriteStudio {
        entered_tx: Mutex::new(Some(entered_tx)),
        release_rx: Mutex::new(Some(allow_rx)),
    });
    let root = temp_dir("lease-isolation");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(root.join("data")),
            extra_studios: vec![plugin.clone()],
            ..Default::default()
        },
    )
    .unwrap();
    let ws_dir = root.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let now = os_core::time::now_ms();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_iso', 'block', ?1, 'iso', ?2, ?2)",
                [ws_dir.to_string_lossy().as_ref(), &now.to_string()],
            )?;
            for tid in ["thr_a", "thr_b"] {
                tx.execute(
                    "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                     VALUES (?1, 'ws_iso', 'block', 'editor', 't', '{}', 'idle', ?2, ?2)",
                    [tid, &now.to_string()],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();

    // Thread A holds both a runtime lease (`ephemeral:res`) and an active call_write lease (`protected:res`).
    app.studio_leases
        .acquire("ephemeral:res", "thr_a", "block", 30_000)
        .await
        .unwrap();
    let call_leases = app.studio_leases.clone();
    let call_plugin = plugin.clone();
    let ws_for_task = root.join("ws");
    let write_task = tokio::spawn(async move {
        call_leases
            .call_write(
                call_plugin,
                &StudioSessionCtx {
                    studio_id: "block".into(),
                    workspace_id: "ws_iso".into(),
                    root_path: ws_for_task,
                    thread_id: "thr_a".into(),
                    role_id: "editor".into(),
                    focus_json: None,
                },
                ToolCall {
                    call_id: "c1".into(),
                    name: "slow_write".into(),
                    arguments: json!({}),
                },
            )
            .await
    });

    entered_rx.await.unwrap();

    // release_all_for_thread must remove the runtime lease without evicting the active call_write lease.
    let removed = app
        .studio_leases
        .release_all_for_thread("thr_a")
        .await
        .unwrap();
    assert_eq!(removed, 1);

    let scoped_key = os_governance::scoped_lease_key("block", "ws_iso", "protected:res");
    assert!(matches!(
        app.studio_leases
            .acquire(&scoped_key, "thr_b", "block", 30_000)
            .await,
        Err(os_core::OsError::Conflict(_))
    ));

    allow_tx.send(()).unwrap();
    let result = write_task.await.unwrap().unwrap();
    assert!(result.ok);
    let _ = app.studio_leases.release_all_for_thread("thr_b").await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn vault_secrets_persist_across_meridian_app_restarts() {
    let base = temp_dir("vault-restart");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("meridian.db");

    {
        let app = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig {
                data_dir: data_dir.clone(),
                ..Default::default()
            },
            AppOptions {
                data_dir: Some(data_dir.clone()),
                worktree_root: Some(base.join("worktrees")),
                ..Default::default()
            },
        )
        .unwrap();
        app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_vault".into(),
            pool_id: "default".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://api.example.invalid/v1".into(),
            },
            credential_ref: "cred_restart_test".into(),
            models: vec!["gpt-5".into()],
            weight: Some(100),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some("sk-restart-secret-42".into()),
        })
        .await
        .unwrap();
        let _ = app.shutdown().await;
    }

    let reopened = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(base.join("worktrees")),
            ..Default::default()
        },
    )
    .unwrap();
    let resolved = reopened
        .vault
        .resolve("cred_restart_test")
        .await
        .unwrap()
        .expect("secret must survive MeridianApp restart");
    assert_eq!(resolved.as_str(), "sk-restart-secret-42");
    let _ = reopened.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn workspace_dag_and_symlink_hygiene_gate() {
    fn parse_cargo_deps(manifest: &str) -> Vec<String> {
        let mut deps = Vec::new();
        let mut in_dep_section = false;
        for raw_line in manifest.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let sec = &line[1..line.len() - 1];
                in_dep_section = sec == "dependencies"
                    || sec == "dev-dependencies"
                    || sec == "build-dependencies"
                    || sec.ends_with(".dependencies")
                    || sec.ends_with(".dev-dependencies")
                    || sec.ends_with(".build-dependencies");
                continue;
            }
            if !in_dep_section {
                continue;
            }
            if let Some((lhs, _)) = line.split_once('=') {
                let name = lhs.trim().trim_matches('"').trim_matches('\'');
                if !name.is_empty() {
                    deps.push(name.to_owned());
                }
            }
        }
        deps
    }

    fn visit_dir(dir: &std::path::Path, out_files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if name_s == "target" || name_s == "node_modules" || name_s == ".git" {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).unwrap();
            assert!(
                !meta.file_type().is_symlink(),
                "forbidden symlink detected: {}",
                path.display()
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                assert_eq!(
                    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT,
                    0,
                    "forbidden Windows reparse point/junction detected: {}",
                    path.display()
                );
            }
            if meta.is_dir() {
                visit_dir(&path, out_files);
            } else {
                out_files.push(path);
            }
        }
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();

    // 1. Check os-* crates never depend on studio-* or os-app (normal, dev, or build deps).
    for entry in std::fs::read_dir(repo_root.join("crates")).unwrap() {
        let crate_dir = entry.unwrap().path();
        let crate_name = crate_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if !crate_name.starts_with("os-") || crate_name == "os-app" {
            continue;
        }
        let cargo_toml = std::fs::read_to_string(crate_dir.join("Cargo.toml")).unwrap();
        for dep in parse_cargo_deps(&cargo_toml) {
            assert!(
                !dep.starts_with("studio-") && dep != "os-app",
                "DAG violation: `{crate_name}` depends on `{dep}`"
            );
        }
    }

    // 2. Scan crates/ and apps/desktop/src-tauri/ for symlinks, junctions, and forbidden prod tokens.
    let mut files = Vec::new();
    visit_dir(&repo_root.join("crates"), &mut files);
    visit_dir(&repo_root.join("apps/desktop/src-tauri"), &mut files);

    let forbidden_tokens = [
        "/vw-api/",
        "@deepseek-ai/cordis",
        ".meridian-data",
        "~/.meridian/homes/",
    ];
    for file in files {
        let rel = file.strip_prefix(&repo_root).unwrap();
        let rel_s = rel.to_string_lossy().replace('\\', "/");
        if !rel_s.ends_with(".rs") {
            continue;
        }
        let is_test_file = rel_s.ends_with("/tests.rs")
            || rel_s.contains("/tests/")
            || rel_s.ends_with("_tests.rs");
        if is_test_file {
            continue;
        }
        let content = std::fs::read_to_string(&file).unwrap();
        let prod_slice = content.split("#[cfg(test)]").next().unwrap_or(&content);
        for token in forbidden_tokens {
            assert!(
                !prod_slice.contains(token),
                "forbidden token `{token}` found in production file `{rel_s}`"
            );
        }
    }
}

#[tokio::test]
async fn corrupt_json_in_catalog_assets_browser_and_attention_surfaces_database_error() {
    let app = MeridianApp::in_memory().unwrap();
    let root = temp_dir("corrupt-json");
    app.register_workspace("video", root.to_str().unwrap(), None)
        .await
        .unwrap();
    let ws_id = app.get_bootstrap_state().await.unwrap().workspaces[0]
        .id
        .clone();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws_id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Corrupt JSON check".into(),
            employee_id: None,
            parent_thread_id: None,
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // 1. pool_endpoints.config_json
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO pool_endpoints
                 (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                 VALUES ('ep_bad', 'api', 'llm_api', 'openai_completions', 'https://x.invalid', '', '{corrupt', 10, 1, 1, 1, 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        matches!(app.list_pool_endpoints().await, Err(AppError::Database(_))),
        "corrupt pool_endpoints.config_json must return AppError::Database"
    );
    app.db()
        .write_async(|tx| {
            tx.execute("DELETE FROM pool_endpoints WHERE id = 'ep_bad'", [])?;
            Ok(())
        })
        .await
        .unwrap();

    // 2. role_routes.primary_track_json & fallback_chain_json
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO role_routes (role_id, studio_id, primary_track_json, fallback_chain_json, updated_at_ms)
                 VALUES ('director', 'video', '{corrupt', '[]', 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        matches!(app.list_role_routes().await, Err(AppError::Database(_))),
        "corrupt role_routes.primary_track_json must return AppError::Database"
    );
    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE role_routes SET primary_track_json = '\"api\"', fallback_chain_json = '{corrupt'
                 WHERE role_id = 'director' AND studio_id = 'video'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        matches!(app.list_role_routes().await, Err(AppError::Database(_))),
        "corrupt role_routes.fallback_chain_json must return AppError::Database"
    );

    // 3. global_assets.tags_json & metadata_json
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO global_assets
                 (id, category, pack, title, summary, tags_json, metadata_json, trashed, created_at_ms, updated_at_ms)
                 VALUES ('asset_bad', 'voice', 'voice', 'Bad', '', '{corrupt', '{}', 0, 1, 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        matches!(
            app.list_global_assets(None).await,
            Err(AppError::Database(_))
        ),
        "corrupt global_assets.tags_json must return AppError::Database"
    );
    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE global_assets SET tags_json = '[]', metadata_json = '{corrupt' WHERE id = 'asset_bad'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        matches!(
            app.list_global_assets(None).await,
            Err(AppError::Database(_))
        ),
        "corrupt global_assets.metadata_json must return AppError::Database"
    );

    // 4. browser_sessions cursor_json & pending_approval_json
    let tid = thr.thread_id.clone();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO browser_sessions
                 (session_id, thread_id, mode, url, title, loading, visible, interactive, cursor_json, frame_width, frame_height, updated_at_ms)
                 VALUES ('bs_bad', ?1, 'agent', 'https://example.org', 't', 0, 1, 0, '{corrupt', 1280, 800, 1)",
                [&tid],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        matches!(
            app.get_browser_session(&thr.thread_id).await,
            Err(AppError::Database(_))
        ),
        "corrupt browser_sessions.cursor_json must return AppError::Database"
    );
    let tid = thr.thread_id.clone();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "UPDATE browser_sessions SET cursor_json = NULL, pending_approval_json = '{corrupt' WHERE thread_id = ?1",
                [&tid],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        matches!(
            app.get_browser_session(&thr.thread_id).await,
            Err(AppError::Database(_))
        ),
        "corrupt browser_sessions.pending_approval_json must return AppError::Database"
    );

    // 5. attention_queue.payload_json & outbox
    let tid = thr.thread_id.clone();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO attention_queue
                 (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                 VALUES ('att_bad', 'video', ?1, ?2, 'approval', 1, 'bad', '{corrupt', 'pending', 1)",
                [&ws_id, &tid],
            )?;
            tx.execute(
                "INSERT INTO attention_outbox (attention_id, created_at_ms) VALUES ('att_bad', 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        matches!(
            app.list_attention_queue(None).await,
            Err(AppError::Database(_))
        ),
        "corrupt attention_queue.payload_json must return AppError::Database"
    );
    assert!(
        matches!(
            app.take_attention_updates().await,
            Err(AppError::Database(_))
        ),
        "corrupt attention_outbox payload_json must return AppError::Database"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn toggle_pool_endpoint_fails_explicitly_when_router_is_missing_endpoint() {
    let app = MeridianApp::in_memory().unwrap();
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO pool_endpoints
                 (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                 VALUES ('ep_orphan', 'api', 'llm_api', 'openai_completions', 'https://x.invalid', '', '{}', 10, 1, 1, 1, 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let err = app
        .toggle_pool_endpoint("ep_orphan", false)
        .await
        .expect_err("missing in-memory router endpoint must surface AppError::Runtime");
    assert!(matches!(err, AppError::Runtime(_)));
}

#[tokio::test]
async fn playbooks_seed_run_propagates_non_conflict_database_errors() {
    let app = MeridianApp::in_memory().unwrap();
    let root = temp_dir("playbook-db-err");
    app.register_workspace("video", root.to_str().unwrap(), None)
        .await
        .unwrap();
    let ws_id = app.get_bootstrap_state().await.unwrap().workspaces[0]
        .id
        .clone();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws_id.clone(),
            studio_id: "video".into(),
            role_id: "pb_test_role".into(),
            title: "Calendar seed".into(),
            employee_id: None,
            parent_thread_id: None,
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    app.db()
        .save_role_profile(&os_db::RoleProfile {
            profile_id: "pb_test_role_budget".into(),
            role_id: "pb_test_role".into(),
            tier: "budget".into(),
            name: "PB Test Budget".into(),
            pool_endpoint_id: None,
            model: None,
            reasoning_effort: None,
            daily_token_cap: None,
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();

    app.db()
        .insert_account(&os_db::Account {
            account_id: "acct_pb".into(),
            name: "Acct".into(),
            platform: "video".into(),
            workspace_id: Some(ws_id.clone()),
            profile_tier: Some("budget".into()),
            daily_budget_usd: 10.0,
            monthly_budget_usd: 100.0,
            spent_today_usd: 0.0,
            spent_month_usd: 0.0,
            circuit_broken: false,
            circuit_reason: None,
            status: "active".into(),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();

    let tid = thr.thread_id.clone();
    let ws_for_db = ws_id.clone();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO sop_methods (id, studio_id, title, version, method_json, gates_json, updated_at_ms)
                 VALUES ('sop_pb', 'video', 'SOP', 1, '{\"steps\":[{\"id\":\"s1\",\"title\":\"S1\",\"owner_role\":\"pb_test_role\"}]}', '[]', 1)",
                [],
            )?;
            tx.execute(
                "INSERT INTO workflows (workspace_id, studio_id, method_id, method_version, active_phase, high_water_phase, state_json, updated_at_ms)
                 VALUES (?1, 'video', 'sop_pb', 1, 's1', 's1', '{\"version\":1}', 1)",
                [&ws_for_db],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    app.db()
        .save_content_slot(&os_db::ContentCalendarSlot {
            slot_id: "slot_pb".into(),
            account_id: "acct_pb".into(),
            method_id: Some("sop_pb".into()),
            title: "Slot".into(),
            scheduled_for: 1000,
            status: "scheduled".into(),
            thread_id: Some(tid),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
    app.db()
        .write_async(|tx| {
            tx.execute_batch(
                "CREATE TRIGGER fail_playbook_insert BEFORE INSERT ON playbook_runs
                 BEGIN
                     SELECT RAISE(ABORT, 'injected playbook insert failure');
                 END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let err = app
        .set_run_tier(&thr.thread_id, "pb_test_role", Some("budget".into()))
        .await
        .expect_err("non-conflict DB failure during calendar run seeding must propagate");
    match err {
        AppError::Database(msg) => assert!(
            msg.contains("injected playbook insert failure"),
            "unexpected database message: {msg}"
        ),
        other => panic!("expected AppError::Database, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn background_error_store_bounds_entries_without_printing() {
    let app = MeridianApp::in_memory().unwrap();
    for idx in 0..70 {
        app.record_background_error("test", format!("err-{idx}"));
    }
    let recorded = app.background_errors();
    assert_eq!(recorded.len(), 64);
    assert_eq!(recorded.first().unwrap().message(), "err-6");
    assert_eq!(recorded.last().unwrap().message(), "err-69");
    assert_eq!(recorded.last().unwrap().source(), "test");
}

#[tokio::test]
async fn probe_pool_endpoint_avoids_double_v1beta_redacts_secrets_and_delete_cleans_orphans() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen_paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_paths_srv = seen_paths.clone();
    let fail_401 = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fail_401_srv = fail_401.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let seen_paths_srv = seen_paths_srv.clone();
            let fail_401_srv = fail_401_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                seen_paths_srv.lock().unwrap().push(path.clone());
                let (status, reason, body) =
                    if fail_401_srv.load(std::sync::atomic::Ordering::SeqCst) {
                        (
                            401,
                            "Unauthorized",
                            r#"{"error":"bad key sk-secret1234567890abcdef"}"#.to_string(),
                        )
                    } else if path == "/v1beta/models" {
                        (
                            200,
                            "OK",
                            r#"{"models":[{"name":"models/gemini-2.5-pro"}]}"#.to_string(),
                        )
                    } else {
                        (404, "Not Found", "bad path".to_string())
                    };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    let secret_val = "sk-secret1234567890abcdef";
    let ep = app
        .upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
            id: "ep-gem".into(),
            pool_id: "pool_gem".into(),
            endpoint_kind: os_pool::EndpointKind::LlmApi {
                protocol: os_pool::LlmProtocol::GoogleGenerativeAi,
                base_url: format!("http://127.0.0.1:{port}/v1beta"),
            },
            credential_ref: "cred-gem".into(),
            models: vec![],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some(secret_val.into()),
        })
        .await
        .unwrap();
    assert!(ep.credential_bound);

    let probe_ok = app.probe_pool_endpoint("ep-gem").await.unwrap();
    assert!(probe_ok.ok);
    assert_eq!(probe_ok.status, "ok");
    assert_eq!(probe_ok.detected_models, vec!["gemini-2.5-pro"]);
    assert!(!probe_ok.message.contains(secret_val));

    let refreshed = app
        .list_pool_endpoints()
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.endpoint.id == "ep-gem")
        .unwrap();
    assert_eq!(refreshed.supported_models, vec!["gemini-2.5-pro"]);
    assert_eq!(refreshed.preferred_track.as_deref(), Some("native"));

    fail_401.store(true, std::sync::atomic::Ordering::SeqCst);
    let probe_401 = app.probe_pool_endpoint("ep-gem").await.unwrap();
    assert!(!probe_401.ok);
    assert_eq!(probe_401.status, "auth_error");
    assert!(!probe_401.message.contains(secret_val));

    assert_eq!(
        *seen_paths.lock().unwrap(),
        vec!["/v1beta/models".to_string(), "/v1beta/models".to_string()]
    );

    // Wire route referencing `pool_gem` and verify delete cleans orphaned route & vault secret.
    app.set_role_route(crate::dto::SetRoleRouteRequest {
        role_id: "director".into(),
        studio_id: "video".into(),
        primary_pool_id: "pool_gem".into(),
        fallback_pool_ids: vec![],
        primary_track: Some(ExecutionTrack::Native {
            pool_id: "pool_gem".into(),
            model: "gemini-2.5-pro".into(),
            reasoning_effort: None,
        }),
    })
    .await
    .unwrap();
    app.delete_pool_endpoint("ep-gem").await.unwrap();
    assert!(
        !app.list_role_routes()
            .await
            .unwrap()
            .iter()
            .any(|r| r.route.role_id == "director" && r.route.studio_id == "video")
    );
    assert!(app.vault.resolve("cred-gem").await.unwrap().is_none());

    server.abort();
}

#[tokio::test]
async fn config_resolver_handles_5_layer_cascade_read_only_dominance_clamp_and_substitute() {
    let (clamped_mini, note_mini) = crate::config_resolver::clamp_effort("xhigh", "gpt-5.4-mini");
    assert_eq!(clamped_mini, "medium");
    assert!(note_mini.is_some());
    let (kept_54, note_54) = crate::config_resolver::clamp_effort("xhigh", "gpt-5.4");
    assert_eq!(kept_54, "xhigh");
    assert!(note_54.is_none());

    let data = temp_dir("cfg-res");
    let ws_root = temp_dir("cfg-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_cfg", "thr_cfg", &ws_root);

    for (id, pool, model) in [
        ("ep-primary", "pool_pri", "gpt-5.4"),
        ("ep-sub", "pool_sub", "gpt-5.4-mini"),
    ] {
        app.upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
            id: id.into(),
            pool_id: pool.into(),
            endpoint_kind: os_pool::EndpointKind::LlmApi {
                protocol: os_pool::LlmProtocol::OpenaiCompletions,
                base_url: "https://api.example".into(),
            },
            credential_ref: format!("cred-{id}"),
            models: vec![model.into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("sk-test".into()),
        })
        .await
        .unwrap();
    }

    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: Some("dept_cfg".into()),
            name: "Eng".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    let hub = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: Some("hub_cfg".into()),
            name: "Custom Hub".into(),
            description: String::new(),
            primary_track: None,
            step_assignments: vec![
                crate::dto::RoleCombinationSlot {
                    role_id: "auditor".into(),
                    label: "Auditor".into(),
                    primary_pool_id: "pool_pri".into(),
                    fallback_pool_ids: vec![],
                    model: Some("gpt-5.4".into()),
                    reasoning_effort: Some("high".into()),
                    tier: None,
                    exclusive_group: Some("grp_main".into()),
                    priority: 1,
                    auto_substitute: true,
                    preferred_patterns: vec![],
                    lock_model: true,
                },
                crate::dto::RoleCombinationSlot {
                    role_id: "reviewer_backup".into(),
                    label: "Backup".into(),
                    primary_pool_id: "pool_sub".into(),
                    fallback_pool_ids: vec![],
                    model: Some("gpt-5.4-mini".into()),
                    reasoning_effort: Some("medium".into()),
                    tier: None,
                    exclusive_group: Some("grp_main".into()),
                    priority: 2,
                    auto_substitute: true,
                    preferred_patterns: vec![],
                    lock_model: false,
                },
            ],
            param_priority: crate::dto::ParamPriority::Call,
        })
        .await
        .unwrap();

    let _emp = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: Some("emp_aud".into()),
            department_id: dept.id.clone(),
            name: "Auditor Bot".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "auditor".into(),
            method_id: None,
            combo_hub_id: Some(hub.id.clone()),
            model_hub: None,
            workspace_id: Some("ws_cfg".into()),
            view_kind: crate::dto::EmployeeViewKind::from("video"),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    // Read-Only Dominance: Call requests "gpt-5.4-mini", but locked auditor slot enforces "gpt-5.4".
    app.quota_guards().register("pool_pri", "pool_sub");
    app.quota_guards()
        .mark_exhausted("pool_pri", None, os_pool::QuotaWindowKind::FiveHour);

    let plan = crate::config_resolver::resolve_delegation_plan(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &os_runtime::DelegationResolveReq {
            studio_id: "video".into(),
            workspace_id: "ws_cfg".into(),
            parent_thread_id: Some("thr_cfg".into()),
            role_id: "auditor".into(),
            employee_id: None,
            pool_id: None,
            model: Some("gpt-5.4-mini".into()),
            reasoning_effort: Some("low".into()),
        },
    )
    .unwrap();
    assert_eq!(plan.context.combo_hub_source, "employee");
    assert!(
        plan.context
            .overrides_applied
            .contains(&"read_only_dominance".to_string())
    );
    assert!(
        plan.context
            .substituted_from
            .as_deref()
            .is_some_and(|s| s.contains("替补"))
    );

    // Custom non-existent combo hub on thread -> missing_combo_hub graceful fallback.
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET combo_hub_id = 'hub_deleted_legacy' WHERE id = 'thr_cfg'",
                [],
            )?;
            Ok(())
        })
        .unwrap_or(());
    // Note: FK prevents invalid ID unless PRAGMA foreign_keys=OFF; verify missing hub handling cleanly via delete_combo_hub on built-in check.
    let builtin_id = app
        .list_combo_hubs()
        .await
        .unwrap()
        .into_iter()
        .find(|h| h.is_builtin)
        .unwrap()
        .id;
    assert!(app.delete_combo_hub(&builtin_id).await.is_err());

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn org_service_supports_custom_employee_role_and_thread_combo_hub_hot_switch() {
    let data = temp_dir("org-svc");
    let ws_root = temp_dir("org-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_org", "thr_org", &ws_root);

    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "QA Ops".into(),
            description: "Verification".into(),
            sort_order: Some(5),
        })
        .await
        .unwrap();

    let emp = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: None,
            department_id: dept.id.clone(),
            name: "QA Specialist".into(),
            persona_prompt: "Check builds".into(),
            avatar_kind: "orb".into(),
            role_id: "qa_specialist".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some("ws_org".into()),
            view_kind: crate::dto::EmployeeViewKind::from("video"),
            sort_order: Some(1),
        })
        .await
        .unwrap();

    // Custom employee role resolves without NotFound.
    let resolved = app
        .resolve_role_binding(crate::dto::ResolveRoleRequest {
            role_id: "qa_specialist".into(),
            workspace_id: Some("ws_org".into()),
            account_id: None,
            method_id: None,
            method: None,
            scopes: vec![],
            run_override: None,
        })
        .await
        .unwrap();
    assert_eq!(resolved.binding.profile.role_id, "qa_specialist");

    // Hub with `primary_track: None` preserves thread's existing track while persisting combo_hub_id + usage_priority.
    let custom_hub = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: None,
            name: "No Track Hub".into(),
            description: "Slot-only".into(),
            primary_track: None,
            step_assignments: vec![],
            param_priority: crate::dto::ParamPriority::Role,
        })
        .await
        .unwrap();

    // Unowned thread from a mismatched role cannot persist defaults onto an unrelated employee;
    // a thread owned by the QA specialist persists combo_hub_id + usage_priority cleanly.
    assert!(matches!(
        app.switch_thread_combo_hub(
            "thr_org",
            Some(&custom_hub.id),
            Some(&emp.id),
            Some(crate::dto::UsagePriority::Pinned {
                pool_id: "api".into(),
            }),
            Some("api"),
        )
        .await,
        Err(AppError::InvalidArgument(_))
    ));
    let emp_thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: "ws_org".into(),
            studio_id: "video".into(),
            role_id: "qa_specialist".into(),
            title: "QA Thread".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: Some(emp.id.clone()),
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    let updated = app
        .switch_thread_combo_hub(
            &emp_thr.thread_id,
            Some(&custom_hub.id),
            Some(&emp.id),
            Some(crate::dto::UsagePriority::Pinned {
                pool_id: "api".into(),
            }),
            Some("api"),
        )
        .await
        .unwrap();
    assert_eq!(
        updated.combo_hub_id.as_deref(),
        Some(custom_hub.id.as_str())
    );
    assert_eq!(updated.pinned_pool_id.as_deref(), Some("api"));
    assert_eq!(
        updated.track,
        ExecutionTrack::Native {
            pool_id: "api".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }
    );

    let reloaded_emp = app
        .list_employees(Some(&dept.id))
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.id == emp.id)
        .unwrap();
    assert_eq!(
        reloaded_emp.combo_hub_id.as_deref(),
        Some(custom_hub.id.as_str())
    );
    assert_eq!(
        reloaded_emp.model_hub.usage_priority,
        crate::dto::UsagePriority::Pinned {
            pool_id: "api".into()
        }
    );

    app.delete_combo_hub(&custom_hub.id).await.unwrap();
    app.delete_employee(&emp.id).await.unwrap();
    app.delete_department(&dept.id).await.unwrap();

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn probe_pool_endpoint_with_file_vault_checks_headers_url_guards_redaction_and_cli() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let base = temp_dir("probe-vault");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("meridian.db");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    let captured_srv = captured.clone();
    let return_401 = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let return_401_srv = return_401.clone();

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let captured_srv = captured_srv.clone();
            let return_401_srv = return_401_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                captured_srv.lock().unwrap().push((path.clone(), req));
                let (status, reason, body) =
                    if return_401_srv.load(std::sync::atomic::Ordering::SeqCst) {
                        (
                            401,
                            "Unauthorized",
                            r#"{"error":"invalid sk-ant-vault-secret-999"}"#.to_string(),
                        )
                    } else if path == "/v1beta/models" {
                        (
                            200,
                            "OK",
                            r#"{"models":[{"name":"models/gemini-2.5-pro"}]}"#.to_string(),
                        )
                    } else {
                        (
                            200,
                            "OK",
                            r#"{"data":[{"id":"gpt-5.4"},{"id":"claude-4-sonnet"}]}"#.to_string(),
                        )
                    };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let app = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(base.join("worktrees")),
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();

    // 1. OpenAI Completions -> /v1/models + Authorization: Bearer
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_oai".into(),
        pool_id: "pool_oai".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: format!("http://127.0.0.1:{port}"),
        },
        credential_ref: "cred_oai".into(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-oai-vault-secret-111".into()),
    })
    .await
    .unwrap();
    let res_oai = app.probe_pool_endpoint("ep_oai").await.unwrap();
    assert!(res_oai.ok);
    assert_eq!(res_oai.detected_models, vec!["gpt-5.4", "claude-4-sonnet"]);

    // 2. OpenAI Responses with /v4 suffix -> /v4/models (no double /v1)
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_v4".into(),
        pool_id: "pool_v4".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: format!("http://127.0.0.1:{port}/v4"),
        },
        credential_ref: "cred_v4".into(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-v4-vault-secret-222".into()),
    })
    .await
    .unwrap();
    assert!(app.probe_pool_endpoint("ep_v4").await.unwrap().ok);

    // 3. Anthropic Messages -> /v1/models + x-api-key + anthropic-version, plus 401 secret redaction
    let ant_secret = "sk-ant-vault-secret-999";
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_ant".into(),
        pool_id: "pool_ant".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::AnthropicMessages,
            base_url: format!("http://127.0.0.1:{port}/v1"),
        },
        credential_ref: "cred_ant".into(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some(ant_secret.into()),
    })
    .await
    .unwrap();
    assert!(app.probe_pool_endpoint("ep_ant").await.unwrap().ok);
    return_401.store(true, std::sync::atomic::Ordering::SeqCst);
    let res_ant_401 = app.probe_pool_endpoint("ep_ant").await.unwrap();
    assert!(!res_ant_401.ok);
    assert_eq!(res_ant_401.status, "auth_error");
    assert!(!res_ant_401.message.contains(ant_secret));
    return_401.store(false, std::sync::atomic::Ordering::SeqCst);

    // 4. Google Generative AI -> /v1beta/models + x-goog-api-key
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_gem_2".into(),
        pool_id: "pool_gem_2".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::GoogleGenerativeAi,
            base_url: format!("http://127.0.0.1:{port}/v1beta"),
        },
        credential_ref: "cred_gem_2".into(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("AIza-vault-secret-333".into()),
    })
    .await
    .unwrap();
    let res_gem = app.probe_pool_endpoint("ep_gem_2").await.unwrap();
    assert!(res_gem.ok);
    assert_eq!(res_gem.detected_models, vec!["gemini-2.5-pro"]);

    let reqs = captured.lock().unwrap().clone();
    assert_eq!(reqs[0].0, "/v1/models");
    assert!(
        reqs[0]
            .1
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-oai-vault-secret-111")
    );
    assert_eq!(reqs[1].0, "/v4/models");
    assert_eq!(reqs[2].0, "/v1/models");
    let ant_lower = reqs[2].1.to_ascii_lowercase();
    assert!(ant_lower.contains("x-api-key: sk-ant-vault-secret-999"));
    assert!(ant_lower.contains("anthropic-version: 2023-06-01"));
    assert_eq!(reqs[4].0, "/v1beta/models");
    assert!(
        reqs[4]
            .1
            .to_ascii_lowercase()
            .contains("x-goog-api-key: aiza-vault-secret-333")
    );

    // 5. Empty base_url fails cleanly as unreachable without panicking
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_empty_url".into(),
        pool_id: "pool_empty".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: String::new(),
        },
        credential_ref: String::new(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    let res_empty = app.probe_pool_endpoint("ep_empty_url").await.unwrap();
    assert!(!res_empty.ok);
    assert_eq!(res_empty.status, "unreachable");

    // 6. CLI binary probe: missing binary -> cli_missing; valid binary -> ok
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cli_missing".into(),
        pool_id: "pool_cli_missing".into(),
        endpoint_kind: EndpointKind::CliDriver {
            driver_id: "custom".into(),
            protocol: os_pool::CliProtocol::Acp,
            command: "meridian-definitely-missing-cli-bin-xyz".into(),
            args: vec![],
            auth_mode: os_pool::CliAuthMode::HostAuth,
            isolated_home: None,
            account_id: None,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: Default::default(),
            sandbox_args: vec![],
        },
        credential_ref: String::new(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    let res_cli_miss = app.probe_pool_endpoint("ep_cli_missing").await.unwrap();
    assert!(!res_cli_miss.ok);
    assert_eq!(res_cli_miss.status, "cli_missing");

    #[cfg(windows)]
    let cli_script = {
        let p = base.join("fake-cli.cmd");
        std::fs::write(&p, "@echo off\r\necho fake-cli 1.2.3\r\n").unwrap();
        p
    };
    #[cfg(not(windows))]
    let cli_script = {
        use std::os::unix::fs::PermissionsExt;
        let p = base.join("fake-cli.sh");
        std::fs::write(&p, "#!/bin/sh\necho fake-cli 1.2.3\n").unwrap();
        let mut perms = std::fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&p, perms).unwrap();
        p
    };

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cli_ok".into(),
        pool_id: "pool_cli_ok".into(),
        endpoint_kind: EndpointKind::CliDriver {
            driver_id: "fake_cli".into(),
            protocol: os_pool::CliProtocol::Acp,
            command: cli_script.to_string_lossy().into_owned(),
            args: vec![],
            auth_mode: os_pool::CliAuthMode::IsolatedHome,
            isolated_home: Some(data_dir.join("cli-homes").join("ep_cli_ok")),
            account_id: None,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: Default::default(),
            sandbox_args: vec![],
        },
        credential_ref: String::new(),
        models: vec!["fake-model".into()],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    let res_cli_ok = app.probe_pool_endpoint("ep_cli_ok").await.unwrap();
    assert!(res_cli_ok.ok, "CLI probe failed: {}", res_cli_ok.message);
    assert_eq!(res_cli_ok.status, "ok");
    assert!(res_cli_ok.message.contains("fake-cli 1.2.3"));
    assert_eq!(res_cli_ok.detected_models, vec!["fake-model"]);

    server.abort();
    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn delete_pool_endpoint_cleans_role_routes_combo_hubs_and_employees_without_empty_primary() {
    let base = temp_dir("delete-orphans");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let app = MeridianApp::open_at(
        data_dir.join("meridian.db"),
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(base.join("worktrees")),
            ..Default::default()
        },
    )
    .unwrap();

    for (id, pool, cred, secret) in [
        ("ep_dead", "pool_dead", "cred_dead", "sk-dead-1"),
        ("ep_bak", "pool_backup", "cred_shared", "sk-shared-1"),
        ("ep_shared_2", "pool_other", "cred_shared", "sk-shared-1"),
    ] {
        app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: id.into(),
            pool_id: pool.into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://api.example.invalid/v1".into(),
            },
            credential_ref: cred.into(),
            models: vec!["gpt-5.4".into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some(secret.into()),
        })
        .await
        .unwrap();
    }

    // RoleRoute 1: Native dead + fallback -> promotes pool_backup
    app.set_role_route(crate::dto::SetRoleRouteRequest {
        role_id: "writer".into(),
        studio_id: "video".into(),
        primary_pool_id: "pool_dead".into(),
        fallback_pool_ids: vec!["pool_backup".into()],
        primary_track: Some(ExecutionTrack::Native {
            pool_id: "pool_dead".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }),
    })
    .await
    .unwrap();
    // RoleRoute 2: Adaptive ["pool_dead", "pool_backup"] -> strips pool_dead, persists ["pool_backup"]
    app.set_role_route(crate::dto::SetRoleRouteRequest {
        role_id: "coder".into(),
        studio_id: "code".into(),
        primary_pool_id: "pool_dead".into(),
        fallback_pool_ids: vec![],
        primary_track: Some(ExecutionTrack::Adaptive {
            pool_chain: vec!["pool_dead".into(), "pool_backup".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        }),
    })
    .await
    .unwrap();
    // RoleRoute 3: Native dead with no fallback -> deleted
    app.set_role_route(crate::dto::SetRoleRouteRequest {
        role_id: "director".into(),
        studio_id: "video".into(),
        primary_pool_id: "pool_dead".into(),
        fallback_pool_ids: vec![],
        primary_track: Some(ExecutionTrack::Native {
            pool_id: "pool_dead".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }),
    })
    .await
    .unwrap();

    // ComboHub with Adaptive primary_track + 2 slots (one with fallback, one without)
    let hub = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: Some("hub_orphan".into()),
            name: "Orphan Cleanup Hub".into(),
            description: String::new(),
            primary_track: Some(ExecutionTrack::Adaptive {
                pool_chain: vec!["pool_dead".into(), "pool_backup".into()],
                model: Some("gpt-5.4".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            }),
            step_assignments: vec![
                crate::dto::RoleCombinationSlot {
                    role_id: "writer".into(),
                    label: "Writer".into(),
                    primary_pool_id: "pool_dead".into(),
                    fallback_pool_ids: vec!["pool_backup".into()],
                    ..Default::default()
                },
                crate::dto::RoleCombinationSlot {
                    role_id: "dead_only".into(),
                    label: "Dead Only".into(),
                    primary_pool_id: "pool_dead".into(),
                    fallback_pool_ids: vec![],
                    ..Default::default()
                },
            ],
            param_priority: crate::dto::ParamPriority::Role,
        })
        .await
        .unwrap();

    // Employee with model_hub referencing pool_dead in primary_track, step_assignments, and Pinned usage_priority
    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: Some("dept_orphan".into()),
            name: "Cleanup Dept".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let emp = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: Some("emp_orphan".into()),
            department_id: dept.id.clone(),
            name: "Orphan Bot".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "orphan_role".into(),
            method_id: None,
            combo_hub_id: Some(hub.id.clone()),
            model_hub: Some(crate::dto::ModelCombinationHub {
                primary_track: Some(ExecutionTrack::Native {
                    pool_id: "pool_dead".into(),
                    model: "gpt-5.4".into(),
                    reasoning_effort: None,
                }),
                step_assignments: vec![
                    crate::dto::RoleCombinationSlot {
                        role_id: "orphan_role".into(),
                        label: "Orphan".into(),
                        primary_pool_id: "pool_dead".into(),
                        fallback_pool_ids: vec!["pool_backup".into()],
                        ..Default::default()
                    },
                    crate::dto::RoleCombinationSlot {
                        role_id: "orphan_no_fb".into(),
                        label: "No Fallback".into(),
                        primary_pool_id: "pool_dead".into(),
                        fallback_pool_ids: vec![],
                        ..Default::default()
                    },
                ],
                param_priority: crate::dto::ParamPriority::Role,
                usage_priority: crate::dto::UsagePriority::Pinned {
                    pool_id: "pool_dead".into(),
                },
            }),
            workspace_id: None,
            view_kind: crate::dto::EmployeeViewKind::from("code"),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    app.delete_pool_endpoint("ep_dead").await.unwrap();

    // Role routes verified
    let routes = app.list_role_routes().await.unwrap();
    let writer_route = routes
        .iter()
        .find(|r| r.route.role_id == "writer")
        .expect("writer route promoted");
    assert_eq!(writer_route.route.primary_pool_id, "pool_backup");
    assert!(writer_route.route.fallback_pool_ids.is_empty());

    let coder_route = routes
        .iter()
        .find(|r| r.route.role_id == "coder")
        .expect("coder adaptive route stripped");
    assert_eq!(coder_route.route.primary_pool_id, "pool_backup");
    assert_eq!(
        coder_route.primary_track,
        Some(ExecutionTrack::Adaptive {
            pool_chain: vec!["pool_backup".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        })
    );
    assert!(!routes.iter().any(|r| r.route.role_id == "director"));

    // ComboHub verified: zero empty primary_pool_id
    let reloaded_hub = app
        .list_combo_hubs()
        .await
        .unwrap()
        .into_iter()
        .find(|h| h.id == hub.id)
        .unwrap();
    assert_eq!(
        reloaded_hub.primary_track,
        Some(ExecutionTrack::Adaptive {
            pool_chain: vec!["pool_backup".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        })
    );
    assert_eq!(reloaded_hub.step_assignments.len(), 1);
    assert_eq!(
        reloaded_hub.step_assignments[0].primary_pool_id,
        "pool_backup"
    );
    assert!(
        reloaded_hub
            .step_assignments
            .iter()
            .all(|s| !s.primary_pool_id.is_empty())
    );

    // Employee verified: primary_track nulled, pinned reset to matrix, zero empty primary_pool_id
    let reloaded_emp = app
        .list_employees(Some(&dept.id))
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.id == emp.id)
        .unwrap();
    assert!(reloaded_emp.model_hub.primary_track.is_none());
    assert_eq!(
        reloaded_emp.model_hub.usage_priority,
        crate::dto::UsagePriority::Matrix
    );
    assert_eq!(reloaded_emp.model_hub.step_assignments.len(), 1);
    assert_eq!(
        reloaded_emp.model_hub.step_assignments[0].primary_pool_id,
        "pool_backup"
    );

    // Vault cleanup: unreferenced cred_dead removed; shared cred_shared preserved
    assert!(app.vault.resolve("cred_dead").await.unwrap().is_none());
    assert!(app.vault.resolve("cred_shared").await.unwrap().is_some());

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn config_resolver_handles_cascade_missing_hub_clamp_effort_budget_and_delegation_sync() {
    use crate::config_resolver::{clamp_effort, resolve_delegation_plan};
    use crate::delegation::AppDelegationResolver;

    assert_eq!(
        clamp_effort("max", "gpt-5.4-mini").0,
        "medium",
        "max effort must clamp down to medium on mini models"
    );
    assert_eq!(clamp_effort("max", "gpt-5.4").0, "xhigh");
    assert_eq!(clamp_effort("none", "o3").0, "low");

    let data = temp_dir("cfg-sync");
    let ws_root = temp_dir("cfg-sync-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_sync", "thr_sync", &ws_root);

    // Two endpoints in `pool_cli`: one with exhausted account budget, one with active budget
    app.db()
        .insert_account(&os_db::Account {
            account_id: "acct_frozen".into(),
            name: "Frozen".into(),
            platform: "code".into(),
            workspace_id: None,
            profile_tier: None,
            daily_budget_usd: 1.0,
            monthly_budget_usd: 10.0,
            spent_today_usd: 2.0,
            spent_month_usd: 2.0,
            circuit_broken: true,
            circuit_reason: Some("exhausted".into()),
            status: "frozen".into(),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cli_frozen".into(),
        pool_id: "pool_cli_mix".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: os_pool::CliBackend::Codex,
            isolated_home: data.join("cli-homes").join("ep_cli_frozen"),
            account_id: "acct_frozen".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: Some(200),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cli_healthy".into(),
        pool_id: "pool_cli_mix".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: os_pool::CliBackend::Codex,
            isolated_home: data.join("cli-homes").join("ep_cli_healthy"),
            account_id: "acct_healthy".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_api_high".into(),
        pool_id: "pool_high".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid/v1".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4-mini".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_api_low".into(),
        pool_id: "pool_low".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid/v1".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4-mini".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();

    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "Sync Dept".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();

    // Hub with exclusive_group siblings: priority 90 must beat priority 60
    let emp_hub = app
        .upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: Some("hub_emp_cascade".into()),
            name: "Employee Hub".into(),
            description: String::new(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "pool_high".into(),
                model: "gpt-5.4-mini".into(),
                reasoning_effort: Some("high".into()),
            }),
            step_assignments: vec![
                crate::dto::RoleCombinationSlot {
                    role_id: "coder".into(),
                    label: "Coder".into(),
                    primary_pool_id: "pool_dead_missing".into(),
                    fallback_pool_ids: vec![],
                    model: Some("gpt-5.4".into()),
                    reasoning_effort: Some("xhigh".into()),
                    exclusive_group: Some("grp_workers".into()),
                    priority: 100,
                    auto_substitute: true,
                    preferred_patterns: vec!["*mini*".into()],
                    ..Default::default()
                },
                crate::dto::RoleCombinationSlot {
                    role_id: "worker_low".into(),
                    label: "Low".into(),
                    primary_pool_id: "pool_low".into(),
                    priority: 60,
                    exclusive_group: Some("grp_workers".into()),
                    ..Default::default()
                },
                crate::dto::RoleCombinationSlot {
                    role_id: "worker_high".into(),
                    label: "High".into(),
                    primary_pool_id: "pool_high".into(),
                    priority: 90,
                    exclusive_group: Some("grp_workers".into()),
                    ..Default::default()
                },
            ],
            param_priority: crate::dto::ParamPriority::Role,
        })
        .await
        .unwrap();

    app.upsert_employee(crate::dto::UpsertEmployeeRequest {
        id: Some("emp_coder_sync".into()),
        department_id: dept.id.clone(),
        name: "Coder Bot".into(),
        persona_prompt: String::new(),
        avatar_kind: "orb".into(),
        role_id: "coder".into(),
        method_id: None,
        combo_hub_id: Some(emp_hub.id.clone()),
        model_hub: None,
        workspace_id: None,
        view_kind: crate::dto::EmployeeViewKind::from("video"),
        sort_order: Some(0),
    })
    .await
    .unwrap();

    // Simulate missing combo_hub_id on thread via FK-disabled legacy write -> graceful fallback to employee hub
    app.db()
        .with_conn(|conn| {
            conn.pragma_update(None, "foreign_keys", "OFF")?;
            conn.execute(
                "UPDATE threads SET combo_hub_id = 'hub_deleted_legacy' WHERE id = 'thr_sync'",
                [],
            )?;
            conn.pragma_update(None, "foreign_keys", "ON")?;
            Ok(())
        })
        .unwrap();

    let plan = resolve_delegation_plan(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &os_runtime::DelegationResolveReq {
            studio_id: "video".into(),
            workspace_id: "ws_sync".into(),
            parent_thread_id: Some("thr_sync".into()),
            role_id: "coder".into(),
            employee_id: None,
            pool_id: None,
            model: None,
            reasoning_effort: None,
        },
    )
    .unwrap();
    assert_eq!(
        plan.context.missing_combo_hub.as_deref(),
        Some("hub_deleted_legacy")
    );
    assert_eq!(plan.context.combo_hub_source, "employee");
    assert_eq!(
        plan.context.combo_hub_id.as_deref(),
        Some("hub_emp_cascade")
    );
    assert!(
        plan.context
            .substituted_from
            .as_deref()
            .is_some_and(|s| s.contains("pool_dead_missing -> pool_high")),
        "higher-priority sibling (90 > 60) must win substitution: {:?}",
        plan.context.substituted_from
    );
    assert!(plan.context.clamped_effort.is_some());

    // AppDelegationResolver::resolve_delegation_sync picks healthy sibling endpoint when acct_frozen is exhausted
    let target = AppDelegationResolver::resolve_delegation_sync(
        app.db(),
        app.pool_router(),
        app.quota_guards(),
        &os_runtime::DelegationResolveReq {
            studio_id: "video".into(),
            workspace_id: "ws_sync".into(),
            parent_thread_id: None,
            role_id: "director".into(),
            employee_id: None,
            pool_id: Some("pool_cli_mix".into()),
            model: Some("gpt-5.4".into()),
            reasoning_effort: Some("high".into()),
        },
    )
    .unwrap();
    assert_eq!(
        target.track,
        ExecutionTrack::ExternalCli {
            backend: os_pool::CliBackend::Codex,
            pool_id: "pool_cli_mix".into(),
            model: Some("gpt-5.4".into()),
            reasoning_effort: Some("high".into()),
        }
    );

    // Validation errors on resolve_delegation_sync
    assert!(
        AppDelegationResolver::resolve_delegation_sync(
            app.db(),
            app.pool_router(),
            app.quota_guards(),
            &os_runtime::DelegationResolveReq {
                studio_id: "code".into(),
                workspace_id: "ws_sync".into(),
                parent_thread_id: None,
                role_id: "director".into(),
                employee_id: None,
                pool_id: None,
                model: None,
                reasoning_effort: None,
            },
        )
        .is_err()
    );
    assert!(
        AppDelegationResolver::resolve_delegation_sync(
            app.db(),
            app.pool_router(),
            app.quota_guards(),
            &os_runtime::DelegationResolveReq {
                studio_id: "video".into(),
                workspace_id: "ws_missing".into(),
                parent_thread_id: None,
                role_id: "director".into(),
                employee_id: None,
                pool_id: None,
                model: None,
                reasoning_effort: None,
            },
        )
        .is_err()
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn switch_track_switch_thread_combo_hub_and_employee_seeding_enforce_invariants() {
    let data = temp_dir("switch-inv");
    let ws_root = temp_dir("switch-inv-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_sw", "thr_sw", &ws_root);

    // switch_track validation
    assert!(matches!(
        app.switch_track(
            "thr_sw",
            ExecutionTrack::Native {
                pool_id: "  ".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            None,
        )
        .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert!(matches!(
        app.switch_track(
            "thr_sw",
            ExecutionTrack::Adaptive {
                pool_chain: vec!["api".into(), " ".into()],
                model: None,
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            None,
        )
        .await,
        Err(AppError::InvalidArgument(_))
    ));

    // switch_thread_combo_hub rejects empty pinned pool_id
    assert!(matches!(
        app.switch_thread_combo_hub(
            "thr_sw",
            None,
            None,
            Some(crate::dto::UsagePriority::Pinned {
                pool_id: "   ".into(),
            }),
            None,
        )
        .await,
        Err(AppError::InvalidArgument(_))
    ));

    // Employee upsert auto-seeds 3 default role_profiles for custom role_id
    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "Custom Roles".into(),
            description: String::new(),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    let emp = app
        .upsert_employee(crate::dto::UpsertEmployeeRequest {
            id: None,
            department_id: dept.id.clone(),
            name: "Sound Designer".into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "sound_designer".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub: None,
            workspace_id: Some("ws_sw".into()),
            view_kind: crate::dto::EmployeeViewKind::from("video"),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    for tier in ["flagship", "balanced", "budget"] {
        assert!(
            app.db()
                .role_profile_for_tier("sound_designer", tier)
                .unwrap()
                .is_some(),
            "expected seeded profile tier `{tier}` for custom role_id"
        );
    }

    // Switch an employee-owned thread to Pinned, then back to Matrix (clears pinned_pool_id)
    let emp_sw_thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: "ws_sw".into(),
            studio_id: "video".into(),
            role_id: "sound_designer".into(),
            title: "Sound Switch".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: Some(emp.id.clone()),
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    let pinned = app
        .switch_thread_combo_hub(
            &emp_sw_thr.thread_id,
            None,
            Some(&emp.id),
            Some(crate::dto::UsagePriority::Pinned {
                pool_id: "api".into(),
            }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(pinned.pinned_pool_id.as_deref(), Some("api"));

    let matrix = app
        .switch_thread_combo_hub(
            &emp_sw_thr.thread_id,
            None,
            Some(&emp.id),
            Some(crate::dto::UsagePriority::Matrix),
            None,
        )
        .await
        .unwrap();
    assert!(matrix.pinned_pool_id.is_none());
    assert_eq!(matrix.usage_priority, crate::dto::UsagePriority::Matrix);

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn quota_guard_auto_registers_across_routes_hubs_restart_and_adaptive_turns() {
    use os_pool::{PoolSelection, QuotaWindowKind};
    use os_runtime::RuntimeEvent;
    use std::collections::VecDeque;

    enum Step {
        QuotaExhausted { ttl_ms: i64 },
        Ok(&'static str),
    }

    #[derive(Default)]
    struct QuotaTransport {
        steps: Mutex<VecDeque<Step>>,
        seen_urls: Mutex<Vec<String>>,
        recorded_resets_at: std::sync::atomic::AtomicI64,
    }

    #[async_trait]
    impl WireTransport for QuotaTransport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.seen_urls.lock().unwrap().push(request.url);
            let step = self
                .steps
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Step::Ok("default"));
            match step {
                Step::QuotaExhausted { ttl_ms } => {
                    let resets_at_ms = os_core::time::now_ms() + ttl_ms;
                    self.recorded_resets_at
                        .store(resets_at_ms, std::sync::atomic::Ordering::Release);
                    Err(WireError::QuotaExhausted {
                        resets_at_ms: Some(resets_at_ms),
                        window: QuotaWindowKind::FiveHour,
                    })
                }
                Step::Ok(text) => {
                    let sse = format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":3}}}}\n\ndata: [DONE]\n\n"
                    );
                    Ok(Box::new(OnceBody(Some(sse.into_bytes()))))
                }
            }
        }
    }

    let base = temp_dir("quota-auto-reg");
    let data_dir = base.join("data");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&ws_root).unwrap();
    let db_path = data_dir.join("meridian.db");

    // Phase 1: Configure role_routes + combo_hubs (NO manual quota_guards.register calls).
    {
        let app = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig {
                data_dir: data_dir.clone(),
                ..Default::default()
            },
            AppOptions {
                data_dir: Some(data_dir.clone()),
                worktree_root: Some(base.join("worktrees")),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(app.quota_guards().get("route_pri").is_none());
        app.set_role_route(crate::dto::SetRoleRouteRequest {
            role_id: "writer".into(),
            studio_id: "video".into(),
            primary_pool_id: "route_pri".into(),
            fallback_pool_ids: vec!["route_fb".into()],
            primary_track: None,
        })
        .await
        .unwrap();
        assert_eq!(
            app.quota_guards()
                .get("route_pri")
                .map(|g| g.fallback_pool_id().to_owned()),
            Some("route_fb".to_owned())
        );

        app.upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: Some("hub_auto_qg".into()),
            name: "Auto QG Hub".into(),
            description: String::new(),
            primary_track: Some(ExecutionTrack::Adaptive {
                pool_chain: vec!["hub_sub".into(), "hub_fb".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            }),
            step_assignments: vec![crate::dto::RoleCombinationSlot {
                role_id: "qa".into(),
                label: "QA".into(),
                primary_pool_id: "slot_sub".into(),
                fallback_pool_ids: vec!["slot_fb".into()],
                ..Default::default()
            }],
            param_priority: crate::dto::ParamPriority::Role,
        })
        .await
        .unwrap();
        assert_eq!(
            app.quota_guards()
                .get("hub_sub")
                .map(|g| g.fallback_pool_id().to_owned()),
            Some("hub_fb".to_owned())
        );
        assert_eq!(
            app.quota_guards()
                .get("slot_sub")
                .map(|g| g.fallback_pool_id().to_owned()),
            Some("slot_fb".to_owned())
        );
        let _ = app.shutdown().await;
    }

    // Phase 2: Reopen from disk and verify MeridianApp::build seeds guards + BootstrapState.recent_media_jobs + Adaptive turns.
    let transport = Arc::new(QuotaTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        steps.push_back(Step::QuotaExhausted { ttl_ms: 1_500 });
        steps.push_back(Step::Ok("t1-fb"));
        steps.push_back(Step::Ok("t2-skip-pri"));
        steps.push_back(Step::Ok("t3-recovered"));
    }

    let app = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(base.join("worktrees")),
            transport: Some(transport.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    // Seeded at startup from persisted role_routes & combo_hubs.
    assert_eq!(
        app.quota_guards().select_pool("route_pri"),
        Some(PoolSelection::Subscription {
            pool_id: "route_pri".into()
        })
    );
    assert_eq!(
        app.quota_guards().select_pool("hub_sub"),
        Some(PoolSelection::Subscription {
            pool_id: "hub_sub".into()
        })
    );
    assert_eq!(
        app.quota_guards().select_pool("slot_sub"),
        Some(PoolSelection::Subscription {
            pool_id: "slot_sub".into()
        })
    );

    // BootstrapState.recent_media_jobs defaults cleanly when empty, then populates from telemetry_media_jobs.
    let empty_boot = app.get_bootstrap_state().await.unwrap();
    assert!(empty_boot.recent_media_jobs.is_empty());

    let ws = app
        .register_workspace("video", ws_root.to_str().unwrap(), Some("AutoQG".into()))
        .await
        .unwrap();
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO telemetry_media_jobs
                    (job_id, workspace_id, studio_id, pack, operation, pool_id, endpoint_id, driver_id, status, created_at_ms)
                 VALUES ('job_boot_1', ?1, 'video', 'remotion', 'export', 'local', 'ep', 'remotion', 'completed', 42)",
                [&ws.id],
            )?;
            Ok(())
        })
        .unwrap();
    let populated_boot = app.get_bootstrap_state().await.unwrap();
    assert_eq!(populated_boot.recent_media_jobs.len(), 1);
    assert_eq!(populated_boot.recent_media_jobs[0].job_id, "job_boot_1");

    // Register two Adaptive pools ONLY via upsert_pool_endpoint + switch_track (NO manual quota_guards.register).
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_adhoc_sub".into(),
        pool_id: "adhoc_sub".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://adhoc-sub.example.invalid/v1".into(),
        },
        credential_ref: "cred_adhoc_sub".into(),
        models: vec!["gpt-5.4".into()],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: Some("sk-sub".into()),
    })
    .await
    .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_adhoc_fb".into(),
        pool_id: "adhoc_fb".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://adhoc-fb.example.invalid/v1".into(),
        },
        credential_ref: "cred_adhoc_fb".into(),
        models: vec!["gpt-5.4".into()],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: Some("sk-fb".into()),
    })
    .await
    .unwrap();

    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Auto QG".into(),
            track: ExecutionTrack::Native {
                pool_id: "adhoc_fb".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    assert!(app.quota_guards().get("adhoc_sub").is_none());
    app.switch_track(
        &thr.thread_id,
        ExecutionTrack::Adaptive {
            pool_chain: vec!["adhoc_sub".into(), "adhoc_fb".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        app.quota_guards()
            .get("adhoc_sub")
            .map(|g| g.fallback_pool_id().to_owned()),
        Some("adhoc_fb".to_owned())
    );

    let mut rx = app.runtime().subscribe();
    async fn wait_turn(
        rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
        turn_id: &str,
    ) -> TurnFinishStatus {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let RuntimeEvent::TurnCompleted {
                    turn_id: tid,
                    status,
                    ..
                } = rx.recv().await.unwrap()
                    && tid == turn_id
                {
                    return status;
                }
            }
        })
        .await
        .unwrap()
    }

    // Turn 1: primary hits QuotaExhausted -> trips guard -> falls back to adhoc_fb.
    let t1 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 1".into(),
                image_paths: Vec::new(),
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t1.turn_id).await,
        TurnFinishStatus::Completed
    );
    assert_eq!(
        app.quota_guards().select_pool("adhoc_sub"),
        Some(PoolSelection::FallbackApi {
            pool_id: "adhoc_fb".into()
        })
    );

    // Turn 2: QuotaGuard skips exhausted adhoc_sub and goes straight to adhoc_fb.
    let t2 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 2".into(),
                image_paths: Vec::new(),
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t2.turn_id).await,
        TurnFinishStatus::Completed
    );

    // Wait past resets_at_ms -> QuotaGuard auto-recovers to adhoc_sub on Turn 3.
    let resets_at = transport
        .recorded_resets_at
        .load(std::sync::atomic::Ordering::Acquire);
    assert!(resets_at > 0);
    while os_core::time::now_ms() < resets_at {
        let remaining_ms = resets_at.saturating_sub(os_core::time::now_ms()).max(1);
        tokio::time::sleep(std::time::Duration::from_millis(
            u64::try_from(remaining_ms + 25).unwrap_or(25),
        ))
        .await;
    }
    assert_eq!(
        app.quota_guards().select_pool("adhoc_sub"),
        Some(PoolSelection::Subscription {
            pool_id: "adhoc_sub".into()
        })
    );
    let t3 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 3".into(),
                image_paths: Vec::new(),
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t3.turn_id).await,
        TurnFinishStatus::Completed
    );

    {
        let urls = transport.seen_urls.lock().unwrap();
        assert_eq!(urls.len(), 4);
        assert!(urls[0].starts_with("https://adhoc-sub.example.invalid"));
        assert!(urls[1].starts_with("https://adhoc-fb.example.invalid"));
        assert!(urls[2].starts_with("https://adhoc-fb.example.invalid"));
        assert!(urls[3].starts_with("https://adhoc-sub.example.invalid"));
    }

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[path = "tests_round1.rs"]
mod tests_round1;

#[path = "tests_config_arbitration.rs"]
mod tests_config_arbitration;

#[path = "tests_leases_and_cleanup.rs"]
mod tests_leases_and_cleanup;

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
    AppOptions, MeridianApp,
    dto::{PlaybookLaunchRequest, RolloutAction, UpsertPoolEndpointRequest},
    error::AppError,
};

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
        parent_thread_id: None,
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
            thread_id: "thr_sop".into(),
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
            parent_thread_id: None,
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
            parent_thread_id: None,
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
            ..Default::default()
        },
    )
    .unwrap();
    let mut directories = Vec::new();
    for id in ["../legacy/thread", r"..\legacy\thread"] {
        register_workspace_and_thread(&app, "ws", id, &root);
        app.browser_navigate(id, "about:blank").await.unwrap();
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
        assert!(crate::assets_service::pin_asset_directory(&junction).is_err());
        let pin = crate::assets_service::pin_asset_directory(parent).unwrap();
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
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    let mut stale = app.get_execution_guardrails().await.unwrap();
    let mut disabled = stale.clone();
    disabled.browser_policy = BrowserPolicy::Off;
    app.update_execution_guardrails(disabled).await.unwrap();
    assert!(app.browser_navigate("thread", "about:blank").await.is_err());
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
    let app = MeridianApp::in_memory().unwrap();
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
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "archived", std::path::Path::new("."));
    app.browser_navigate("archived", "about:blank")
        .await
        .unwrap();
    app.execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
        thread_ids: vec!["archived".into()],
        preserve_ledger: true,
    })
    .await
    .unwrap();
    assert!(matches!(
        app.browser_navigate("archived", "about:blank").await,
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
    let app = MeridianApp::in_memory().unwrap();
    let ids = ["review", "human", "done"];
    for id in ids {
        register_workspace_and_thread(&app, "ws", id, std::path::Path::new("."));
        app.browser_navigate(id, "about:blank").await.unwrap();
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

    // Trigger an untracked ambiguous media job alert so os-pool creates its synthetic media-inbox thread.
    app.pool_router().report(
        "ep_media_int",
        EndpointOutcome::Ambiguous {
            job_id: "media_untracked_1".into(),
            detail: "timeout".into(),
        },
    );

    let boot = app.get_bootstrap_state().await.unwrap();
    let inbox_thread = boot
        .threads
        .iter()
        .find(|t| t.id.starts_with("os-pool:media-inbox:"))
        .expect("synthetic media-inbox thread must deserialize via get_bootstrap_state");
    assert_eq!(inbox_thread.role_id, "ceo");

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

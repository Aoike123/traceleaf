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
use os_studio_sdk::{StudioSessionCtx, ToolCall};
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
    let dir = std::env::temp_dir().join(format!("meridian-os-app-{name}-{}", Uuid::new_v4().simple()));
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

fn register_workspace_and_thread(app: &MeridianApp, ws_id: &str, th_id: &str, root: &std::path::Path) {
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
            .acquire("video:file:notes.txt", "thr_1b", "video", 30_000)
            .await
            .is_err()
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws1_root);
    let _ = std::fs::remove_dir_all(&ws2_root);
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

    let views = blocking_app.cancel_queued_render("job_cancel").await.unwrap();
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
        app.db()
            .count_playbook_trial_runs("sop_canary", 3)
            .unwrap(),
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

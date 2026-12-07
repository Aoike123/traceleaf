use super::*;
use crate::runner::RenderRunner;
use async_trait::async_trait;
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn ctx() -> StudioSessionCtx {
    StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws-1".into(),
        root_path: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        thread_id: "thr-1".into(),
        role_id: "director".into(),
        focus_json: None,
    }
}

fn scratch() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    std::env::temp_dir().join(format!(
        "meridian-video-bridge-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn config(limit: usize) -> VideoWorkerConfig {
    VideoWorkerConfig {
        node_bin: "node".into(),
        worker_entry: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../workers/video-node/src/index.ts")
            .to_string_lossy()
            .into_owned(),
        data_dir: scratch(),
        render_concurrency_limit: limit,
        render_timeout: Duration::from_secs(60),
    }
}

struct ScriptedRunner {
    calls: Arc<Mutex<Vec<crate::RenderJobSpec>>>,
    block: bool,
    slow: bool,
}

impl ScriptedRunner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Default::default(),
            block: false,
            slow: false,
        })
    }
}

#[async_trait]
impl RenderRunner for ScriptedRunner {
    async fn run(
        &self,
        spec: &crate::RenderJobSpec,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        self.calls.lock().unwrap().push(spec.clone());
        if self.block {
            cancel.cancelled().await;
            return Err("render cancelled".into());
        }
        if self.slow {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        let target = PathBuf::from(&spec.root_path).join(&spec.output_rel_path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"rendered").unwrap();
        Ok(target.to_string_lossy().into_owned())
    }
}

/// Minimal executor for synchronous plugin calls.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Waker};

    let mut cx = Context::from_waker(Waker::noop());
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

#[test]
fn manifest_is_clean_utf8_and_unchanged() {
    let bridge = VideoStudioBridge::new(config(2));
    let manifest = bridge.manifest();
    assert_eq!(manifest.id, "video");
    assert_eq!(manifest.label, "Video Studio");
    assert_eq!(manifest.icon, "film");
    assert_eq!(manifest.concurrency_mode, ConcurrencyMode::ResourceLease);
    assert_eq!(manifest.cost_unit_label.as_deref(), Some("成片导出"));
    // The label must round-trip through JSON as valid UTF-8.
    let json = serde_json::to_string(&manifest).expect("serialize");
    assert!(json.contains("成片导出"));
    assert!(json.is_char_boundary(json.len()));
}

#[test]
fn render_limit_is_clamped_to_one_through_two() {
    for (requested, expected) in [(0, 1), (1, 1), (2, 2), (9, 2), (usize::MAX, 2)] {
        assert_eq!(
            VideoStudioBridge::new(config(requested)).render_limit(),
            expected
        );
    }
    assert_eq!(crate::clamp_render_limit(64), 2);
}

#[test]
fn catalog_contains_the_cancel_tool_and_validates_its_job_id() {
    let bridge = VideoStudioBridge::new(config(1));
    let defs = block_on(bridge.list_tools(&ctx())).unwrap();
    let cancel = defs
        .iter()
        .find(|def| def.name == "vw_export_cancel")
        .expect("cancel tool");
    assert!(cancel.is_write);
    assert_eq!(cancel.parameters_schema["required"], json!(["job_id"]));
    let result = block_on(bridge.call_tool(
        &ctx(),
        ToolCall {
            call_id: "cancel-bad".into(),
            name: "vw_export_cancel".into(),
            arguments: json!({}),
        },
    ))
    .unwrap();
    assert!(!result.ok);
    assert!(
        result.content[0]["error"]
            .as_str()
            .unwrap()
            .contains("job_id")
    );
}

#[tokio::test]
async fn local_tools_run_without_node() {
    let bridge = VideoStudioBridge::new(VideoWorkerConfig {
        node_bin: "__nonexistent_node_binary__".into(),
        ..config(1)
    });
    let mut session = ctx();
    session.root_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scan = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "scan".into(),
                name: "vw_workspace_scan".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap();
    assert!(scan.ok, "{:?}", scan.content);
    let read = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "read".into(),
                name: "vw_node_read".into(),
                arguments: json!({"path": "Cargo.toml", "start": 1, "end": 1}),
            },
        )
        .await
        .unwrap();
    assert!(read.ok, "{:?}", read.content);
    assert_eq!(read.content[0]["text"], "[package]");
}

#[tokio::test]
async fn export_writes_targets_only_after_completion() {
    let runner = ScriptedRunner::new();
    let bridge = VideoStudioBridge::with_runner(config(1), runner.clone());
    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let started = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "render-start".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "queued_job",
                    "output_rel_path": "out/one.mp4",
                    "wait": false
                }),
            },
        )
        .await
        .unwrap();
    assert!(started.ok, "{:?}", started.content);
    assert!(started.wrote_targets.is_empty());
    assert_eq!(
        started.content[0]["job"]["status"],
        json!("running"),
        "a slot is free, so the job starts immediately"
    );

    let completed = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "render-wait".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "waited_job",
                    "output_rel_path": "out/two.webm",
                    "width": 640, "height": 360, "fps": 23.976,
                    "format": "webm", "codec": "vp8",
                    "wait": true
                }),
            },
        )
        .await
        .unwrap();
    assert!(completed.ok, "{:?}", completed.content);
    assert_eq!(completed.wrote_targets, vec!["out/two.webm"]);
    assert_eq!(completed.content[0]["job"]["status"], json!("completed"));

    let calls = runner.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let staging_dir = bridge.config.data_dir.join("render-staging");
    for spec in calls.iter() {
        assert_eq!(
            spec.protocol_version,
            crate::protocol::RENDER_PROTOCOL_VERSION
        );
        let staging = PathBuf::from(spec.staging_output_path.as_deref().unwrap());
        assert!(staging.starts_with(&staging_dir));
        if spec.job_id.as_deref() == Some("waited_job") {
            assert_eq!(
                (spec.width, spec.height, spec.fps),
                (Some(640), Some(360), Some(23.976))
            );
            assert_eq!(
                (spec.format.as_deref(), spec.codec.as_deref()),
                (Some("webm"), Some("vp8"))
            );
            assert!(staging.ends_with("waited_job.tmp.webm"));
        } else {
            assert_eq!((spec.width, spec.height, spec.fps), (None, None, None));
            assert!(staging.ends_with("queued_job.tmp.mp4"));
        }
        assert!(!staging.starts_with(&root));
    }
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn status_and_cancel_are_scoped_to_the_session_workspace() {
    let runner = Arc::new(ScriptedRunner {
        calls: Default::default(),
        block: true,
        slow: false,
    });
    let bridge = VideoStudioBridge::with_runner(config(1), runner);
    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut first = ctx();
    first.workspace_id = "ws-a".into();
    first.root_path = root.clone();
    let mut second = ctx();
    second.workspace_id = "ws-b".into();
    second.root_path = root.clone();

    bridge
        .call_tool(
            &first,
            ToolCall {
                call_id: "start".into(),
                name: "vw_export_render".into(),
                arguments: json!({"job_id":"job_a","output_rel_path":"a.mp4","wait":false}),
            },
        )
        .await
        .unwrap();
    let status = bridge
        .call_tool(
            &second,
            ToolCall {
                call_id: "status".into(),
                name: "vw_export_status".into(),
                arguments: json!({"job_id":"job_a"}),
            },
        )
        .await
        .unwrap();
    assert!(status.ok);
    assert_eq!(status.content[0]["job"], json!(null));
    let list = bridge
        .call_tool(
            &second,
            ToolCall {
                call_id: "list".into(),
                name: "vw_export_status".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap();
    assert_eq!(list.content[0]["jobs"], json!([]));

    let denied = bridge
        .call_tool(
            &second,
            ToolCall {
                call_id: "cancel-other".into(),
                name: "vw_export_cancel".into(),
                arguments: json!({"job_id":"job_a"}),
            },
        )
        .await
        .unwrap();
    assert!(!denied.ok);

    let cancelled = bridge
        .call_tool(
            &first,
            ToolCall {
                call_id: "cancel".into(),
                name: "vw_export_cancel".into(),
                arguments: json!({"job_id":"job_a"}),
            },
        )
        .await
        .unwrap();
    assert!(cancelled.ok, "{:?}", cancelled.content);
    assert_eq!(cancelled.content[0]["job"]["status"], json!("cancelled"));
    assert!(bridge.cancel_render("job_a").await.is_ok());
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn cancellation_waits_for_the_runner_and_is_recorded() {
    let runner = Arc::new(ScriptedRunner {
        calls: Default::default(),
        block: true,
        slow: false,
    });
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let sink = recorded.clone();
    let bridge = VideoStudioBridge::with_runner(config(1), runner)
        .with_media_job_recorder(Arc::new(move |record| sink.lock().unwrap().push(record)));
    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.workspace_id = "ws-cancel".into();
    session.root_path = root.clone();
    bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "start".into(),
                name: "vw_export_render".into(),
                arguments: json!({"job_id":"cancel_me","output_rel_path":"out.mp4","wait":false}),
            },
        )
        .await
        .unwrap();
    let record = bridge.cancel_render("cancel_me").await.unwrap();
    assert_eq!(record.status, crate::RenderJobStatus::Cancelled);
    let records = recorded.lock().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].job_id, "cancel_me");
    assert_eq!(records[0].status, crate::RenderJobStatus::Cancelled);
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn timeout_terminates_the_job_and_records_failure() {
    let runner = Arc::new(ScriptedRunner {
        calls: Default::default(),
        block: false,
        slow: true,
    });
    let mut cfg = config(1);
    cfg.render_timeout = Duration::from_millis(50);
    let bridge = VideoStudioBridge::with_runner(cfg, runner);
    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.workspace_id = "ws-timeout".into();
    session.root_path = root.clone();
    let result = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "render".into(),
                name: "vw_export_render".into(),
                arguments: json!({"job_id":"slow","output_rel_path":"out.mp4","wait":true}),
            },
        )
        .await
        .unwrap();
    assert!(!result.ok);
    assert_eq!(result.content[0]["job"]["status"], json!("failed"));
    assert!(
        result.content[0]["job"]["error"]
            .as_str()
            .unwrap()
            .contains("timed out")
    );
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn ping_reflects_node_and_runner_presence() {
    let bridge = VideoStudioBridge::new(VideoWorkerConfig {
        worker_entry: scratch().join("missing.ts").to_string_lossy().into_owned(),
        ..config(1)
    });
    let health = bridge.ping().await.unwrap();
    assert!(!health.ok);
    assert!(
        health
            .diagnostics
            .iter()
            .any(|issue| issue.contains("missing.ts"))
    );
    assert!(health.node.as_deref().unwrap().starts_with('v'));
    assert_eq!(health.driver_ids.len(), 8);

    let missing = VideoStudioBridge::new(VideoWorkerConfig {
        node_bin: "__nonexistent_node_binary__".into(),
        ..config(1)
    });
    let health = missing.ping().await.unwrap();
    assert!(!health.ok);
    assert!(health.node.is_none());
    assert!(
        health
            .diagnostics
            .iter()
            .any(|issue| issue.contains("__nonexistent_node_binary__"))
    );
}

#[test]
fn debug_impl_reports_render_limit() {
    let bridge = VideoStudioBridge::new(config(9));
    let text = format!("{bridge:?}");
    assert!(text.contains("render_limit: 2"));
}

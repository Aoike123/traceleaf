use super::harness::*;
use super::*;
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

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
    let staging_dir = studio_video::tools::resolve_canonical_path(&bridge.config.data_dir)
        .unwrap()
        .join("render-staging");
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
            assert!(
                staging
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.starts_with("waited_job_"))
            );
            assert!(staging.ends_with("waited_job.tmp.webm"));
        } else {
            assert_eq!((spec.width, spec.height, spec.fps), (None, None, None));
            assert!(
                staging
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.starts_with("queued_job_"))
            );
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

#[tokio::test]
async fn cross_volume_publish_failure_and_cancel_at_commit_and_multi_root_staging_guards() {
    use crate::runner::{RenderCommitGate, RenderCommitOutcome, publish_staging_with_hooks};
    use std::io::Write;

    let root = scratch();
    let other_root = scratch();
    let staging_dir = scratch();
    fs::create_dir_all(root.join("out")).unwrap();
    fs::create_dir_all(&other_root).unwrap();
    fs::create_dir_all(&staging_dir).unwrap();

    // 1. Existing deliverable survives cross-volume copy failure intact.
    let target = root.join("out/final.mp4");
    fs::write(&target, b"old-deliverable").unwrap();
    let staging = staging_dir.join("new.mp4.tmp");
    fs::write(&staging, b"new-deliverable").unwrap();

    let err = publish_staging_with_hooks(
        &root,
        &staging,
        "out/final.mp4",
        None,
        None,
        true,
        |_src, dst| {
            dst.write_all(b"partial")?;
            Err(std::io::Error::other("simulated cross-volume write error"))
        },
    )
    .unwrap_err();
    assert!(err.contains("simulated cross-volume write error"), "{err}");
    assert_eq!(fs::read(&target).unwrap(), b"old-deliverable");
    assert_eq!(fs::read_dir(root.join("out")).unwrap().count(), 1);

    // 2. Cancel BEFORE commit aborts replace and keeps old deliverable intact.
    let cancel_before = CancellationToken::new();
    let gate_before = RenderCommitGate::new();
    assert_eq!(gate_before.try_cancel(), RenderCommitOutcome::Cancelled);
    cancel_before.cancel();
    let cancel_err = publish_staging_with_hooks(
        &root,
        &staging,
        "out/final.mp4",
        Some(&cancel_before),
        Some(&gate_before),
        true,
        |src, dst| {
            let bytes = fs::read(src)?;
            dst.write_all(&bytes)
        },
    )
    .unwrap_err();
    assert!(cancel_err.contains("cancelled"), "{cancel_err}");
    assert_eq!(fs::read(&target).unwrap(), b"old-deliverable");

    // 3. Commit BEFORE late cancel adjudicates Completed and replaces deliverable atomically.
    let cancel_after = CancellationToken::new();
    let gate_after = RenderCommitGate::new();
    let published = publish_staging_with_hooks(
        &root,
        &staging,
        "out/final.mp4",
        Some(&cancel_after),
        Some(&gate_after),
        true,
        |src, dst| {
            let bytes = fs::read(src)?;
            dst.write_all(&bytes)
        },
    )
    .unwrap();
    assert_eq!(fs::read(&published).unwrap(), b"new-deliverable");
    assert_eq!(gate_after.try_cancel(), RenderCommitOutcome::Committed);
    assert_eq!(gate_after.state(), RenderCommitOutcome::Committed);

    // 4. data_dir overlapping ANY registered workspace root (not just current session) is rejected.
    let mut cfg = config(1);
    cfg.data_dir = other_root.join(".meridian-inside-other");
    let bridge = VideoStudioBridge::with_runner(cfg, ScriptedRunner::new());
    let mut session_other = ctx();
    session_other.workspace_id = "ws-other".into();
    session_other.root_path = other_root.clone();
    let _ = bridge.list_tools(&session_other).await.unwrap();

    let mut session_main = ctx();
    session_main.workspace_id = "ws-main".into();
    session_main.root_path = root.clone();
    let bad_export = bridge
        .call_tool(
            &session_main,
            ToolCall {
                call_id: "bad-stage-root".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "bad_stage_job",
                    "output_rel_path": "out/export.mp4",
                    "wait": true
                }),
            },
        )
        .await
        .unwrap();
    assert!(!bad_export.ok);
    let stage_err = bad_export.content[0]["error"].as_str().unwrap();
    assert!(
        stage_err.contains("registered workspace roots"),
        "{stage_err}"
    );

    fs::remove_dir_all(&root).unwrap();
    fs::remove_dir_all(&other_root).unwrap();
    fs::remove_dir_all(&staging_dir).unwrap();
}

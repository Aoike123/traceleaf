use super::*;
use crate::transport::TransportError;
use std::path::PathBuf;

fn ctx() -> StudioSessionCtx {
    StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws-1".into(),
        root_path: PathBuf::from("/proj"),
        thread_id: "thr-1".into(),
        role_id: "director".into(),
        focus_json: None,
    }
}

fn config(limit: usize) -> VideoWorkerConfig {
    VideoWorkerConfig {
        node_bin: "node".into(),
        worker_entry: "workers/video-node/src/index.ts".into(),
        render_concurrency_limit: limit,
        ..Default::default()
    }
}

/// Minimal executor for the async plugin tests.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Wake, Waker};

    struct NoopWake;
    impl Wake for NoopWake {
        fn wake(self: std::sync::Arc<Self>) {}
    }

    let waker = Waker::from(std::sync::Arc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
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
    let bridge = VideoStudioBridge::with_mock(config(2), MockTransport::new());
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
    assert_eq!(
        VideoStudioBridge::with_mock(config(0), MockTransport::new()).render_limit(),
        1
    );
    assert_eq!(
        VideoStudioBridge::with_mock(config(1), MockTransport::new()).render_limit(),
        1
    );
    assert_eq!(
        VideoStudioBridge::with_mock(config(2), MockTransport::new()).render_limit(),
        2
    );
    assert_eq!(
        VideoStudioBridge::with_mock(config(9), MockTransport::new()).render_limit(),
        2
    );
    assert_eq!(VideoStudioBridge::new(config(64)).render_limit(), 2);
    assert_eq!(
        VideoStudioBridge::unavailable(config(usize::MAX), "x").render_limit(),
        2
    );
    assert_eq!(crate::clamp_render_limit(64), 2);
}

#[test]
fn call_tool_forwards_the_worker_envelope_and_result() {
    let response =
        json!({"ok": true, "content": [{"hash": "written"}], "wrote_targets": ["a.txt"]});
    let mock = MockTransport::new().with_result(METHOD_STUDIO_CALL_TOOL, response.clone());
    let bridge = VideoStudioBridge::with_mock(config(2), mock.clone());
    let call = ToolCall {
        call_id: "c2".into(),
        name: "vw_node_write".into(),
        arguments: json!({"path":"a.txt","patch":[{"oldText":"a","newText":"b"}],"expected_hash":"abc"}),
    };
    let result = block_on(bridge.call_tool(&ctx(), call.clone())).unwrap();
    assert_eq!(serde_json::to_value(result).unwrap(), response);
    let calls = block_on(mock.recorded_calls());
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].method, METHOD_STUDIO_CALL_TOOL);
    assert_eq!(
        calls[0].params,
        json!({"ctx": tools::worker_ctx(&ctx()), "call": call})
    );
}

#[tokio::test]
async fn slim_render_worker_health_and_render_tools_match_bridge() {
    use crate::transport::{NodeWorkerConfig, NodeWorkerTransport};
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let entry = crate_dir.join("../../workers/video-node/src/index.ts");
    let transport = NodeWorkerTransport::new(
        NodeWorkerConfig::new("node", entry.to_str().unwrap(), &crate_dir)
            .with_env("MERIDIAN_RENDER_LIMIT", "1"),
    );
    let bridge = VideoStudioBridge::new(VideoWorkerConfig {
        worker_entry: entry.to_str().unwrap().to_owned(),
        ..config(1)
    })
    .with_transport(Arc::new(transport));
    let mut session = ctx();
    session.root_path = crate_dir.clone();

    let catalog = bridge
        .transport
        .call(RpcCall::new(
            crate::protocol::METHOD_STUDIO_LIST_TOOLS,
            json!({"ctx": session}),
        ))
        .await
        .unwrap();
    let worker_defs: Vec<ToolDef> = serde_json::from_value(catalog).unwrap();
    let worker_names: Vec<&str> = worker_defs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(worker_names, vec!["vw_export_status", "vw_export_render"]);

    let native_bridge = VideoStudioBridge::new(VideoWorkerConfig {
        node_bin: "__nonexistent_node_binary__".into(),
        ..config(1)
    });
    let all_defs = native_bridge.list_tools(&session).await.unwrap();
    for worker_def in worker_defs {
        let rust_def = all_defs
            .iter()
            .find(|d| d.name == worker_def.name)
            .expect("render tool must exist in Rust catalog");
        assert_eq!(
            rust_def.parameters_schema, worker_def.parameters_schema,
            "{}",
            rust_def.name
        );
        assert_eq!(
            (rust_def.is_write, rust_def.is_concurrency_safe),
            (worker_def.is_write, worker_def.is_concurrency_safe)
        );
    }

    let health = bridge.ping().await.unwrap();
    assert!(health.ok);
    assert_eq!(health.worker, "@meridian/video-node");
    assert_eq!(health.render.unwrap().limit, 1);

    let export_status = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "status-slim-worker".into(),
                name: "vw_export_status".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap();
    assert!(export_status.ok, "{:?}", export_status.content);
    assert_eq!(export_status.content[0]["jobs"], json!([]));
    assert_eq!(export_status.content[0]["stats"]["limit"], 1);

    let removed_tool = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "scan-removed".into(),
                name: "vw_workspace_scan".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap();
    assert!(!removed_tool.ok);
    bridge.transport.shutdown().await.unwrap();

    // Non-render tools execute natively in Rust without spawning Node.
    let scan = native_bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "scan-native".into(),
                name: "vw_workspace_scan".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap();
    assert!(scan.ok, "{:?}", scan.content);
    assert!(scan.content[0]["scan"]["total_files"].as_u64().unwrap() > 0);
    let read = native_bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "read-native".into(),
                name: "vw_node_read".into(),
                arguments: json!({"path": "Cargo.toml", "start": 1, "end": 1}),
            },
        )
        .await
        .unwrap();
    assert!(read.ok, "{:?}", read.content);
    assert_eq!(read.content[0]["path"], "Cargo.toml");
    assert_eq!(read.content[0]["text"], "[package]");
    assert!(read.content[0]["hash"].is_string());
}

#[test]
fn render_export_takes_a_gate_slot_and_reports_stats() {
    for status in ["queued", "running", "completed", "failed"] {
        let targets = if status == "failed" {
            vec![]
        } else {
            vec!["out/final.mp4"]
        };
        let mock = MockTransport::new().with_result(METHOD_STUDIO_CALL_TOOL, json!({
            "ok": status != "failed", "content": [{"job": {"status": status}, "stats": {"limit": 2}}],
            "wrote_targets": targets,
        }));
        let bridge = VideoStudioBridge::with_mock(config(2), mock);
        let result = block_on(bridge.call_tool(
            &ctx(),
            ToolCall {
                call_id: "c3".into(),
                name: "vw_export_render".into(),
                arguments: json!({"output_rel_path":"out/final.mp4","wait":true}),
            },
        ))
        .unwrap();

        assert_eq!(result.ok, status != "failed");
        assert_eq!(result.content[0]["job"]["status"], status);
        assert_eq!(result.wrote_targets, targets);
        assert_eq!(bridge.render_gate.acquired_total(), 1);
        // The slot must be released once the export round-trip finished.
        assert_eq!(bridge.render_stats().active, 0);
        assert_eq!(
            bridge.render_stats().completed,
            u32::from(status == "completed")
        );
        assert_eq!(bridge.render_stats().failed, u32::from(status == "failed"));
    }
}

#[test]
fn render_failure_releases_the_slot_and_counts_a_failure() {
    let mock = MockTransport::new().with_error(
        METHOD_STUDIO_CALL_TOOL,
        -32603,
        "remotion_renderer_not_attached",
    );
    let bridge = VideoStudioBridge::with_mock(config(1), mock);

    let result = block_on(bridge.call_tool(
        &ctx(),
        ToolCall {
            call_id: "c4".into(),
            name: "vw_export_render".into(),
            arguments: json!({ "output_rel_path": "out/final.mp4" }),
        },
    ))
    .expect("call_tool returns a structured failure");

    assert!(!result.ok);
    assert!(
        result.content[0]["error"]
            .as_str()
            .unwrap()
            .contains("remotion_renderer_not_attached")
    );
    assert_eq!(bridge.render_stats().active, 0, "slot must not leak");
    assert_eq!(bridge.render_stats().failed, 1);
}

#[test]
fn unknown_tool_is_rejected_before_the_transport() {
    let mock = MockTransport::new();
    let bridge = VideoStudioBridge::with_mock(config(2), mock.clone());
    let result = block_on(bridge.call_tool(
        &ctx(),
        ToolCall {
            call_id: "c5".into(),
            name: "vw_nope".into(),
            arguments: json!({}),
        },
    ))
    .expect("structured failure");
    assert!(!result.ok);
    assert!(
        result.content[0]["error"]
            .as_str()
            .unwrap()
            .contains("unknown video tool")
    );
    assert_eq!(block_on(mock.call_count()), 0);
}

#[test]
fn render_context_uses_the_worker_block_when_available() {
    let mock = MockTransport::new().with_result(
        "studio/render_context",
        json!({
            "guide": "Video Studio: pure project files only; coordinate node edits via ResourceLease.",
            "state": "workspace=/proj files=2 has_canvas=true",
            "state_hash": "0123456789abcdef"
        }),
    );
    let bridge = VideoStudioBridge::with_mock(config(2), mock);
    let block = block_on(bridge.render_context(&ctx())).expect("render_context");
    assert_eq!(block.state_hash, "0123456789abcdef");
    assert!(block.state.contains("has_canvas=true"));
}

#[test]
fn render_context_degrades_when_the_worker_is_offline() {
    let bridge = VideoStudioBridge::unavailable(config(2), "node not installed");
    let block = block_on(bridge.render_context(&ctx())).expect("degraded context");
    assert!(block.state.contains("degraded"));
    assert!(block.state.contains("transport=unavailable"));
    assert_eq!(block.guide, GUIDE);
    assert!(block.state_hash.starts_with("degraded:"));
}

#[test]
fn verify_edits_returns_the_worker_issue_list() {
    let mock = MockTransport::new().with_result(
        "studio/verify_edits",
        json!(["path traversal blocked: ../x.json"]),
    );
    let bridge = VideoStudioBridge::with_mock(config(2), mock);
    let issues = block_on(bridge.verify_edits(&ctx(), &["../x.json".to_string()])).expect("verify");
    assert_eq!(
        issues,
        vec!["path traversal blocked: ../x.json".to_string()]
    );
}

#[test]
fn ping_and_scan_workspace_decode_worker_payloads() {
    let mock = MockTransport::new()
        .with_result(
            "worker/health",
            json!({
                "ok": true,
                "worker": "@meridian/video-node",
                "version": "0.1.0",
                "node": "v24.0.0",
                "driver_ids": ["ark"],
                "render": { "limit": 2, "active": 0, "queued": 0, "completed": 0, "failed": 0, "peak_active": 0 }
            }),
        )
        .with_result(
            "studio/call_tool",
            json!({
                "ok": true,
                "content": [{
                    "scan": {
                        "root_path": "/proj",
                        "has_canvas": true,
                        "total_files": 2,
                        "truncated": false,
                        "by_extension": { ".json": 1 },
                        "sample_files": ["canvas.json"],
                        "state_hash": "0123456789abcdef"
                    }
                }],
                "wrote_targets": []
            }),
        );
    let bridge = VideoStudioBridge::with_mock(config(2), mock);

    let health = block_on(bridge.ping()).expect("ping");
    assert!(health.ok);
    assert_eq!(health.driver_ids, vec!["ark".to_string()]);

    let scan = block_on(bridge.scan_workspace(&ctx())).expect("scan");
    assert!(scan.has_canvas);
    assert_eq!(scan.total_files, 2);
}

#[test]
fn queue_status_decodes_the_render_envelope() {
    let mock = MockTransport::new().with_result(
        "render/status",
        json!({
            "jobs": [],
            "stats": { "limit": 2, "active": 0, "queued": 0, "completed": 3, "failed": 0, "peak_active": 2 }
        }),
    );
    let bridge = VideoStudioBridge::with_mock(config(2), mock);
    let envelope = block_on(bridge.queue_status(None)).expect("queue status");
    assert_eq!(envelope.stats.limit, 2);
    assert_eq!(envelope.stats.completed, 3);
    assert!(envelope.jobs.unwrap().is_empty());
}

#[test]
fn prepare_workspace_keeps_the_project_directory_pure() {
    let bridge = VideoStudioBridge::with_mock(config(2), MockTransport::new());
    let handle = block_on(bridge.prepare_workspace(PrepareWorkspaceReq {
        workspace_id: "ws-1".into(),
        root_path: PathBuf::from("/proj"),
        thread_id: "thr-1".into(),
        role_id: "director".into(),
    }))
    .expect("prepare");
    assert_eq!(handle.handle_id, "video:ws-1");
    assert_eq!(handle.effective_cwd, PathBuf::from("/proj"));
    assert_eq!(handle.isolation_ref, "ws-1");
    assert!(block_on(bridge.release_workspace("video:ws-1")).is_ok());
}

#[test]
fn debug_impl_reports_transport_and_limit() {
    let bridge = VideoStudioBridge::with_mock(config(9), MockTransport::new());
    let text = format!("{bridge:?}");
    assert!(text.contains("render_limit: 2"));
    assert!(text.contains("mock"));
}

#[test]
fn transport_errors_become_studio_errors() {
    let err: StudioError = bridge_error(TransportError::NoTransport);
    assert!(err.to_string().contains("no video worker transport"));
}

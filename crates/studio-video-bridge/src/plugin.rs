//! `StudioPlugin` implementation for the Video Studio bridge.

use std::sync::Arc;

use async_trait::async_trait;
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::{Value, json};

use crate::protocol::{
    METHOD_LIST_DRIVERS, METHOD_QUEUE_STATUS, METHOD_SCAN_WORKSPACE, METHOD_STUDIO_CALL_TOOL,
    RenderJobStatus, RenderStatusEnvelope, WorkerContextBlock, WorkerHealth, WorkerToolResult,
    WorkspaceScanSummary, canonical_method,
};
use crate::render_gate::{RenderGate, RenderGateStats};
use crate::tools;
use crate::transport::{
    MockTransport, NodeWorkerConfig, NodeWorkerTransport, RpcCall, UnavailableTransport,
    WorkerTransport,
};
use crate::{VideoWorkerConfig, bridge_error};

/// Guide text shared with `workers/video-node/src/rpc.ts`.
const GUIDE: &str =
    "Video Studio: pure project files only; coordinate node edits via ResourceLease.";

/// Rust bridge for the Video Studio.
pub struct VideoStudioBridge {
    /// Worker configuration (node binary, entry point, render limit).
    pub config: VideoWorkerConfig,
    /// Dedicated `Semaphore(1..=2)` isolating Remotion MP4 exports.
    pub render_gate: Arc<RenderGate>,
    /// Control-plane transport (Node stdio by default, mockable).
    pub transport: Arc<dyn WorkerTransport>,
}

impl std::fmt::Debug for VideoStudioBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoStudioBridge")
            .field("config", &self.config)
            .field("render_limit", &self.render_gate.limit())
            .field("transport", &self.transport.id())
            .finish()
    }
}

impl VideoStudioBridge {
    /// Creates a bridge with the default Node stdio transport.
    ///
    /// The render limit is clamped into `1..=2` by
    /// [`crate::render_gate::clamp_render_limit`].
    pub fn new(config: VideoWorkerConfig) -> Self {
        let gate = RenderGate::new(config.render_concurrency_limit);
        let transport: Arc<dyn WorkerTransport> = Arc::new(NodeWorkerTransport::new(
            NodeWorkerConfig::new(
                config.node_bin.clone(),
                config.worker_entry.clone(),
                default_worker_cwd(),
            )
            .with_env("MERIDIAN_RENDER_LIMIT", gate.limit().to_string()),
        ));
        Self {
            config,
            render_gate: gate,
            transport,
        }
    }

    /// Creates a bridge with a mock transport (tests / offline UI development).
    pub fn with_mock(config: VideoWorkerConfig, mock: MockTransport) -> Self {
        let gate = RenderGate::new(config.render_concurrency_limit);
        Self {
            config,
            render_gate: gate,
            transport: Arc::new(mock),
        }
    }

    /// Creates a bridge whose transport fails explicitly (no node binary available).
    pub fn unavailable(config: VideoWorkerConfig, reason: impl Into<String>) -> Self {
        let gate = RenderGate::new(config.render_concurrency_limit);
        Self {
            config,
            render_gate: gate,
            transport: Arc::new(UnavailableTransport::new(reason)),
        }
    }

    /// Swaps the transport (returns `self` for chaining).
    pub fn with_transport(mut self, transport: Arc<dyn WorkerTransport>) -> Self {
        self.transport = transport;
        self
    }

    /// Clamped render concurrency limit (`1..=2`).
    pub fn render_limit(&self) -> usize {
        self.render_gate.limit()
    }

    /// Live render-gate counters.
    pub fn render_stats(&self) -> RenderGateStats {
        self.render_gate.stats()
    }

    /// `worker/health` probe (`ping`).
    pub async fn ping(&self) -> Result<WorkerHealth, StudioError> {
        let value = self
            .transport
            .call(RpcCall::new(
                canonical_method(crate::protocol::METHOD_PING),
                json!({ "worker": "@meridian/video-node" }),
            ))
            .await
            .map_err(bridge_error)?;
        serde_json::from_value(value)
            .map_err(|e| StudioError::Message(format!("invalid worker/health payload: {e}")))
    }

    /// Read-only workspace scan (`studio/call_tool` → `vw_workspace_scan`).
    pub async fn scan_workspace(
        &self,
        ctx: &StudioSessionCtx,
    ) -> Result<WorkspaceScanSummary, StudioError> {
        let params = tools::studio_call_params(ctx, "scan", "vw_workspace_scan", json!({}));
        let value = self
            .transport
            .call(RpcCall::new(
                canonical_method(METHOD_SCAN_WORKSPACE),
                params,
            ))
            .await
            .map_err(bridge_error)?;
        let result: WorkerToolResult = serde_json::from_value(value)
            .map_err(|e| StudioError::Message(format!("invalid scan payload: {e}")))?;
        let scan = result
            .content
            .first()
            .and_then(|c| c.get("scan"))
            .cloned()
            .ok_or_else(|| StudioError::Message("scan payload missing `scan`".to_string()))?;
        serde_json::from_value(scan)
            .map_err(|e| StudioError::Message(format!("invalid WorkspaceScanSummary: {e}")))
    }

    /// Built-in driver listing.
    pub async fn list_drivers(&self) -> Result<Value, StudioError> {
        self.transport
            .call(RpcCall::new(
                canonical_method(METHOD_LIST_DRIVERS),
                json!({}),
            ))
            .await
            .map_err(bridge_error)
    }

    /// Render queue status.
    pub async fn queue_status(
        &self,
        job_id: Option<&str>,
    ) -> Result<RenderStatusEnvelope, StudioError> {
        let params = json!({ "job_id": job_id });
        let value = self
            .transport
            .call(RpcCall::new(canonical_method(METHOD_QUEUE_STATUS), params))
            .await
            .map_err(bridge_error)?;
        serde_json::from_value(value)
            .map_err(|e| StudioError::Message(format!("invalid render status payload: {e}")))
    }

    async fn dispatch(
        &self,
        ctx: &StudioSessionCtx,
        call: &ToolCall,
    ) -> Result<ToolResult, StudioError> {
        let args = &call.arguments;
        let method = tools::tool_method(&call.name)
            .ok_or_else(|| StudioError::Validation(format!("unknown video tool: {}", call.name)))?;

        let params = tools::tool_call_params(&call.name, ctx, &call.call_id, args)
            .map_err(StudioError::Validation)?;

        // Remotion exports take a dedicated slot before touching the transport.
        let render_permit = if tools::is_render_tool(&call.name) {
            Some(
                self.render_gate
                    .acquire()
                    .await
                    .map_err(|e| StudioError::Message(e.to_string()))?,
            )
        } else {
            None
        };

        let method = canonical_method(method);
        let value = match self.transport.call(RpcCall::new(method, params)).await {
            Ok(value) => value,
            Err(err) => {
                if let Some(permit) = render_permit {
                    permit.fail();
                }
                return Err(bridge_error(err));
            }
        };

        let mut ok = true;
        let mut wrote_targets = Vec::new();
        if let Some(permit) = render_permit {
            let envelope: RenderStatusEnvelope =
                serde_json::from_value(value.clone()).map_err(|e| {
                    StudioError::Message(format!("invalid render/enqueue payload: {e}"))
                })?;
            let job = envelope
                .job
                .ok_or_else(|| StudioError::Message("render/enqueue returned no job".into()))?;
            match job.status {
                RenderJobStatus::Queued | RenderJobStatus::Running => drop(permit),
                RenderJobStatus::Completed => {
                    permit.complete();
                    wrote_targets.push(job.output_rel_path);
                }
                RenderJobStatus::Failed => {
                    permit.fail();
                    ok = false;
                }
            }
        } else if method == METHOD_STUDIO_CALL_TOOL {
            let result: WorkerToolResult = serde_json::from_value(value.clone()).map_err(|e| {
                StudioError::Message(format!("invalid studio/call_tool payload: {e}"))
            })?;
            ok = result.ok;
            wrote_targets = result.wrote_targets;
        }

        let mut content = vec![json!({
            "tool": call.name,
            "method": method,
            "result": value,
        })];
        if tools::is_render_tool(&call.name) {
            let stats = self.render_gate.stats();
            content.push(json!({ "render_gate": stats }));
        }

        Ok(ToolResult {
            ok,
            content,
            wrote_targets,
        })
    }
}

fn default_worker_cwd() -> std::path::PathBuf {
    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
}

#[async_trait]
impl StudioPlugin for VideoStudioBridge {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "video".to_string(),
            label: "Video Studio".to_string(),
            icon: "film".to_string(),
            concurrency_mode: ConcurrencyMode::ResourceLease,
            cost_unit_label: Some("成片导出".to_string()),
        }
    }

    async fn list_tools(&self, _ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(tools::tool_defs())
    }

    async fn call_tool(
        &self,
        ctx: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        match self.dispatch(ctx, &call).await {
            Ok(result) => Ok(result),
            Err(err) => Ok(ToolResult {
                ok: false,
                content: vec![json!({
                    "error": err.to_string(),
                    "tool": call.name,
                })],
                wrote_targets: Vec::new(),
            }),
        }
    }

    async fn render_context(
        &self,
        ctx: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        let params =
            crate::protocol::JsonRpcRequest::studio_render_context_params(&tools::worker_ctx(ctx));
        match self
            .transport
            .call(RpcCall::new(
                canonical_method(crate::protocol::METHOD_STUDIO_RENDER_CONTEXT),
                params,
            ))
            .await
        {
            Ok(value) => {
                let block: WorkerContextBlock = serde_json::from_value(value)
                    .map_err(|e| StudioError::Message(format!("invalid context block: {e}")))?;
                Ok(StudioContextBlock {
                    guide: block.guide,
                    state: block.state,
                    state_hash: block.state_hash,
                })
            }
            // Degrade gracefully when the worker is offline: never fail the turn.
            Err(err) => Ok(StudioContextBlock {
                guide: GUIDE.to_string(),
                state: format!(
                    "workspace={} transport={} render_limit={} degraded={}",
                    ctx.root_path.display(),
                    self.transport.id(),
                    self.render_gate.limit(),
                    err
                ),
                state_hash: format!("degraded:{}", ctx.workspace_id),
            }),
        }
    }

    fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String> {
        tools::lease_keys(tool, args)
    }

    async fn verify_edits(
        &self,
        ctx: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError> {
        let params = crate::protocol::JsonRpcRequest::studio_verify_edits_params(
            &tools::worker_ctx(ctx),
            targets,
        );
        let value = self
            .transport
            .call(RpcCall::new(
                canonical_method(crate::protocol::METHOD_STUDIO_VERIFY_EDITS),
                params,
            ))
            .await
            .map_err(bridge_error)?;
        serde_json::from_value::<Vec<String>>(value)
            .map_err(|e| StudioError::Message(format!("invalid verify_edits payload: {e}")))
    }

    async fn prepare_workspace(
        &self,
        req: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError> {
        // Video Studio never isolates via worktrees: the project directory stays
        // 100% pure (Exit Gate #4) and concurrency is governed by ResourceLease.
        Ok(WorkspaceHandle {
            handle_id: format!("video:{}", req.workspace_id),
            effective_cwd: req.root_path,
            isolation_ref: req.workspace_id,
        })
    }

    async fn release_workspace(&self, _handle_id: &str) -> Result<(), StudioError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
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
    fn list_tools_exposes_the_six_video_tools() {
        let bridge = VideoStudioBridge::with_mock(config(2), MockTransport::new());
        let defs = block_on(bridge.list_tools(&ctx())).expect("list_tools");
        assert_eq!(defs.len(), 6);
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "vw_scan_workspace",
                "vw_list_drivers",
                "vw_node_read",
                "vw_node_write",
                "vw_voice_update",
                "vw_render_export",
            ]
        );
    }

    #[test]
    fn resolve_lease_keys_supports_sibling_node_isolation() {
        let bridge = VideoStudioBridge::with_mock(config(2), MockTransport::new());
        assert_eq!(
            bridge.resolve_lease_keys("vw_node_write", &json!({ "node": "n1" })),
            vec!["video:node:n1"]
        );
        assert_eq!(
            bridge.resolve_lease_keys("vw_voice_update", &json!({ "node": "n1" })),
            vec!["video:node:n1"]
        );
        assert_eq!(
            bridge.resolve_lease_keys("vw_node_write", &json!({ "path": "canvas.json" })),
            vec!["video:file:canvas.json"]
        );
        assert!(
            bridge
                .resolve_lease_keys("vw_scan_workspace", &json!({}))
                .is_empty()
        );
    }

    #[test]
    fn call_tool_routes_to_the_canonical_worker_method() {
        let mock = MockTransport::new()
            .with_result(
                "drivers/list",
                json!([{ "id": "ark", "label": "Ark" }]),
            )
            .with_result("render/status", json!({ "stats": { "limit": 2, "active": 0, "queued": 0, "completed": 0, "failed": 0, "peak_active": 0 } }));
        let bridge = VideoStudioBridge::with_mock(config(2), mock.clone());

        let result = block_on(bridge.call_tool(
            &ctx(),
            ToolCall {
                call_id: "c1".into(),
                name: "vw_list_drivers".into(),
                arguments: json!({}),
            },
        ))
        .expect("call_tool");

        assert!(result.ok);
        assert_eq!(result.content[0]["method"], "drivers/list");
        assert_eq!(result.content[0]["result"][0]["id"], "ark");
        assert!(result.wrote_targets.is_empty());

        let calls = block_on(mock.recorded_calls());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, "drivers/list");
    }

    #[test]
    fn write_tools_report_wrote_targets() {
        // `vw_node_write` is routed through the worker's `studio/call_tool`.
        let mock = MockTransport::new().with_result(
            "studio/call_tool",
            json!({ "ok": true, "content": [{ "node": { "id": "n1" } }], "wrote_targets": ["assets/a.png"] }),
        );
        let bridge = VideoStudioBridge::with_mock(config(2), mock.clone());

        let result = block_on(bridge.call_tool(
            &ctx(),
            ToolCall {
                call_id: "c2".into(),
                name: "vw_node_write".into(),
                arguments: json!({ "node": "n1", "payload": { "kind": "media" }, "path": "assets/a.png" }),
            },
        ))
        .expect("call_tool");

        assert!(result.ok);
        assert_eq!(result.wrote_targets, vec!["assets/a.png".to_string()]);
        assert_eq!(result.content[0]["method"], "studio/call_tool");
        let calls = block_on(mock.recorded_calls());
        assert_eq!(
            calls[0].params,
            json!({
                "ctx": tools::worker_ctx(&ctx()),
                "call": {"call_id": "c2", "name": "vw_node_write",
                    "arguments": {"node": "n1", "payload": {"kind": "media"}, "path": "assets/a.png"}}
            })
        );
    }

    #[tokio::test]
    async fn workspace_scan_round_trips_through_the_node_dispatcher() {
        let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let entry = crate_dir.join("../../workers/video-node/src/index.ts");
        let bridge = VideoStudioBridge::new(VideoWorkerConfig {
            worker_entry: entry.to_str().unwrap().to_owned(),
            ..config(1)
        });
        let mut session = ctx();
        session.root_path = crate_dir;
        assert_eq!(bridge.ping().await.unwrap().render.unwrap().limit, 1);
        let scan = bridge
            .call_tool(
                &session,
                ToolCall {
                    call_id: "scan-real-worker".into(),
                    name: "vw_scan_workspace".into(),
                    arguments: json!({}),
                },
            )
            .await
            .unwrap();
        bridge.transport.shutdown().await.unwrap();
        assert!(scan.ok, "{:?}", scan.content);
        let summary = &scan.content[0]["result"]["content"][0]["scan"];
        assert!(summary["total_files"].as_u64().unwrap() > 0);
        assert!(
            summary["sample_files"]
                .as_array()
                .unwrap()
                .contains(&json!("Cargo.toml"))
        );
    }

    #[test]
    fn render_export_takes_a_gate_slot_and_reports_stats() {
        for status in ["queued", "running", "completed", "failed"] {
            let mock = MockTransport::new().with_result(
            "render/enqueue",
            json!({
                "job": {
                    "job_id": "ren_1",
                    "workspace_id": "ws-1",
                    "root_path": "/proj",
                    "composition_id": "Main",
                    "output_rel_path": "out/final.mp4",
                    "status": status,
                    "created_at_ms": 1
                },
                "stats": { "limit": 2, "active": 1, "queued": 0, "completed": 0, "failed": 0, "peak_active": 1 }
            }),
        );
            let bridge = VideoStudioBridge::with_mock(config(2), mock);

            let result = block_on(bridge.call_tool(
                &ctx(),
                ToolCall {
                    call_id: "c3".into(),
                    name: "vw_render_export".into(),
                    arguments: json!({ "output_rel_path": "out/final.mp4" }),
                },
            ))
            .expect("call_tool");

            assert_eq!(result.ok, status != "failed");
            assert_eq!(result.content[0]["result"]["job"]["status"], status);
            if status == "completed" {
                assert_eq!(result.wrote_targets, vec!["out/final.mp4"]);
            } else {
                assert!(result.wrote_targets.is_empty());
            }
            assert_eq!(result.content[0]["method"], "render/enqueue");
            assert_eq!(result.content[1]["render_gate"]["limit"], 2);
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
            "render/enqueue",
            -32603,
            "remotion_renderer_not_attached",
        );
        let bridge = VideoStudioBridge::with_mock(config(1), mock);

        let result = block_on(bridge.call_tool(
            &ctx(),
            ToolCall {
                call_id: "c4".into(),
                name: "vw_render_export".into(),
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
        let issues =
            block_on(bridge.verify_edits(&ctx(), &["../x.json".to_string()])).expect("verify");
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
}

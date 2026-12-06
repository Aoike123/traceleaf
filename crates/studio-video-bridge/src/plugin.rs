//! `StudioPlugin` implementation for the Video Studio bridge.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::{Value, json};
use studio_video::tools::path_guard::RegisteredProjectRoots;

use crate::protocol::{
    METHOD_LIST_DRIVERS, METHOD_QUEUE_STATUS, METHOD_STUDIO_CALL_TOOL, RenderStatusEnvelope,
    WorkerContextBlock, WorkerHealth, WorkspaceScanSummary, canonical_method,
};
use crate::render_gate::{RenderGate, RenderGateStats};
use crate::transport::{MockTransport, RpcCall, UnavailableTransport, WorkerTransport};
use crate::{VideoWorkerConfig, bridge_error};
use crate::{native, render_jobs::RenderJobs, tools};

/// Guide text shared with `workers/video-node/src/rpc.ts`.
const GUIDE: &str =
    "Video Studio: pure project files only; coordinate node edits via ResourceLease.";

/// Selects how host and SDK calls execute. Only explicit transport constructors use RPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionMode {
    Native,
    Transport,
}

/// Rust bridge for the Video Studio.
pub struct VideoStudioBridge {
    /// Worker configuration (node binary, entry point, render limit).
    pub config: VideoWorkerConfig,
    /// Dedicated `Semaphore(1..=2)` isolating Remotion MP4 exports.
    pub render_gate: Arc<RenderGate>,
    /// Explicit JSON-RPC seam for compatibility clients and protocol tests.
    pub transport: Arc<dyn WorkerTransport>,
    mode: ExecutionMode,
    roots: RegisteredProjectRoots,
    jobs: RenderJobs,
}

impl std::fmt::Debug for VideoStudioBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoStudioBridge")
            .field("config", &self.config)
            .field("mode", &self.mode)
            .field("render_limit", &self.render_gate.limit())
            .field("transport", &self.transport.id())
            .finish()
    }
}

impl VideoStudioBridge {
    /// Creates a native bridge. Only an export job starts a runner.
    ///
    /// The render limit is clamped into `1..=2` by
    /// [`crate::render_gate::clamp_render_limit`].
    pub fn new(config: VideoWorkerConfig) -> Self {
        Self::build(
            config,
            ExecutionMode::Native,
            Arc::new(UnavailableTransport::new("native execution")),
        )
    }

    fn build(
        config: VideoWorkerConfig,
        mode: ExecutionMode,
        transport: Arc<dyn WorkerTransport>,
    ) -> Self {
        let gate = RenderGate::new(config.render_concurrency_limit);
        Self {
            config,
            render_gate: gate,
            transport,
            mode,
            roots: Default::default(),
            jobs: Default::default(),
        }
    }

    /// Creates a bridge with a mock transport (tests / offline UI development).
    pub fn with_mock(config: VideoWorkerConfig, mock: MockTransport) -> Self {
        Self::build(config, ExecutionMode::Transport, Arc::new(mock))
    }

    /// Creates a bridge whose transport fails explicitly (no node binary available).
    pub fn unavailable(config: VideoWorkerConfig, reason: impl Into<String>) -> Self {
        Self::build(
            config,
            ExecutionMode::Transport,
            Arc::new(UnavailableTransport::new(reason)),
        )
    }

    /// Swaps the transport (returns `self` for chaining).
    pub fn with_transport(mut self, transport: Arc<dyn WorkerTransport>) -> Self {
        self.transport = transport;
        self.mode = ExecutionMode::Transport;
        self
    }

    pub fn execution_mode(&self) -> ExecutionMode {
        self.mode
    }

    fn register_root(&self, root: &Path) -> Result<(), StudioError> {
        if self.mode == ExecutionMode::Native {
            self.roots.register(root).map_err(native::error)?;
        }
        Ok(())
    }

    /// Opens this session's trash ledger under the same host storage base as imports.
    pub fn managed_trash(
        &self,
        ctx: &StudioSessionCtx,
    ) -> Result<studio_video::project::ManagedTrashStore, StudioError> {
        self.roots.register(&ctx.root_path).map_err(native::error)?;
        studio_video::project::ManagedTrashStore::new(
            &self.config.data_dir,
            &ctx.workspace_id,
            &ctx.root_path,
        )
        .and_then(|store| store.with_registered_roots(self.roots.clone()))
        .map_err(|e| StudioError::Validation(e.to_string()))
    }

    /// Stops accepting exports and waits until every one-shot child has exited.
    pub async fn shutdown(&self) -> Result<(), StudioError> {
        self.jobs.shutdown().await;
        self.transport.shutdown().await.map_err(bridge_error)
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
        if self.mode == ExecutionMode::Native {
            return Ok(WorkerHealth {
                ok: true,
                worker: "studio-video".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                node: None,
                driver_ids: studio_video_drivers::builtin_drivers()
                    .iter()
                    .map(|d| d.descriptor().id.clone())
                    .collect(),
                render: Some(self.render_stats()),
            });
        }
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
        let result = self
            .dispatch(
                ctx,
                &ToolCall {
                    call_id: "scan".into(),
                    name: "vw_workspace_scan".into(),
                    arguments: json!({}),
                },
            )
            .await?;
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
        if self.mode == ExecutionMode::Native {
            return Ok(native::drivers());
        }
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
        if self.mode == ExecutionMode::Native {
            return Ok(self.jobs.status(job_id, &self.render_gate));
        }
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
        if self.mode == ExecutionMode::Native {
            self.register_root(&ctx.root_path)?;
            tools::validate_call(&call.name, &call.arguments).map_err(StudioError::Validation)?;
            let payload = match call.name.as_str() {
                "vw_drivers_list" => json!({"drivers": native::drivers()}),
                "vw_export_status" => {
                    let id = call.arguments["job_id"]
                        .as_str()
                        .filter(|id| !id.is_empty());
                    let status = self.jobs.status(id, &self.render_gate);
                    if id.is_some() {
                        json!({"job": status.job, "stats": status.stats})
                    } else {
                        json!(status)
                    }
                }
                "vw_export_render" => {
                    return self
                        .jobs
                        .export(&self.config, &self.render_gate, ctx, &call.arguments)
                        .await;
                }
                _ => return native::local(&self.config.data_dir, &self.roots, ctx, call).await,
            };
            return Ok(ToolResult {
                ok: true,
                content: vec![payload],
                wrote_targets: vec![],
            });
        }
        let params = tools::tool_call_params(&call.name, ctx, &call.call_id, &call.arguments)
            .map_err(StudioError::Validation)?;
        let permit = if tools::is_render_tool(&call.name) {
            Some(
                self.render_gate
                    .acquire()
                    .await
                    .map_err(|e| StudioError::Message(e.to_string()))?,
            )
        } else {
            None
        };

        let response = self
            .transport
            .call(RpcCall::new(METHOD_STUDIO_CALL_TOOL, params))
            .await
            .map_err(bridge_error)
            .and_then(|value| {
                serde_json::from_value::<ToolResult>(value).map_err(|e| {
                    StudioError::Message(format!("invalid studio/call_tool payload: {e}"))
                })
            });
        if let Some(permit) = permit {
            match &response {
                Ok(result) if result.ok => {
                    if result
                        .content
                        .first()
                        .and_then(|block| block.pointer("/job/status"))
                        .and_then(Value::as_str)
                        == Some("completed")
                    {
                        permit.complete();
                    }
                }
                _ => permit.fail(),
            }
        }
        response
    }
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

    async fn list_tools(&self, ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        self.register_root(&ctx.root_path)?;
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
        if self.mode == ExecutionMode::Native {
            self.register_root(&ctx.root_path)?;
            return native::context(ctx).await;
        }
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
        if self.mode == ExecutionMode::Native && tool == "vw_import_legacy_item" {
            // Imports from different sessions publish into the same host library.
            return vec!["video:legacy-imports".into()];
        }
        tools::lease_keys(tool, args)
    }

    async fn verify_edits(
        &self,
        ctx: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError> {
        if self.mode == ExecutionMode::Native {
            self.register_root(&ctx.root_path)?;
            return native::verify(ctx, targets).await;
        }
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
        self.register_root(&req.root_path)?;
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
mod tests;

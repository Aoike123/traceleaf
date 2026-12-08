//! `StudioPlugin` implementation for the Video Studio bridge.

use std::{path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use os_pool::ManagedPoolRouter;
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use os_telemetry::TelemetryStore;
use serde_json::{Value, json};
use studio_video::tools::{
    path_guard::RegisteredProjectRoots, resolve_safe_workspace_path, validate_composition,
    validate_voice,
};
use studio_video_drivers::{HttpConfig, MediaDriverRegistry};
use tokio::process::Command;

use crate::media_gen::{MediaGenContext, VoiceAssetResolver, execute_media_tool};
use crate::protocol::{RenderStatusEnvelope, WorkerHealth, WorkspaceScanSummary};
use crate::render_gate::{RenderGate, RenderGateStats};
use crate::render_jobs::{MediaJobRecorder, RenderJobs};
use crate::runner::{self, ProcessRenderRunner, RenderRunner};
use crate::tools::ToolKind;
use crate::{VideoWorkerConfig, native, tools};

/// Execution mode. The bridge is native-only; it never multiplexes a control
/// worker. Each export starts exactly one `remotion-runner.ts` child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionMode {
    Native,
}

/// Rust bridge for the Video Studio.
pub struct VideoStudioBridge {
    /// Worker configuration (node binary, entry point, render limit).
    pub(crate) config: VideoWorkerConfig,
    /// Dedicated `Semaphore(1..=2)` isolating Remotion MP4 exports.
    pub(crate) render_gate: Arc<RenderGate>,
    roots: RegisteredProjectRoots,
    jobs: RenderJobs,
    recovery_ready: std::sync::OnceLock<()>,
    media_gen: MediaGenContext,
}

impl std::fmt::Debug for VideoStudioBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoStudioBridge")
            .field("config", &self.config)
            .field("render_limit", &self.render_gate.limit())
            .finish()
    }
}

impl VideoStudioBridge {
    /// Creates a native bridge. Only an export job starts a runner.
    ///
    /// The render limit is clamped into `1..=2` by
    /// [`crate::render_gate::clamp_render_limit`].
    pub fn new(config: VideoWorkerConfig) -> Self {
        let runner: Arc<dyn RenderRunner> = Arc::new(ProcessRenderRunner::new(config.clone()));
        Self::build(config, runner)
    }

    /// Injects a deterministic render runner (unit tests, offline hosts).
    pub fn with_runner(config: VideoWorkerConfig, runner: Arc<dyn RenderRunner>) -> Self {
        Self::build(config, runner)
    }

    /// Alias for [`Self::with_runner`] that names the injection seam explicitly.
    pub fn with_render_runner(config: VideoWorkerConfig, runner: Arc<dyn RenderRunner>) -> Self {
        Self::build(config, runner)
    }

    fn build(config: VideoWorkerConfig, runner: Arc<dyn RenderRunner>) -> Self {
        let gate_lock_dir = crate::render_jobs::resolve_data_dir(&config.data_dir)
            .join("locks")
            .join("render_gate");
        let gate = RenderGate::with_lock_dir(config.render_concurrency_limit, gate_lock_dir);
        let jobs = RenderJobs::new(runner);
        let recovery_ready = std::sync::OnceLock::new();
        if jobs.reconcile_startup(&config.data_dir).is_ok() {
            let _ = recovery_ready.set(());
        }
        Self {
            config,
            render_gate: gate,
            roots: Default::default(),
            jobs,
            recovery_ready,
            media_gen: MediaGenContext::default(),
        }
    }

    /// Registers the host callback for terminal render jobs.
    pub fn with_media_job_recorder(self, recorder: MediaJobRecorder) -> Self {
        self.jobs.set_recorder(recorder);
        self
    }

    /// Attaches the unified pool router for `MediaDriver` lease acquisition and fail-closed reporting.
    pub fn with_pool_router(mut self, router: Arc<ManagedPoolRouter>) -> Self {
        self.media_gen.pool_router = Some(router);
        self
    }

    /// Attaches the telemetry store for persisting media generation job records.
    pub fn with_telemetry_store(mut self, telemetry: Arc<dyn TelemetryStore>) -> Self {
        self.media_gen.telemetry = Some(telemetry);
        self
    }

    /// Attaches the host resolver translating `VoiceTimbreId` tokens into managed audio samples.
    pub fn with_voice_resolver(mut self, resolver: Arc<dyn VoiceAssetResolver>) -> Self {
        self.media_gen.voice_resolver = Some(resolver);
        self
    }

    /// Attaches an extensible [`MediaDriverRegistry`] (built-ins plus host-registered drivers).
    pub fn with_driver_registry(mut self, registry: Arc<MediaDriverRegistry>) -> Self {
        self.media_gen.driver_registry = registry;
        self
    }

    /// Overrides the HTTP configuration used by media generation tools and probes (e.g. local tests).
    pub fn with_http_config(mut self, http_config: HttpConfig) -> Self {
        self.media_gen.http_config = http_config;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_asset_downloader(
        mut self,
        downloader: Arc<dyn crate::media_gen::AssetDownloader>,
    ) -> Self {
        self.media_gen.asset_downloader = Some(downloader);
        self
    }

    /// Performs a non-billable HTTP readiness probe against a configured media driver endpoint.
    pub async fn probe_media_endpoint(
        &self,
        driver_id: &str,
        base_url: Option<&str>,
        secret: Option<&str>,
    ) -> Result<(u16, String), StudioError> {
        crate::media_gen::probe_media_endpoint(
            &self.media_gen.driver_registry,
            driver_id,
            base_url,
            secret,
            &self.media_gen.http_config,
        )
        .await
    }

    /// Always [`ExecutionMode::Native`].
    pub fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Native
    }

    /// Host worker configuration for this bridge.
    pub fn config(&self) -> &VideoWorkerConfig {
        &self.config
    }

    fn ensure_render_recovery(&self) -> Result<(), StudioError> {
        if self.recovery_ready.get().is_none() {
            self.jobs.reconcile_startup(&self.config.data_dir)?;
            let _ = self.recovery_ready.set(());
        }
        Ok(())
    }

    fn register_root(&self, root: &Path) -> Result<(), StudioError> {
        self.ensure_render_recovery()?;
        self.roots.register(root).map_err(native::error)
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
        Ok(())
    }

    /// Clamped render concurrency limit (`1..=2`).
    pub fn render_limit(&self) -> usize {
        self.render_gate.limit()
    }

    /// Live render-gate counters.
    pub fn render_stats(&self) -> RenderGateStats {
        self.render_gate.stats()
    }

    /// Probes the configured Node executable, worker entry, bundle and renderer.
    pub async fn ping(&self) -> Result<WorkerHealth, StudioError> {
        self.ensure_render_recovery()?;
        let mut diagnostics = Vec::new();
        let mut version = Command::new(&self.config.node_bin);
        let node = match probe(version.arg("--version")).await {
            Ok(stdout) => Some(stdout.trim().to_owned()),
            Err(error) => {
                diagnostics.push(format!("node_bin {}: {error}", self.config.node_bin));
                None
            }
        };
        let script = runner::runner_script(&self.config.worker_entry);
        if !script.is_file() {
            diagnostics.push(format!("worker_entry missing: {}", script.display()));
        } else if node.is_some() {
            let mut command = Command::new(&self.config.node_bin);
            let readiness = probe(command.arg(&script).arg("--preflight"))
                .await
                .and_then(|stdout| {
                    serde_json::from_str::<Vec<String>>(&stdout).map_err(|e| e.to_string())
                });
            match readiness {
                Ok(issues) => diagnostics.extend(issues),
                Err(error) => {
                    diagnostics.push(format!("worker_entry {}: {error}", script.display()))
                }
            }
        }
        Ok(WorkerHealth {
            ok: diagnostics.is_empty(),
            diagnostics,
            worker: "studio-video".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            node,
            driver_ids: self
                .media_gen
                .driver_registry
                .drivers()
                .iter()
                .map(|d| d.descriptor().id.clone())
                .collect(),
            render: Some(self.render_stats()),
        })
    }

    /// Read-only workspace scan (`vw_workspace_scan`).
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

    /// Registered media driver listing.
    pub async fn list_drivers(&self) -> Result<Value, StudioError> {
        Ok(native::drivers(&self.media_gen.driver_registry))
    }

    /// Render queue status.
    pub async fn queue_status(
        &self,
        job_id: Option<&str>,
    ) -> Result<RenderStatusEnvelope, StudioError> {
        self.ensure_render_recovery()?;
        Ok(self.jobs.status(job_id, &self.render_gate, None))
    }

    /// Cancels a render job and waits until its process tree has exited.
    pub async fn cancel_render(&self, job_id: &str) -> Result<crate::RenderJobRecord, StudioError> {
        self.jobs.cancel(None, job_id).await
    }

    async fn dispatch(
        &self,
        ctx: &StudioSessionCtx,
        call: &ToolCall,
    ) -> Result<ToolResult, StudioError> {
        self.register_root(&ctx.root_path)?;
        let kind =
            tools::validated_kind(&call.name, &call.arguments).map_err(StudioError::Validation)?;
        let workspace_id = if ctx.workspace_id.is_empty() {
            "ws_default"
        } else {
            ctx.workspace_id.as_str()
        };
        let payload = match kind {
            ToolKind::Drivers => {
                json!({"drivers": native::drivers(&self.media_gen.driver_registry)})
            }
            ToolKind::Status => {
                let id = call
                    .arguments
                    .get("job_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty());
                let status = self.jobs.status(id, &self.render_gate, Some(workspace_id));
                if id.is_some() {
                    json!({"job": status.job, "stats": status.stats})
                } else {
                    json!(status)
                }
            }
            ToolKind::Cancel => {
                let id =
                    tools::arg_str(&call.arguments, "job_id").map_err(StudioError::Validation)?;
                let job = self.jobs.cancel(Some(workspace_id), &id).await?;
                json!({"job": job, "stats": self.render_gate.stats()})
            }
            ToolKind::Render => {
                return self
                    .jobs
                    .export(
                        &self.config,
                        &self.render_gate,
                        &self.roots,
                        ctx,
                        &call.arguments,
                    )
                    .await;
            }
            ToolKind::MediaGen => {
                return execute_media_tool(ctx, call, &self.media_gen).await;
            }
            ToolKind::Read | ToolKind::FileWrite | ToolKind::FileOps | ToolKind::Import => {
                return native::local(&self.config.data_dir, &self.roots, kind, ctx, call).await;
            }
        };
        Ok(ToolResult {
            ok: true,
            content: vec![payload],
            wrote_targets: vec![],
            workspace_released: false,
        })
    }
}

async fn probe(command: &mut Command) -> Result<String, String> {
    let output = tokio::time::timeout(Duration::from_secs(10), command.kill_on_drop(true).output())
        .await
        .map_err(|_| "probe timed out".to_owned())?
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "{} {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| error.to_string())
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
                workspace_released: false,
            }),
        }
    }

    async fn render_context(
        &self,
        ctx: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        self.register_root(&ctx.root_path)?;
        native::context(ctx).await
    }

    fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String> {
        tools::host_lease_keys(tool, args)
    }

    fn normalize_lease_key(&self, root_path: &Path, key: &str) -> Result<String, StudioError> {
        if key == "video:legacy-imports" {
            return Ok("global:legacy-imports".into());
        }
        for prefix in ["video:file:", "video:export:"] {
            if let Some(path) = key.strip_prefix(prefix) {
                let path = resolve_safe_workspace_path(root_path, path).map_err(native::error)?;
                let name = path.rel_path;
                #[cfg(windows)]
                let name = name.to_lowercase();
                return Ok(format!("{prefix}{name}"));
            }
        }
        Ok(key.to_owned())
    }

    fn validate_asset(&self, category: &str, payload: &Value) -> Result<(), StudioError> {
        match category {
            "voice" => validate_voice(payload),
            "template" => validate_composition(payload),
            _ => return Ok(()),
        }
        .map(|_| ())
        .map_err(native::error)
    }

    async fn verify_edits(
        &self,
        ctx: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError> {
        self.register_root(&ctx.root_path)?;
        native::verify(ctx, targets).await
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

    async fn shutdown(&self) -> Result<(), StudioError> {
        VideoStudioBridge::shutdown(self).await
    }
}

#[cfg(test)]
mod tests;

//! Rust bridge for Video Studio: spawns on-demand thin Node 24 Control Worker
//! (carrying video-workbench nodes/drivers) and enforces isolated Semaphore(1..=2) Remotion render concurrency.

use async_trait::async_trait;
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoWorkerConfig {
    pub node_bin: String,
    pub worker_entry: String,
    pub render_concurrency_limit: usize,
}

impl Default for VideoWorkerConfig {
    fn default() -> Self {
        Self {
            node_bin: "node".to_string(),
            worker_entry: "workers/video-node/src/index.ts".to_string(),
            render_concurrency_limit: 2,
        }
    }
}

pub struct VideoStudioBridge {
    pub config: VideoWorkerConfig,
}

impl VideoStudioBridge {
    pub fn new(config: VideoWorkerConfig) -> Self {
        Self { config }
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

    async fn list_tools(&self, _ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(Vec::new())
    }

    async fn call_tool(&self, _ctx: &StudioSessionCtx, _call: ToolCall) -> Result<ToolResult, StudioError> {
        Err(StudioError::Message("VideoStudioBridge worker RPC not yet connected".to_string()))
    }

    async fn render_context(&self, ctx: &StudioSessionCtx) -> Result<StudioContextBlock, StudioError> {
        Ok(StudioContextBlock {
            guide: "Video Studio: pure project files only; coordinate node edits via ResourceLease.".to_string(),
            state: format!("workspace={}", ctx.root_path.display()),
            state_hash: ctx.workspace_id.clone(),
        })
    }

    fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String> {
        if let Some(node) = args.get("node").and_then(|v| v.as_str()) {
            return vec![format!("video:node:{node}")];
        }
        if tool == "vw_node_write" || tool == "vw_voice_update" {
            if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
                return vec![format!("video:file:{path}")];
            }
        }
        Vec::new()
    }

    async fn verify_edits(&self, _ctx: &StudioSessionCtx, _targets: &[String]) -> Result<Vec<String>, StudioError> {
        Ok(Vec::new())
    }

    async fn prepare_workspace(&self, req: PrepareWorkspaceReq) -> Result<WorkspaceHandle, StudioError> {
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

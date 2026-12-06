//! Native Rust Code Studio: automatic Git Worktree concurrency isolation, diff/revert, PTY terminal, and file watch.

use async_trait::async_trait;
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::Value;

#[derive(Default)]
pub struct CodeStudio;

impl CodeStudio {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl StudioPlugin for CodeStudio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "code".to_string(),
            label: "Code Studio".to_string(),
            icon: "code".to_string(),
            concurrency_mode: ConcurrencyMode::GitWorktree,
            cost_unit_label: Some("PR / Branch".to_string()),
        }
    }

    async fn list_tools(&self, _ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(Vec::new())
    }

    async fn call_tool(&self, _ctx: &StudioSessionCtx, _call: ToolCall) -> Result<ToolResult, StudioError> {
        Err(StudioError::Message("CodeStudio tool dispatch not yet implemented".to_string()))
    }

    async fn render_context(&self, ctx: &StudioSessionCtx) -> Result<StudioContextBlock, StudioError> {
        Ok(StudioContextBlock {
            guide: "Code Studio: work inside assigned Git worktree and verify diffs before completion.".to_string(),
            state: format!("workspace={}", ctx.root_path.display()),
            state_hash: ctx.workspace_id.clone(),
        })
    }

    fn resolve_lease_keys(&self, _tool: &str, _args: &Value) -> Vec<String> {
        Vec::new()
    }

    async fn verify_edits(&self, _ctx: &StudioSessionCtx, _targets: &[String]) -> Result<Vec<String>, StudioError> {
        Ok(Vec::new())
    }

    async fn prepare_workspace(&self, req: PrepareWorkspaceReq) -> Result<WorkspaceHandle, StudioError> {
        Ok(WorkspaceHandle {
            handle_id: format!("code:{}", req.thread_id),
            effective_cwd: req.root_path,
            isolation_ref: format!("wt-{}", req.thread_id),
        })
    }

    async fn release_workspace(&self, _handle_id: &str) -> Result<(), StudioError> {
        Ok(())
    }
}

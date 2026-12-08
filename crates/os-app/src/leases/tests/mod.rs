use super::*;

use async_trait::async_trait;

use os_core::time::now_ms;

use os_db::OsDb;

use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioManifest, ToolDef,
    WorkspaceHandle,
};

use serde_json::{Value, json};

struct OkWriteStudio;

#[async_trait]
impl StudioPlugin for OkWriteStudio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "block".into(),
            label: "Block".into(),
            icon: "code".into(),
            concurrency_mode: ConcurrencyMode::ResourceLease,
            cost_unit_label: None,
        }
    }
    async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(vec![])
    }
    fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
        vec!["protected:poison".into()]
    }
    async fn call_tool(
        &self,
        _: &StudioSessionCtx,
        _: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        Ok(ToolResult {
            ok: true,
            content: vec![],
            wrote_targets: vec!["protected:poison".into()],
            workspace_released: false,
        })
    }
    async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
        Ok(())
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

mod lifecycle_and_release;

mod heartbeat_and_cancellation;

mod timeouts_and_takeover;

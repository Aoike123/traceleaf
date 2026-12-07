//! Per-thread Git worktree binding and root-path overlap validation.

use crate::{RuntimeError, error};
use os_core::path_guard::{is_within, resolve_real_root};
use os_studio_sdk::{PrepareWorkspaceReq, StudioPlugin, StudioSessionCtx, WorkspaceHandle};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::Mutex as AsyncMutex;

#[derive(Clone)]
pub(crate) struct WorkspaceBinding {
    pub(super) project: PathBuf,
    pub(super) handle: Arc<AsyncMutex<Option<WorkspaceHandle>>>,
}

impl WorkspaceBinding {
    pub(super) fn new(project: PathBuf) -> Self {
        Self {
            project,
            handle: Arc::new(AsyncMutex::new(None)),
        }
    }

    pub(crate) async fn bind(
        &self,
        ctx: &mut StudioSessionCtx,
        studio: &dyn StudioPlugin,
    ) -> Result<(), RuntimeError> {
        let mut slot = self.handle.lock().await;
        let resolved_cwd = if let Some(handle) = slot.as_ref() {
            resolve_real_root(&handle.effective_cwd).map_err(error)?
        } else {
            let handle = studio
                .prepare_workspace(PrepareWorkspaceReq {
                    root_path: self.project.clone(),
                    thread_id: ctx.thread_id.clone(),
                    workspace_id: ctx.workspace_id.clone(),
                    role_id: ctx.role_id.clone(),
                })
                .await
                .map_err(error)?;
            let project = resolve_real_root(&self.project).map_err(error)?;
            let cwd = resolve_real_root(&handle.effective_cwd).map_err(error)?;
            if is_within(&project, &cwd) || is_within(&cwd, &project) {
                return Err(error("prepared worktree overlaps the project"));
            }
            *slot = Some(handle);
            cwd
        };
        ctx.root_path = resolved_cwd;
        Ok(())
    }

    pub(crate) async fn tool_returned(&self) {
        self.handle.lock().await.take();
    }
}

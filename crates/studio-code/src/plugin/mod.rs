//! `StudioPlugin` implementation for the Code Studio.

mod context;
mod dispatch;
mod shell_calls;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::{Value, json};

use crate::attention::AttentionPort;
use crate::diff::DiffEngine;
use crate::git::GitRunner;
use crate::path_guard::{to_posix, writable_path};
use crate::pty::{CommandPtyRunner, PtyBackend};
use crate::tools;
use crate::worktree::{WorktreeConfig, WorktreeRecord, WorktreeSupervisor};

use self::shell_calls::{
    ShellCall, ShellCalls, ShutdownGate, active_shell_summary, cancel_all_registered,
    cancel_registered,
};

const DEFAULT_SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

async fn run_blocking<T: Send + 'static>(
    label: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, StudioError> {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::spawn_blocking(f)
            .await
            .map_err(|e| StudioError::Message(format!("{label} failed: {e}")))
    } else {
        Ok(f())
    }
}

/// Native Rust Code Studio plugin.
#[derive(Clone)]
pub struct CodeStudio {
    supervisor: Arc<WorktreeSupervisor>,
    pty: Arc<dyn PtyBackend>,
    shells: ShellCalls,
    gate: Arc<ShutdownGate>,
}

impl std::fmt::Debug for CodeStudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeStudio")
            .field("supervisor", &self.supervisor)
            .field("pty_backend", &self.pty.id())
            .finish()
    }
}

impl Default for CodeStudio {
    fn default() -> Self {
        Self::new()
    }
}

impl CodeStudio {
    /// Creates a plugin with the default git runner, OS worktree root and pipes PTY backend.
    pub fn new() -> Self {
        Self {
            supervisor: Arc::new(WorktreeSupervisor::default()),
            pty: Arc::new(CommandPtyRunner::new()),
            shells: ShellCalls::default(),
            gate: Arc::new(ShutdownGate::default()),
        }
    }

    /// Creates a plugin with explicit git runner + worktree configuration.
    pub fn with_config(git: GitRunner, config: WorktreeConfig) -> Self {
        Self {
            supervisor: Arc::new(WorktreeSupervisor::new(git, config)),
            pty: Arc::new(CommandPtyRunner::new()),
            shells: ShellCalls::default(),
            gate: Arc::new(ShutdownGate::default()),
        }
    }

    /// Swaps the PTY backend (e.g. a future `portable-pty` implementation).
    pub fn with_pty_backend(mut self, backend: Box<dyn PtyBackend>) -> Self {
        self.pty = Arc::from(backend);
        self
    }

    /// Installs the governance attention port.
    pub fn with_attention(mut self, port: Arc<dyn AttentionPort>) -> Self {
        Arc::get_mut(&mut self.supervisor)
            .expect("with_attention must be called before sharing CodeStudio")
            .set_attention(port);
        self
    }

    /// Read-only access to the worktree supervisor.
    pub fn supervisor(&self) -> &WorktreeSupervisor {
        &self.supervisor
    }

    /// Backend id of the installed PTY implementation.
    pub fn pty_backend_id(&self) -> &'static str {
        self.pty.id()
    }

    /// Cancels in-flight calls and drains PTY sessions up to `timeout`.
    ///
    /// If draining or process reaping times out, worktree locks are intentionally retained
    /// and an error reporting the un-reaped processes is returned.
    pub async fn shutdown_with_timeout(&self, timeout: Duration) -> Result<(), StudioError> {
        // 1. Close admission immediately so no new tool/shell/workspace calls enter.
        self.gate.begin_shutdown();

        // 2. Cancel & drain all in-flight one-shot `code_shell` tasks and other admitted calls,
        //    then terminate any spawned PTY sessions, and ONLY THEN release worktrees.
        let gate = self.gate.clone();
        let shells = self.shells.clone();
        let pty = self.pty.clone();
        let supervisor = self.supervisor.clone();
        run_blocking("code shutdown task", move || {
            let deadline = Instant::now() + timeout;
            cancel_all_registered(&shells)?;
            let gate_budget = deadline.saturating_duration_since(Instant::now());
            if let Err(remaining) = gate.wait_all_drained_timeout(gate_budget) {
                let active = active_shell_summary(&shells);
                return Err(StudioError::Message(format!(
                    "code studio shutdown timed out draining {remaining} in-flight call(s); worktree locks retained; active shells: [{}]",
                    active.join(", ")
                )));
            }
            let pty_budget = deadline.saturating_duration_since(Instant::now());
            if let Err(err) = pty.shutdown_bounded(pty_budget) {
                return Err(StudioError::Message(format!(
                    "code studio shutdown timed out draining PTY sessions; worktree locks retained: {err}"
                )));
            }
            if let Err(err) = supervisor.release_all_with_deadline(deadline) {
                return Err(StudioError::Message(format!(
                    "code studio shutdown timed out releasing worktrees; locks retained: {err}"
                )));
            }
            Ok::<(), StudioError>(())
        })
        .await??;
        Ok(())
    }

    fn release_after_reap(
        &self,
        handle_id: &str,
    ) -> crate::error::CodeResult<crate::worktree::ReleaseOutcome> {
        let deadline = Instant::now() + DEFAULT_SHUTDOWN_DRAIN_TIMEOUT;
        let thread = handle_id.strip_prefix("code:").unwrap_or(handle_id);
        let _release = self.shells.begin_release(thread, deadline)?;
        if let Some(record) = self.supervisor.record(handle_id) {
            self.pty.reap_workspace(
                handle_id,
                &record.worktree_path,
                deadline.saturating_duration_since(Instant::now()),
            )?;
        }
        self.supervisor
            .release_with_deadline(handle_id, Some(deadline))
    }

    fn effective_cwd(&self, ctx: &StudioSessionCtx) -> PathBuf {
        tools::resolve_cwd(ctx, |thread_id, root| {
            self.supervisor.effective_cwd(thread_id, root)
        })
    }

    fn record(&self, ctx: &StudioSessionCtx) -> Option<WorktreeRecord> {
        self.supervisor.record_for_thread(&ctx.thread_id)
    }

    fn handle_id(ctx: &StudioSessionCtx) -> String {
        format!("code:{}", ctx.thread_id)
    }

    fn diff_engine(&self) -> &DiffEngine {
        self.supervisor.diff()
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
        Ok(tools::tool_defs())
    }

    async fn call_tool(
        &self,
        ctx: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        let admission = self.gate.try_enter()?;
        let this = self.clone();
        let ctx = ctx.clone();
        let tool_name = call.name.clone();
        let shell = (call.name == "code_shell")
            .then(|| {
                ShellCall::register(&self.shells, (ctx.thread_id.clone(), call.call_id.clone()))
            })
            .transpose()?;
        if self.gate.is_shutting_down() {
            if let Some(shell) = &shell {
                shell.token().cancel();
            }
            return Err(StudioError::Message(
                "code studio is shutting down; new calls are rejected".into(),
            ));
        }
        let outcome = run_blocking("code tool task", move || {
            let _admission = admission;
            this.dispatch(&ctx, &call, shell.as_ref())
        })
        .await?;
        match outcome {
            Ok(result) => Ok(result),
            Err(err)
                if matches!(
                    tool_name.as_str(),
                    "code_write" | "code_edit" | "code_revert" | "code_shell"
                ) =>
            {
                Err(err.into())
            }
            Err(err) => Ok(ToolResult {
                ok: false,
                content: vec![json!({
                    "error": err.to_string(),
                    "kind": err.kind(),
                    "tool": tool_name,
                })],
                wrote_targets: Vec::new(),
                workspace_released: false,
            }),
        }
    }

    async fn cancel_tool(&self, ctx: &StudioSessionCtx, call_id: &str) -> Result<(), StudioError> {
        let key = (ctx.thread_id.clone(), call_id.to_owned());
        cancel_registered(&self.shells, &key)
    }

    async fn render_context(
        &self,
        ctx: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        let admission = self.gate.try_enter()?;
        let this = self.clone();
        let ctx = ctx.clone();
        run_blocking("code context task", move || {
            let _admission = admission;
            let cwd = this.effective_cwd(&ctx);
            let (state, state_hash) = this.context_state(&ctx, &cwd);
            Ok(StudioContextBlock {
                guide:
                    "Code Studio: work inside assigned Git worktree and verify diffs before completion."
                        .to_string(),
                state,
                state_hash,
            })
        })
        .await?
    }

    fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String> {
        if matches!(tool, "code_write" | "code_edit" | "code_revert")
            && let Some(path) = args["path"].as_str().filter(|s| Path::new(s).is_absolute())
        {
            // Absolute and relative spellings of the same worktree file need the same lease.
            for record in self.supervisor.records() {
                if let Ok((root, file)) = writable_path(&record.worktree_path, path)
                    && let Ok(rel) = file.strip_prefix(&root)
                {
                    return tools::lease_keys(tool, &json!({ "path": to_posix(rel) }));
                }
            }
            return vec![];
        }
        tools::lease_keys(tool, args)
    }

    async fn verify_edits(
        &self,
        ctx: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError> {
        let admission = self.gate.try_enter()?;
        let this = self.clone();
        let ctx = ctx.clone();
        let targets = targets.to_vec();
        run_blocking("code verify_edits task", move || {
            let _admission = admission;
            this.verify_edits_sync(&ctx, &targets)
        })
        .await?
    }

    async fn prepare_workspace(
        &self,
        req: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError> {
        let admission = self.gate.try_enter()?;
        let supervisor = self.supervisor.clone();
        run_blocking("prepare_workspace task", move || {
            let _admission = admission;
            Ok(supervisor.prepare(&req)?)
        })
        .await?
    }

    async fn release_workspace(&self, handle_id: &str) -> Result<(), StudioError> {
        let studio = self.clone();
        let handle_id = handle_id.to_owned();
        run_blocking("release_workspace task", move || {
            studio.release_after_reap(&handle_id)?;
            Ok(())
        })
        .await?
    }

    async fn shutdown(&self) -> Result<(), StudioError> {
        self.shutdown_with_timeout(DEFAULT_SHUTDOWN_DRAIN_TIMEOUT)
            .await
    }
}

#[cfg(test)]
mod tests;

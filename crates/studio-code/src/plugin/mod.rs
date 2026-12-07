//! `StudioPlugin` implementation for the Code Studio.

mod context;
mod dispatch;
mod shell_calls;

use std::path::{Path, PathBuf};
use std::sync::Arc;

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

use self::shell_calls::{ShellCall, ShellCalls, cancel_registered};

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
        }
    }

    /// Creates a plugin with explicit git runner + worktree configuration.
    pub fn with_config(git: GitRunner, config: WorktreeConfig) -> Self {
        Self {
            supervisor: Arc::new(WorktreeSupervisor::new(git, config)),
            pty: Arc::new(CommandPtyRunner::new()),
            shells: ShellCalls::default(),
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
        let this = self.clone();
        let ctx = ctx.clone();
        let tool_name = call.name.clone();
        let shell = (call.name == "code_shell")
            .then(|| {
                ShellCall::register(&self.shells, (ctx.thread_id.clone(), call.call_id.clone()))
            })
            .transpose()?;
        let outcome = run_blocking("code tool task", move || {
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
        let this = self.clone();
        let ctx = ctx.clone();
        run_blocking("code context task", move || {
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
        let this = self.clone();
        let ctx = ctx.clone();
        let targets = targets.to_vec();
        run_blocking("code verify_edits task", move || {
            this.verify_edits_sync(&ctx, &targets)
        })
        .await?
    }

    async fn prepare_workspace(
        &self,
        req: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError> {
        let supervisor = self.supervisor.clone();
        run_blocking("prepare_workspace task", move || {
            Ok(supervisor.prepare(&req)?)
        })
        .await?
    }

    async fn release_workspace(&self, handle_id: &str) -> Result<(), StudioError> {
        let supervisor = self.supervisor.clone();
        let handle_id = handle_id.to_owned();
        run_blocking("release_workspace task", move || {
            supervisor.release(&handle_id)?;
            Ok(())
        })
        .await?
    }

    async fn shutdown(&self) -> Result<(), StudioError> {
        let supervisor = self.supervisor.clone();
        let pty = self.pty.clone();
        run_blocking("code shutdown task", move || {
            supervisor.release_all();
            pty.shutdown();
        })
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> StudioSessionCtx {
        StudioSessionCtx {
            studio_id: "code".into(),
            workspace_id: "ws-1".into(),
            root_path: std::env::temp_dir(),
            thread_id: "thr-1".into(),
            role_id: "architect".into(),
            focus_json: None,
        }
    }

    #[test]
    fn manifest_is_unchanged() {
        let studio = CodeStudio::new();
        let manifest = studio.manifest();
        assert_eq!(manifest.id, "code");
        assert_eq!(manifest.label, "Code Studio");
        assert_eq!(manifest.icon, "code");
        assert_eq!(manifest.concurrency_mode, ConcurrencyMode::GitWorktree);
        assert_eq!(manifest.cost_unit_label.as_deref(), Some("PR / Branch"));
    }

    #[test]
    fn default_backend_is_the_pipes_runner() {
        assert_eq!(CodeStudio::new().pty_backend_id(), "command-pipes");
    }

    #[tokio::test]
    async fn pending_shell_cancellation_is_scoped_to_the_thread_and_call() {
        let studio = CodeStudio::new();
        let ctx = ctx();
        let key = (ctx.thread_id.clone(), "shared".to_owned());
        let first = ShellCall::register(&studio.shells, key.clone()).unwrap();
        let sibling =
            ShellCall::register(&studio.shells, (ctx.thread_id.clone(), "other".into())).unwrap();
        let other_thread =
            ShellCall::register(&studio.shells, ("other".into(), "shared".into())).unwrap();
        studio.cancel_tool(&ctx, "shared").await.unwrap();
        let spec = crate::pty::PtySpawnSpec::new("unused", ctx.root_path);
        let err = studio
            .pty
            .run_cancellable(&spec, first.token())
            .unwrap_err();
        assert!(err.to_string().contains("cancelled"));
        sibling.token().check().unwrap();
        other_thread.token().check().unwrap();
        drop(first);
        ShellCall::register(&studio.shells, key)
            .unwrap()
            .token()
            .check()
            .unwrap();
    }

    #[test]
    fn lease_keys_delegate_to_tools() {
        let studio = CodeStudio::new();
        let keys = studio.resolve_lease_keys("code_edit", &json!({ "path": "src/a.rs" }));
        assert_eq!(keys, vec!["code:file:src/a.rs"]);
        assert!(
            studio
                .resolve_lease_keys("code_read", &json!({ "path": "a.rs" }))
                .is_empty()
        );
    }

    #[test]
    fn handle_id_matches_supervisor() {
        assert_eq!(CodeStudio::handle_id(&ctx()), "code:thr-1");
    }

    #[test]
    fn unknown_tool_is_reported_as_invalid_argument() {
        let studio = CodeStudio::new();
        let call = ToolCall {
            call_id: "c1".into(),
            name: "code_nope".into(),
            arguments: json!({}),
        };
        let err = studio.dispatch(&ctx(), &call, None).unwrap_err();
        assert_eq!(err.kind(), "invalid_argument");
    }

    #[test]
    fn with_config_keeps_supervisor_config() {
        let studio = CodeStudio::with_config(
            GitRunner::default(),
            WorktreeConfig {
                root: std::env::temp_dir().join("meridian-worktrees-test"),
                ..Default::default()
            },
        );
        assert!(
            studio
                .supervisor()
                .config()
                .root
                .ends_with("meridian-worktrees-test")
        );
    }

    #[tokio::test]
    async fn poisoned_shell_registry_returns_error_instead_of_panicking() {
        let studio = CodeStudio::new();
        let ctx = ctx();
        let kept = ShellCall::register(&studio.shells, (ctx.thread_id.clone(), "kept".into()))
            .expect("register before poison");

        let shells = studio.shells.clone();
        let handle = std::thread::spawn(move || {
            let _guard = shells.lock().unwrap();
            panic!("intentional registry poison");
        });
        assert!(handle.join().is_err());

        let err = ShellCall::register(&studio.shells, (ctx.thread_id.clone(), "new".into()))
            .err()
            .expect("poisoned register must return Err");
        assert!(err.to_string().contains("poisoned"));

        let cancel_err = studio
            .cancel_tool(&ctx, "kept")
            .await
            .expect_err("poisoned cancel_tool must return Err");
        assert!(cancel_err.to_string().contains("poisoned"));

        // Dropping an existing ShellCall recovers poison without panicking in Drop.
        drop(kept);
    }

    #[test]
    fn dispatch_code_shell_without_registration_returns_invalid_argument() {
        let dir = std::env::temp_dir().join(format!(
            "meridian-plugin-shell-reg-{}-{}",
            std::process::id(),
            crate::worktree::now_ms()
        ));
        let repo_dir = dir.join("repo");
        let wt_root = dir.join("wt-root");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::create_dir_all(&wt_root).unwrap();
        let git = GitRunner::default();
        git.run_ok(&repo_dir, ["init"]).unwrap();

        let studio = CodeStudio::with_config(
            git,
            WorktreeConfig {
                root: wt_root,
                ..Default::default()
            },
        );
        let ctx = StudioSessionCtx {
            studio_id: "code".into(),
            workspace_id: "ws-1".into(),
            root_path: repo_dir.clone(),
            thread_id: "thr-unreg".into(),
            role_id: "architect".into(),
            focus_json: None,
        };
        studio
            .supervisor()
            .prepare(&PrepareWorkspaceReq {
                workspace_id: ctx.workspace_id.clone(),
                root_path: repo_dir,
                thread_id: ctx.thread_id.clone(),
                role_id: ctx.role_id.clone(),
            })
            .unwrap();

        let call = ToolCall {
            call_id: "c-shell".into(),
            name: "code_shell".into(),
            arguments: json!({ "command": "echo hi" }),
        };
        let err = studio.dispatch(&ctx, &call, None).unwrap_err();
        assert_eq!(err.kind(), "invalid_argument");

        let _ = studio.supervisor().release_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_lease_keys_handles_unmatched_absolute_path_without_panicking() {
        let studio = CodeStudio::new();
        let outside = std::env::temp_dir().join("outside-worktree/file.rs");
        let keys = studio.resolve_lease_keys(
            "code_write",
            &json!({ "path": outside.to_string_lossy().to_string() }),
        );
        assert!(keys.is_empty());
    }

    #[tokio::test]
    async fn shutdown_completes_cleanly() {
        let studio = CodeStudio::new();
        studio.shutdown().await.unwrap();
    }
}

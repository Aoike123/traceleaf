//! `StudioPlugin` implementation for the Code Studio.

use async_trait::async_trait;
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::{Value, json};
use std::collections::{HashMap, hash_map::Entry};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::attention::AttentionPort;
use crate::diff::{DiffEngine, DiffOptions, MergeState};
use crate::error::{CodeError, CodeResult};
use crate::git::GitRunner;
use crate::hash::StableHasher;
use crate::path_guard::{assert_within_root, to_posix};
use crate::pty::{CommandPtyRunner, PtyBackend, PtyCancellation};
use crate::tools;
use crate::worktree::{WorktreeConfig, WorktreeRecord, WorktreeSupervisor};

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

type ShellCalls = Arc<Mutex<HashMap<(String, String), Arc<PtyCancellation>>>>;

struct ShellCall {
    calls: ShellCalls,
    key: (String, String),
    cancel: Arc<PtyCancellation>,
}

impl ShellCall {
    fn register(calls: &ShellCalls, key: (String, String)) -> Result<Self, StudioError> {
        let mut live = calls.lock().unwrap();
        let Entry::Vacant(entry) = live.entry(key.clone()) else {
            return Err(StudioError::Validation(
                "shell call ID is already running".into(),
            ));
        };
        let cancel = Arc::new(PtyCancellation::default());
        entry.insert(cancel.clone());
        Ok(Self {
            calls: calls.clone(),
            key,
            cancel,
        })
    }
}

impl Drop for ShellCall {
    fn drop(&mut self) {
        self.calls.lock().unwrap().remove(&self.key);
    }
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
            shells: Default::default(),
        }
    }

    /// Creates a plugin with explicit git runner + worktree configuration.
    pub fn with_config(git: GitRunner, config: WorktreeConfig) -> Self {
        Self {
            supervisor: Arc::new(WorktreeSupervisor::new(git, config)),
            pty: Arc::new(CommandPtyRunner::new()),
            shells: Default::default(),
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

    fn dispatch(
        &self,
        ctx: &StudioSessionCtx,
        call: &ToolCall,
        shell: Option<&ShellCall>,
    ) -> CodeResult<ToolResult> {
        let cwd = if matches!(
            call.name.as_str(),
            "code_edit" | "code_write" | "code_revert" | "code_shell"
        ) {
            let record = self
                .record(ctx)
                .ok_or_else(|| CodeError::InvalidArgument("workspace is not prepared".into()))?;
            crate::path_guard::resolve_real_root(&record.worktree_path)?
        } else {
            self.effective_cwd(ctx)
        };
        let args = &call.arguments;
        match call.name.as_str() {
            "code_read" => self.call_read(&cwd, args),
            "code_edit" => self.call_edit(&cwd, args),
            "code_write" => self.call_write(&cwd, args),
            "code_shell" => {
                self.call_shell(&cwd, args, &shell.expect("registered shell call").cancel)
            }
            "code_revert" => self.call_revert(ctx, &cwd, args),
            "code_diff" => self.call_diff(ctx, &cwd, args),
            "code_worktree" => self.call_worktree(ctx, args),
            other => Err(CodeError::InvalidArgument(format!(
                "unknown code tool: {other}"
            ))),
        }
    }

    fn call_read(&self, cwd: &Path, args: &Value) -> CodeResult<ToolResult> {
        let path = tools::arg_str(args, "path")?;
        let out = tools::read_file(
            cwd,
            &path,
            tools::arg_u64(args, "start_line"),
            tools::arg_u64(args, "end_line"),
            tools::arg_u64(args, "max_bytes"),
        )?;
        Ok(ToolResult {
            ok: true,
            content: vec![out.to_json()],
            wrote_targets: Vec::new(),
            workspace_released: false,
        })
    }

    fn call_edit(&self, cwd: &Path, args: &Value) -> CodeResult<ToolResult> {
        let path = tools::arg_str(args, "path")?;
        let old = tools::arg_str(args, "old_string")?;
        let new = tools::arg_str(args, "new_string")?;
        let replace_all = tools::arg_bool(args, "replace_all", false);
        let out = tools::edit_file(cwd, &path, &old, &new, replace_all)?;
        Ok(ToolResult {
            ok: true,
            content: vec![out.to_json()],
            wrote_targets: vec![out.path],
            workspace_released: false,
        })
    }

    fn call_write(&self, cwd: &Path, args: &Value) -> CodeResult<ToolResult> {
        let path = tools::arg_str(args, "path")?;
        let content = tools::arg_str(args, "content")?;
        let create_parents = tools::arg_bool(args, "create_parents", true);
        let out = tools::write_file(cwd, &path, &content, create_parents)?;
        Ok(ToolResult {
            ok: true,
            content: vec![out.to_json()],
            wrote_targets: vec![out.path],
            workspace_released: false,
        })
    }

    fn call_shell(
        &self,
        cwd: &Path,
        args: &Value,
        cancel: &PtyCancellation,
    ) -> CodeResult<ToolResult> {
        let command = tools::arg_str(args, "command")?;
        let run_cwd = match tools::arg_str_opt(args, "cwd") {
            Some(rel) => tools::guarded_path(cwd, &rel)?,
            None => cwd.to_path_buf(),
        };
        crate::pty::ensure_cwd(&run_cwd)?;
        let spec = tools::shell_spec(&run_cwd, &command, tools::arg_u64(args, "timeout_secs"))?;
        let out = self.pty.run_cancellable(&spec, cancel)?;
        let ok = out.ok;
        let mut content = out.to_json();
        content["command"] = Value::String(command);
        content["cwd"] = Value::String(to_posix(&run_cwd));
        content["backend"] = Value::String(self.pty.id().to_string());
        Ok(ToolResult {
            ok,
            content: vec![content],
            wrote_targets: vec![tools::arg_str_opt(args, "cwd").unwrap_or_else(|| ".".into())],
            workspace_released: false,
        })
    }

    fn resolve_revert_base(&self, cwd: &Path, base_ref: &str) -> String {
        let trimmed = base_ref.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("HEAD") {
            return "HEAD".to_string();
        }
        let git = self.diff_engine().git();
        if let Ok(base_oid) = git.run_ok(
            cwd,
            [
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{trimmed}^{{commit}}"),
            ],
        ) {
            let base_oid = base_oid.trim();
            if let Ok(mb) = git.run_ok(cwd, ["merge-base", "HEAD", base_oid]) {
                let mb = mb.trim();
                if !mb.is_empty() {
                    return mb.to_string();
                }
            }
            return base_oid.to_string();
        }
        "HEAD".to_string()
    }

    fn call_revert(
        &self,
        ctx: &StudioSessionCtx,
        cwd: &Path,
        args: &Value,
    ) -> CodeResult<ToolResult> {
        let base_ref = match tools::arg_str_opt(args, "base_ref") {
            Some(explicit) if !explicit.trim().is_empty() => explicit,
            _ => match self.record(ctx) {
                Some(record) => self.resolve_revert_base(cwd, &record.base_ref),
                None => "HEAD".to_string(),
            },
        };
        let report =
            self.diff_engine()
                .revert_file(cwd, &base_ref, &tools::arg_str(args, "path")?)?;
        Ok(ToolResult {
            ok: true,
            content: vec![
                json!({"revert":{"path":report.file_path,"outcome":report.outcome.as_str(),"tracked_in_base":report.tracked_in_base}}),
            ],
            wrote_targets: vec![report.file_path],
            workspace_released: false,
        })
    }

    fn call_diff(
        &self,
        ctx: &StudioSessionCtx,
        cwd: &Path,
        args: &Value,
    ) -> CodeResult<ToolResult> {
        let record = self.record(ctx);
        let (worktree_id, branch, base_ref) = match &record {
            Some(r) => (
                r.isolation_ref.clone(),
                r.branch.clone(),
                r.base_ref.clone(),
            ),
            None => (
                format!("wt-{}", ctx.thread_id),
                self.supervisor
                    .diff()
                    .git()
                    .current_branch(cwd)
                    .unwrap_or_else(|| "HEAD".to_string()),
                "HEAD".to_string(),
            ),
        };

        let mut content = Vec::new();
        if args.get("revert_path").is_some() {
            return Err(CodeError::InvalidArgument(
                "use code_revert to restore a file".into(),
            ));
        }
        if let Some(filter) = tools::arg_str_opt(args, "path") {
            assert_within_root(cwd, &filter)?;
        }

        let opts = tools::diff_options(args);
        let mut diff = self
            .diff_engine()
            .collect(cwd, &worktree_id, &branch, &base_ref, &opts)?;
        if let Some(filter) = tools::arg_str_opt(args, "path") {
            let normalized = filter.replace('\\', "/");
            diff.files.retain(|f| f.file_path == normalized);
        }
        content.push(diff.to_json());

        let conflicted = self.diff_engine().conflicted_files(cwd);
        content.push(json!({ "conflicted": conflicted }));

        Ok(ToolResult {
            ok: true,
            content,
            wrote_targets: Vec::new(),
            workspace_released: false,
        })
    }

    fn call_worktree(&self, ctx: &StudioSessionCtx, args: &Value) -> CodeResult<ToolResult> {
        let action = tools::arg_str_opt(args, "action").unwrap_or_else(|| "status".to_string());
        let handle = Self::handle_id(ctx);
        match action.as_str() {
            "status" => {
                let status = self.supervisor.status(&handle)?;
                Ok(ToolResult {
                    ok: true,
                    content: vec![status],
                    wrote_targets: Vec::new(),
                    workspace_released: false,
                })
            }
            "prepare" => {
                let req = PrepareWorkspaceReq {
                    workspace_id: ctx.workspace_id.clone(),
                    root_path: self
                        .record(ctx)
                        .map(|r| r.repo_root)
                        .unwrap_or_else(|| ctx.root_path.clone()),
                    thread_id: ctx.thread_id.clone(),
                    role_id: ctx.role_id.clone(),
                };
                let created = self.supervisor.prepare(&req)?;
                Ok(ToolResult {
                    ok: true,
                    content: vec![json!({
                        "handle_id": created.handle_id,
                        "effective_cwd": to_posix(&created.effective_cwd),
                        "isolation_ref": created.isolation_ref,
                    })],
                    wrote_targets: Vec::new(),
                    workspace_released: false,
                })
            }
            "release" => {
                let outcome = self.supervisor.release(&handle)?;
                Ok(ToolResult {
                    ok: true,
                    content: vec![tools::release_json(outcome)],
                    wrote_targets: Vec::new(),
                    workspace_released: true,
                })
            }
            "merge_check" => {
                let target = tools::arg_str_opt(args, "target_branch")
                    .unwrap_or_else(|| self.supervisor.diff().git().default_branch(&ctx.root_path));
                let state = self.supervisor.check_merge(&handle, &target)?;
                Ok(ToolResult {
                    ok: state.is_clean(),
                    content: vec![json!({
                        "target_branch": target,
                        "state": state.kind(),
                        "conflicts": state.conflicts(),
                    })],
                    wrote_targets: Vec::new(),
                    workspace_released: false,
                })
            }
            "merge" => {
                let target = tools::arg_str_opt(args, "target_branch")
                    .unwrap_or_else(|| self.supervisor.diff().git().default_branch(&ctx.root_path));
                let report = self.supervisor.merge(&handle, &target)?;
                Ok(ToolResult {
                    ok: true,
                    content: vec![report.to_json()],
                    wrote_targets: Vec::new(),
                    workspace_released: false,
                })
            }
            "list" => Ok(ToolResult {
                ok: true,
                content: vec![json!({
                    "worktrees": self.supervisor.records().iter().map(WorktreeRecord::to_json).collect::<Vec<_>>(),
                })],
                wrote_targets: Vec::new(),
                workspace_released: false,
            }),
            other => Err(CodeError::InvalidArgument(format!(
                "unknown code_worktree action: {other}"
            ))),
        }
    }

    fn context_state(&self, ctx: &StudioSessionCtx, cwd: &Path) -> (String, String) {
        let record = self.record(ctx);
        let (worktree_id, branch, base_ref) = match &record {
            Some(r) => (
                r.isolation_ref.clone(),
                r.branch.clone(),
                r.base_ref.clone(),
            ),
            None => (
                format!("wt-{}", ctx.thread_id),
                "HEAD".to_string(),
                "HEAD".to_string(),
            ),
        };

        let diff = self
            .diff_engine()
            .collect(
                cwd,
                &worktree_id,
                &branch,
                &base_ref,
                &DiffOptions {
                    scope: crate::diff::DiffScope::Worktree,
                    max_files: 200,
                    max_hunk_bytes: 0,
                },
            )
            .unwrap_or_default();

        let conflicted = self.diff_engine().conflicted_files(cwd);
        let mut hasher = StableHasher::new();
        hasher.update_str(&worktree_id);
        hasher.update_str(&branch);
        for file in &diff.files {
            hasher.update_str(&file.file_path);
            hasher.update_u64(u64::from(file.additions));
            hasher.update_u64(u64::from(file.deletions));
        }
        for path in &conflicted {
            hasher.update_str(path);
        }
        let state_hash = hasher.finish();

        let state = format!(
            "workspace={} cwd={} branch={} base={} changed_files={} +{} -{} conflicts={}",
            ctx.root_path.display(),
            cwd.display(),
            branch,
            base_ref,
            diff.files.len(),
            diff.total_additions(),
            diff.total_deletions(),
            conflicted.len()
        );
        (state, state_hash)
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
        let call = self.shells.lock().unwrap().get(&key).cloned();
        if let Some(call) = call {
            call.cancel();
        }
        Ok(())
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
                if let Ok((root, file)) =
                    crate::path_guard::writable_path(&record.worktree_path, path)
                {
                    return tools::lease_keys(
                        tool,
                        &json!({"path":to_posix(file.strip_prefix(root).unwrap())}),
                    );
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
            let cwd = this.effective_cwd(&ctx);
            let mut issues: Vec<String> = Vec::new();

            for target in &targets {
                if target.trim().is_empty() {
                    issues.push("empty write target".to_string());
                    continue;
                }
                if let Err(err) = assert_within_root(&cwd, target) {
                    issues.push(format!("{target}: {err}"));
                }
            }

            for path in this.diff_engine().conflicted_files(&cwd) {
                issues.push(format!("unresolved merge conflict in {path}"));
            }

            if let Some(record) = this.record(&ctx) {
                let target_branch = this
                    .supervisor
                    .diff()
                    .git()
                    .default_branch(&record.repo_root);
                let state = this
                    .supervisor
                    .check_merge(&record.handle_id, &target_branch)?;
                if let MergeState::Conflicted(conflicts) = &state {
                    for path in conflicts {
                        issues.push(format!(
                            "merge conflict predicted for {path} ({} → {target_branch})",
                            record.branch
                        ));
                    }
                }
            }

            Ok(issues)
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
        run_blocking("code shutdown task", move || {
            supervisor.release_all();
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
            .run_cancellable(&spec, &first.cancel)
            .unwrap_err();
        assert!(err.to_string().contains("cancelled"));
        sibling.cancel.check().unwrap();
        other_thread.cancel.check().unwrap();
        drop(first);
        ShellCall::register(&studio.shells, key)
            .unwrap()
            .cancel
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
}

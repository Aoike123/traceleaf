use std::path::Path;

use os_studio_sdk::{PrepareWorkspaceReq, StudioSessionCtx, ToolCall, ToolResult};
use serde_json::{Value, json};

use crate::error::{CodeError, CodeResult};
use crate::path_guard::{assert_within_root, resolve_real_root, to_posix};
use crate::pty::{PtyCancellation, ensure_cwd};
use crate::tools;
use crate::worktree::WorktreeRecord;

use super::CodeStudio;
use super::shell_calls::ShellCall;

impl CodeStudio {
    pub(super) fn dispatch(
        &self,
        ctx: &StudioSessionCtx,
        call: &ToolCall,
        shell: Option<&ShellCall>,
    ) -> CodeResult<ToolResult> {
        if self.gate.is_shutting_down() {
            return Err(CodeError::Conflict(
                "code studio is shutting down; new calls are rejected".into(),
            ));
        }
        let cwd = if matches!(
            call.name.as_str(),
            "code_edit" | "code_write" | "code_revert" | "code_shell"
        ) {
            let record = self
                .record(ctx)
                .ok_or_else(|| CodeError::InvalidArgument("workspace is not prepared".into()))?;
            resolve_real_root(&record.worktree_path)?
        } else {
            self.effective_cwd(ctx)
        };
        let args = &call.arguments;
        match call.name.as_str() {
            "code_read" => self.call_read(&cwd, args),
            "code_edit" => self.call_edit(&cwd, args),
            "code_write" => self.call_write(&cwd, args),
            "code_shell" => {
                let Some(shell) = shell else {
                    return Err(CodeError::InvalidArgument(
                        "missing shell call registration".into(),
                    ));
                };
                self.call_shell(&cwd, args, shell.token())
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
        ensure_cwd(&run_cwd)?;
        let spec = tools::shell_spec(&run_cwd, &command, tools::arg_u64(args, "timeout_secs"))?;
        let out = self.pty.run_cancellable(&spec, cancel)?;
        let ok = out.ok;
        let mut content = out.to_json();
        content["command"] = Value::String(command);
        content["cwd"] = Value::String(to_posix(&run_cwd));
        content["backend"] = Value::String(self.pty.id().to_string());
        content["interactive_pty"] = Value::Bool(self.pty.capabilities().interactive_pty);
        Ok(ToolResult {
            ok,
            content: vec![content],
            wrote_targets: vec![tools::arg_str_opt(args, "cwd").unwrap_or_else(|| ".".into())],
            workspace_released: false,
        })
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
}

use std::sync::PoisonError;

use crate::attention::MergeConflictReport;
use crate::diff::MergeState;
use crate::error::{CodeError, CodeResult};

use super::supervisor::WorktreeSupervisor;
use super::types::{MergeReport, now_ms};

impl WorktreeSupervisor {
    /// Non-destructive merge probe; raises a `merge_conflict` attention item on conflict.
    pub fn check_merge(&self, handle_id: &str, target_branch: &str) -> CodeResult<MergeState> {
        let record = self
            .record(handle_id)
            .ok_or_else(|| CodeError::NotFound(format!("unknown worktree handle: {handle_id}")))?;
        let state = self
            .diff
            .merge_state(&record.repo_root, target_branch, &record.branch);
        if let MergeState::Conflicted(conflicts) = &state {
            let report = MergeConflictReport {
                id: format!("code:merge:{}", record.isolation_ref),
                studio_id: "code".to_string(),
                workspace_id: record.workspace_id.clone(),
                thread_id: record.thread_id.clone(),
                target_branch: target_branch.to_string(),
                source_branch: record.branch.clone(),
                conflicts: conflicts.clone(),
                created_at_ms: now_ms(),
            };
            self.attention.enqueue(report.to_attention_item())?;
        }
        Ok(state)
    }

    /// Runs `check_merge` first, verifies both worktree and target repository are clean,
    /// and safely merges the worktree branch into `target_branch` when clean.
    pub fn merge(&self, handle_id: &str, target_branch: &str) -> CodeResult<MergeReport> {
        let target_branch = target_branch.trim();
        if target_branch.is_empty() || target_branch.starts_with('-') {
            return Err(CodeError::InvalidArgument(
                "invalid target_branch for merge".into(),
            ));
        }

        let op_mutex = self.op_lock(handle_id);
        let _op_guard = op_mutex.lock().unwrap_or_else(PoisonError::into_inner);

        let record = self
            .record(handle_id)
            .ok_or_else(|| CodeError::NotFound(format!("unknown worktree handle: {handle_id}")))?;
        if !record.git_worktree {
            return Err(CodeError::Conflict(
                "cannot merge an unborn repository worktree".into(),
            ));
        }
        if record.branch.starts_with('-') {
            return Err(CodeError::InvalidArgument(
                "invalid source worktree branch".into(),
            ));
        }
        if target_branch == record.branch {
            return Err(CodeError::InvalidArgument(
                "cannot merge worktree branch into itself".into(),
            ));
        }

        // Fail closed if the worktree has uncommitted changes that would be left behind.
        let wt_status = self.git.run_ok(
            &record.worktree_path,
            [
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
        )?;
        if !wt_status.is_empty() {
            return Err(CodeError::Conflict(
                "worktree has uncommitted changes; commit or revert before merge".into(),
            ));
        }

        // Fail closed if the target repository is dirty or not checked out on `target_branch`.
        let repo_status = self.git.run_ok(
            &record.repo_root,
            [
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
        )?;
        if !repo_status.is_empty() {
            return Err(CodeError::Conflict(
                "target repository is dirty; clean working tree before merge".into(),
            ));
        }

        let current_branch = self.git.current_branch(&record.repo_root);
        match current_branch.as_deref() {
            Some(branch) if branch == target_branch => {}
            Some(other) => {
                return Err(CodeError::Conflict(format!(
                    "target repository is on branch `{other}`, expected `{target_branch}`"
                )));
            }
            None => {
                return Err(CodeError::Conflict(
                    "target repository is in detached HEAD state".into(),
                ));
            }
        }

        let before_commit = self
            .git
            .run_ok(
                &record.repo_root,
                [
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("refs/heads/{target_branch}^{{commit}}"),
                ],
            )?
            .trim()
            .to_string();

        let source_commit = self
            .git
            .run_ok(
                &record.repo_root,
                [
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("refs/heads/{}^{{commit}}", record.branch),
                ],
            )?
            .trim()
            .to_string();

        // Always probe non-destructively first; fail closed on conflicts or probe errors.
        match self.check_merge(handle_id, target_branch)? {
            MergeState::Clean => {}
            MergeState::Conflicted(conflicts) => {
                return Err(CodeError::Conflict(format!(
                    "merge conflicts detected for {target_branch}: {}",
                    conflicts.join(", ")
                )));
            }
            MergeState::Unknown(reason) => {
                return Err(CodeError::Git(format!(
                    "merge check failed for {target_branch}: {reason}"
                )));
            }
        }

        let fast_forward = self
            .git
            .run(
                &record.repo_root,
                [
                    "merge-base",
                    "--is-ancestor",
                    &before_commit,
                    &source_commit,
                ],
            )?
            .ok;

        let merged = self
            .git
            .run(&record.repo_root, ["merge", "--no-edit", &record.branch])?;
        if !merged.ok {
            let _ = self.git.run(&record.repo_root, ["merge", "--abort"]);
            return Err(CodeError::Git(format!(
                "git merge into `{target_branch}` failed: {}",
                if merged.stderr.trim().is_empty() {
                    merged.stdout.trim()
                } else {
                    merged.stderr.trim()
                }
            )));
        }

        let merged_commit = self
            .git
            .run_ok(&record.repo_root, ["rev-parse", "HEAD"])?
            .trim()
            .to_string();

        Ok(MergeReport {
            handle_id: record.handle_id,
            source_branch: record.branch,
            target_branch: target_branch.to_string(),
            merged_commit,
            before_commit,
            fast_forward,
        })
    }
}

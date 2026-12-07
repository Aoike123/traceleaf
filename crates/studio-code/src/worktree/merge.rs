use std::sync::PoisonError;

use crate::attention::MergeConflictReport;
use crate::diff::MergeState;
use crate::error::{CodeError, CodeResult};

use super::supervisor::WorktreeSupervisor;
use super::types::{MergeReport, WorktreeRecord, now_ms};

fn validate_commit_oid(oid: &str, label: &str) -> CodeResult<String> {
    let trimmed = oid.trim();
    if trimmed.len() < 7 || !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(CodeError::Git(format!(
            "invalid {label} commit OID: `{trimmed}`"
        )));
    }
    Ok(trimmed.to_string())
}

impl WorktreeSupervisor {
    fn check_merge_locked(
        &self,
        record: &WorktreeRecord,
        target_branch: &str,
        target_ref: &str,
        source_ref: &str,
    ) -> CodeResult<MergeState> {
        let state = self
            .diff
            .merge_state(&record.repo_root, target_ref, source_ref);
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

    /// Non-destructive merge probe; raises a `merge_conflict` attention item on conflict.
    pub fn check_merge(&self, handle_id: &str, target_branch: &str) -> CodeResult<MergeState> {
        let target_branch = target_branch.trim();
        if target_branch.is_empty() || target_branch.starts_with('-') {
            return Err(CodeError::InvalidArgument(
                "invalid target_branch for merge_check".into(),
            ));
        }

        let op_mutex = self.op_lock(handle_id);
        let _op_guard = op_mutex.lock().unwrap_or_else(PoisonError::into_inner);

        let record = self
            .record(handle_id)
            .ok_or_else(|| CodeError::NotFound(format!("unknown worktree handle: {handle_id}")))?;
        if record.branch.starts_with('-') {
            return Err(CodeError::InvalidArgument(
                "invalid source worktree branch".into(),
            ));
        }

        let repo_mutex = self.repo_lock(&record.repo_root)?;
        let _repo_guard = repo_mutex.lock().unwrap_or_else(PoisonError::into_inner);

        self.check_merge_locked(&record, target_branch, target_branch, &record.branch)
    }

    /// Runs `check_merge` first, verifies both worktree and target repository are clean,
    /// and safely merges the worktree branch into `target_branch` when clean.
    pub fn merge(&self, handle_id: &str, target_branch: &str) -> CodeResult<MergeReport> {
        self.merge_with_pre_apply_hook(handle_id, target_branch, |_| {})
    }

    pub(crate) fn merge_with_pre_apply_hook<F>(
        &self,
        handle_id: &str,
        target_branch: &str,
        pre_apply_hook: F,
    ) -> CodeResult<MergeReport>
    where
        F: FnOnce(&std::path::Path),
    {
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

        let repo_mutex = self.repo_lock(&record.repo_root)?;
        let _repo_guard = repo_mutex.lock().unwrap_or_else(PoisonError::into_inner);

        // Fail closed if the target repository already has an in-progress merge.
        if self
            .git
            .rev_parse_verify(&record.repo_root, "MERGE_HEAD")
            .is_some()
        {
            return Err(CodeError::Conflict(
                "target repository already has an in-progress merge; resolve or abort externally"
                    .into(),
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

        let before_commit = validate_commit_oid(
            &self.git.run_ok(
                &record.repo_root,
                [
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("refs/heads/{target_branch}^{{commit}}"),
                ],
            )?,
            "before_commit",
        )?;

        let source_commit = validate_commit_oid(
            &self.git.run_ok(
                &record.repo_root,
                [
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("refs/heads/{}^{{commit}}", record.branch),
                ],
            )?,
            "source_commit",
        )?;

        // Always probe non-destructively first against pinned OIDs; fail closed on conflicts or probe errors.
        match self.check_merge_locked(&record, target_branch, &before_commit, &source_commit)? {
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

        pre_apply_hook(&record.repo_root);

        // Re-verify right before applying the merge that target HEAD has not shifted externally
        // and no external MERGE_HEAD appeared.
        if self
            .git
            .rev_parse_verify(&record.repo_root, "MERGE_HEAD")
            .is_some()
        {
            return Err(CodeError::Conflict(
                "target repository entered an external merge before apply".into(),
            ));
        }
        if self.git.current_branch(&record.repo_root).as_deref() != Some(target_branch) {
            return Err(CodeError::Conflict(format!(
                "target repository switched off `{target_branch}` before merge apply"
            )));
        }
        let current_head = validate_commit_oid(
            &self.git.run_ok(
                &record.repo_root,
                ["rev-parse", "--verify", "--end-of-options", "HEAD^{commit}"],
            )?,
            "HEAD",
        )?;
        if current_head != before_commit {
            return Err(CodeError::Conflict(format!(
                "target repository HEAD shifted from {before_commit} to {current_head} before merge"
            )));
        }

        let merged = self
            .git
            .run(&record.repo_root, ["merge", "--no-edit", &source_commit])?;
        if !merged.ok {
            // Only abort if this transaction actually initiated MERGE_HEAD for `source_commit`.
            if self
                .git
                .rev_parse_verify(&record.repo_root, "MERGE_HEAD")
                .as_deref()
                == Some(source_commit.as_str())
            {
                let _ = self.git.run(&record.repo_root, ["merge", "--abort"]);
            }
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

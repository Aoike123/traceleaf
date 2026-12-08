mod ledger;
use ledger::{MergeApplyLedger, MergeApplyStage, write_merge_ledger_durable};
use std::path::{Path, PathBuf};
use std::sync::PoisonError;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::attention::MergeConflictReport;
use crate::diff::MergeState;
use crate::error::{CodeError, CodeResult};
use crate::git::{GitRunner, split_nul};
use crate::path_guard::resolve_real_root;

use super::hidden_scan::{scan_for_hidden_state, scan_git_tree_paths};
use super::supervisor::WorktreeSupervisor;
use super::types::{MergeReport, WorktreeRecord, now_ms};

static MERGE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn validate_commit_oid(oid: &str, label: &str) -> CodeResult<String> {
    let trimmed = oid.trim();
    if trimmed.len() < 7 || !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(CodeError::Git(format!(
            "invalid {label} commit OID: `{trimmed}`"
        )));
    }
    Ok(trimmed.to_string())
}

fn git_worktree_cli_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn normalize_path_cmp(path: &Path) -> String {
    let raw = crate::path_guard::to_posix(path);
    #[cfg(any(windows, target_os = "macos"))]
    {
        raw.to_ascii_lowercase()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        raw
    }
}

struct IsolatedMergeWorktree<'a> {
    git: &'a GitRunner,
    repo_root: &'a Path,
    wt_path: PathBuf,
}

impl Drop for IsolatedMergeWorktree<'_> {
    fn drop(&mut self) {
        let _ = self.git.run(
            self.repo_root,
            [
                "worktree".as_ref(),
                "remove".as_ref(),
                "--force".as_ref(),
                self.wt_path.as_os_str(),
            ],
        );
        let _ = self.git.run(self.repo_root, ["worktree", "prune"]);
        let _ = std::fs::remove_dir_all(&self.wt_path);
    }
}

fn find_checked_out_worktree_for_branch(
    git: &GitRunner,
    repo_root: &Path,
    target_branch: &str,
) -> CodeResult<Option<PathBuf>> {
    let target_ref = format!("refs/heads/{target_branch}");
    let out = git.run_ok(repo_root, ["worktree", "list", "--porcelain", "-z"])?;
    let mut current_path: Option<PathBuf> = None;
    for token in out.split('\0') {
        if token.is_empty() {
            current_path = None;
            continue;
        }
        if let Some(wt) = token.strip_prefix("worktree ") {
            current_path = Some(PathBuf::from(wt));
        } else if let Some(branch) = token.strip_prefix("branch ")
            && branch == target_ref
            && let Some(path) = &current_path
        {
            let resolved = resolve_real_root(path).unwrap_or_else(|_| path.clone());
            return Ok(Some(resolved));
        }
    }
    Ok(None)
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
        let _repo_file_lock = self.acquire_repo_file_lock(&record.repo_root)?;

        self.check_merge_locked(&record, target_branch, target_branch, &record.branch)
    }

    /// Runs `check_merge` first, builds the candidate merge in an isolated temporary
    /// worktree, scans the resulting tree/diff for reserved hidden entries, and
    /// commits `target_branch` via `git update-ref` CAS.
    pub fn merge(&self, handle_id: &str, target_branch: &str) -> CodeResult<MergeReport> {
        self.merge_with_hooks(handle_id, target_branch, |_| {}, |_| Ok(()))
    }

    #[cfg(test)]
    pub(crate) fn merge_with_pre_apply_hook<F>(
        &self,
        handle_id: &str,
        target_branch: &str,
        pre_apply_hook: F,
    ) -> CodeResult<MergeReport>
    where
        F: FnOnce(&std::path::Path),
    {
        self.merge_with_hooks(handle_id, target_branch, pre_apply_hook, |_| Ok(()))
    }

    pub(crate) fn merge_with_hooks<F, P>(
        &self,
        handle_id: &str,
        target_branch: &str,
        pre_apply_hook: F,
        post_ref_update_hook: P,
    ) -> CodeResult<MergeReport>
    where
        F: FnOnce(&std::path::Path),
        P: FnOnce(&std::path::Path) -> CodeResult<()>,
    {
        let target_branch = target_branch.trim();
        if target_branch.is_empty()
            || target_branch.starts_with('-')
            || target_branch.contains('\0')
        {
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
        self.verify_dispatch_worktree(handle_id)?;

        let repo_mutex = self.repo_lock(&record.repo_root)?;
        let _repo_guard = repo_mutex.lock().unwrap_or_else(PoisonError::into_inner);
        let _repo_file_lock = self.acquire_repo_file_lock(&record.repo_root)?;
        let common_dir = self.canonical_common_dir(&record.repo_root)?;
        let ledger_path = self.merge_ledger_path(&common_dir);
        if ledger_path.exists() {
            let _ = self.reconcile_merge_ledger_file(&ledger_path)?;
        }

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

        let target_full_ref = format!("refs/heads/{target_branch}");
        let checked_out_path =
            find_checked_out_worktree_for_branch(&self.git, &record.repo_root, target_branch)?;
        let checked_out_in_repo_root = checked_out_path
            .as_ref()
            .is_some_and(|p| normalize_path_cmp(p) == normalize_path_cmp(&record.repo_root));
        if let Some(other_wt) = &checked_out_path
            && !checked_out_in_repo_root
        {
            return Err(CodeError::Conflict(format!(
                "target branch `{target_branch}` is checked out in another active worktree: {}",
                other_wt.display()
            )));
        }

        if checked_out_in_repo_root {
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
        }

        let before_commit = validate_commit_oid(
            &self.git.run_ok(
                &record.repo_root,
                [
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("{target_full_ref}^{{commit}}"),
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

        // Build and scan the candidate merge inside an isolated temporary worktree
        // before touching `refs/heads/<target_branch>` or the target repository.
        let merge_tmp_root = git_worktree_cli_path(&self.locks_dir()).join("merge-tmp");
        std::fs::create_dir_all(&merge_tmp_root)?;
        let seq = MERGE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_wt_path = merge_tmp_root.join(format!("m-{}-{seq}", std::process::id()));

        let isolated = {
            let add_out = self.git.run(
                &record.repo_root,
                [
                    "worktree".as_ref(),
                    "add".as_ref(),
                    "--detach".as_ref(),
                    tmp_wt_path.as_os_str(),
                    before_commit.as_ref(),
                ],
            )?;
            if !add_out.ok {
                return Err(CodeError::Git(format!(
                    "failed to create isolated merge worktree: {}",
                    if add_out.stderr.trim().is_empty() {
                        add_out.stdout.trim()
                    } else {
                        add_out.stderr.trim()
                    }
                )));
            }
            IsolatedMergeWorktree {
                git: &self.git,
                repo_root: &record.repo_root,
                wt_path: tmp_wt_path,
            }
        };

        let tmp_admin_dir = PathBuf::from(
            self.git
                .run_ok(&isolated.wt_path, ["rev-parse", "--absolute-git-dir"])?
                .trim()
                .to_string(),
        );
        let owner_token = format!("meridian-merge-{}-{}-{}", std::process::id(), seq, now_ms());
        let owner_marker_path = tmp_admin_dir.join("MERIDIAN_MERGE_OWNER");
        std::fs::write(&owner_marker_path, owner_token.as_bytes())?;

        let merged = self
            .git
            .run(&isolated.wt_path, ["merge", "--no-edit", &source_commit])?;
        if !merged.ok {
            let owns_marker = std::fs::read_to_string(&owner_marker_path)
                .ok()
                .is_some_and(|raw| raw.trim() == owner_token);
            let owns_merge_head = self
                .git
                .rev_parse_verify(&isolated.wt_path, "MERGE_HEAD")
                .as_deref()
                == Some(source_commit.as_str());
            if owns_marker && owns_merge_head {
                let _ = self.git.run(&isolated.wt_path, ["merge", "--abort"]);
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

        let merged_commit = validate_commit_oid(
            &self.git.run_ok(&isolated.wt_path, ["rev-parse", "HEAD"])?,
            "merged_commit",
        )?;

        // Scan the resulting git tree and diff for forbidden `.meridian`, `.vw`, or `.git`
        // segments (case-insensitive, including NTFS trailing dots/spaces and ADS).
        let tree_out = self.git.run_ok(
            &isolated.wt_path,
            ["ls-tree", "-r", "-z", "--name-only", &merged_commit],
        )?;
        let diff_out = self.git.run_ok(
            &isolated.wt_path,
            [
                "diff-tree",
                "-r",
                "-z",
                "--name-only",
                &before_commit,
                &merged_commit,
            ],
        )?;
        let tree_paths = split_nul(&tree_out);
        let diff_paths = split_nul(&diff_out);
        let forbidden_tree_hits = scan_git_tree_paths(
            tree_paths
                .iter()
                .map(String::as_str)
                .chain(diff_paths.iter().map(String::as_str)),
        );
        if !forbidden_tree_hits.is_empty() {
            return Err(CodeError::PathViolation(format!(
                "merge blocked: candidate tree contains reserved path(s): {}",
                forbidden_tree_hits.join(", ")
            )));
        }

        let fs_scan = scan_for_hidden_state(&isolated.wt_path, 50_000);
        if !fs_scan.hits.is_empty() {
            return Err(CodeError::PathViolation(format!(
                "merge blocked: candidate worktree contains hidden state: {}",
                fs_scan.hits.join(", ")
            )));
        }
        if !fs_scan.complete {
            return Err(CodeError::Conflict(format!(
                "merge blocked: hidden-state scan incomplete ({})",
                fs_scan
                    .truncated_reason
                    .unwrap_or_else(|| "unknown reason".into())
            )));
        }

        drop(isolated);

        pre_apply_hook(&record.repo_root);

        // Re-verify right before CAS ref update that target ref has not shifted externally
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
        if checked_out_in_repo_root {
            if self.git.current_branch(&record.repo_root).as_deref() != Some(target_branch) {
                return Err(CodeError::Conflict(format!(
                    "target repository switched off `{target_branch}` before merge apply"
                )));
            }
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
                    "target repository became dirty before merge apply".into(),
                ));
            }
        }
        let current_target_oid = validate_commit_oid(
            &self.git.run_ok(
                &record.repo_root,
                [
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("{target_full_ref}^{{commit}}"),
                ],
            )?,
            "target_ref",
        )?;
        if current_target_oid != before_commit {
            return Err(CodeError::Conflict(format!(
                "target repository HEAD shifted from {before_commit} to {current_target_oid} before merge"
            )));
        }

        let mut ledger = MergeApplyLedger {
            version: 1,
            repo_root: record.repo_root.clone(),
            common_dir,
            target_branch: target_branch.to_string(),
            target_full_ref: target_full_ref.clone(),
            old_oid: before_commit.clone(),
            new_oid: merged_commit.clone(),
            checked_out_in_repo_root,
            stage: MergeApplyStage::Prepared,
            updated_at_ms: now_ms(),
        };
        write_merge_ledger_durable(&ledger_path, &ledger)?;

        // Atomic CAS update on `refs/heads/<target_branch>`.
        self.git
            .run(
                &record.repo_root,
                [
                    "update-ref",
                    &target_full_ref,
                    &merged_commit,
                    &before_commit,
                ],
            )?
            .into_stdout()
            .map_err(|e| {
                CodeError::Conflict(format!(
                    "atomic update-ref failed for {target_full_ref}: {e}"
                ))
            })?;

        ledger.stage = MergeApplyStage::RefUpdated;
        ledger.updated_at_ms = now_ms();
        write_merge_ledger_durable(&ledger_path, &ledger)?;

        post_ref_update_hook(&record.repo_root)?;

        if checked_out_in_repo_root {
            self.git.run_ok(
                &record.repo_root,
                ["read-tree", "-m", "-u", &before_commit, &merged_commit],
            )?;
        }

        self.verify_applied(&ledger, &merged_commit)?;
        ledger.stage = MergeApplyStage::Committed;
        ledger.updated_at_ms = now_ms();
        write_merge_ledger_durable(&ledger_path, &ledger)?;
        std::fs::remove_file(&ledger_path)?;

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

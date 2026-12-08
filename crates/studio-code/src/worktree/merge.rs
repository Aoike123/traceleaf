use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;
use std::sync::atomic::{AtomicU64, Ordering};

use os_core::locks::sha256_hex;

use crate::attention::MergeConflictReport;
use crate::diff::MergeState;
use crate::error::{CodeError, CodeResult};
use crate::git::{GitRunner, split_nul};
use crate::path_guard::resolve_real_root;

use super::hidden_scan::{scan_for_hidden_state, scan_git_tree_paths};
use super::supervisor::WorktreeSupervisor;
use super::types::{MergeReport, WorktreeRecord, now_ms};

static MERGE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MergeApplyStage {
    Prepared,
    RefUpdated,
    Committed,
}

impl MergeApplyStage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::RefUpdated => "ref_updated",
            Self::Committed => "committed",
        }
    }

    fn parse(raw: &str) -> CodeResult<Self> {
        match raw {
            "prepared" => Ok(Self::Prepared),
            "ref_updated" => Ok(Self::RefUpdated),
            "committed" => Ok(Self::Committed),
            other => Err(CodeError::Io(format!(
                "invalid merge apply ledger stage `{other}`"
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MergeApplyLedger {
    version: u32,
    repo_root: PathBuf,
    common_dir: PathBuf,
    target_branch: String,
    target_full_ref: String,
    old_oid: String,
    new_oid: String,
    checked_out_in_repo_root: bool,
    stage: MergeApplyStage,
    updated_at_ms: i64,
}

impl MergeApplyLedger {
    fn to_json_bytes(&self) -> CodeResult<Vec<u8>> {
        let payload = serde_json::json!({
            "version": self.version,
            "repo_root": crate::path_guard::to_posix(&self.repo_root),
            "common_dir": crate::path_guard::to_posix(&self.common_dir),
            "target_branch": self.target_branch,
            "target_full_ref": self.target_full_ref,
            "old_oid": self.old_oid,
            "new_oid": self.new_oid,
            "checked_out_in_repo_root": self.checked_out_in_repo_root,
            "stage": self.stage.as_str(),
            "updated_at_ms": self.updated_at_ms,
        });
        serde_json::to_vec_pretty(&payload)
            .map_err(|e| CodeError::Io(format!("serialize merge apply ledger: {e}")))
    }

    fn from_json_bytes(bytes: &[u8]) -> CodeResult<Self> {
        let v: serde_json::Value = serde_json::from_slice(bytes)
            .map_err(|e| CodeError::Io(format!("corrupt merge apply ledger: {e}")))?;
        let str_field = |k: &str| -> CodeResult<String> {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| CodeError::Io(format!("missing `{k}` in merge apply ledger")))
        };
        Ok(Self {
            version: u32::try_from(
                v.get("version")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(1),
            )
            .unwrap_or(1),
            repo_root: PathBuf::from(str_field("repo_root")?),
            common_dir: PathBuf::from(str_field("common_dir")?),
            target_branch: str_field("target_branch")?,
            target_full_ref: str_field("target_full_ref")?,
            old_oid: str_field("old_oid")?,
            new_oid: str_field("new_oid")?,
            checked_out_in_repo_root: v
                .get("checked_out_in_repo_root")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            stage: MergeApplyStage::parse(&str_field("stage")?)?,
            updated_at_ms: v
                .get("updated_at_ms")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0),
        })
    }
}

fn write_merge_ledger_durable(path: &Path, ledger: &MergeApplyLedger) -> CodeResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| CodeError::Io("merge apply ledger path has no parent".into()))?;
    std::fs::create_dir_all(parent)?;
    let encoded = ledger.to_json_bytes()?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(&encoded)?;
    f.flush()?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    {
        if let Ok(dir) = std::fs::File::open(parent) {
            dir.sync_all()?;
        }
    }
    Ok(())
}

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

    fn merge_ledger_dir(&self) -> PathBuf {
        self.locks_dir().join("merge-ledger")
    }

    fn merge_ledger_path(&self, common_dir: &Path) -> PathBuf {
        let key = sha256_hex(normalize_path_cmp(common_dir).as_bytes());
        self.merge_ledger_dir().join(format!("{key}.json"))
    }

    fn tree_matches_commit(&self, repo_root: &Path, oid: &str) -> CodeResult<bool> {
        let wt_diff = self.git.run(repo_root, ["diff", "--quiet", oid, "--"])?;
        if !wt_diff.ok {
            return Ok(false);
        }
        let idx_diff = self
            .git
            .run(repo_root, ["diff", "--cached", "--quiet", oid, "--"])?;
        if !idx_diff.ok {
            return Ok(false);
        }
        Ok(self.git.untracked_files(repo_root).is_empty())
    }

    fn reconcile_merge_ledger_file(&self, ledger_path: &Path) -> CodeResult<bool> {
        let bytes = match std::fs::read(ledger_path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        let ledger = MergeApplyLedger::from_json_bytes(&bytes)?;
        let current_oid = self.git.rev_parse_verify(
            &ledger.repo_root,
            &format!("{}^{{commit}}", ledger.target_full_ref),
        );

        match ledger.stage {
            MergeApplyStage::Committed => {
                let _ = std::fs::remove_file(ledger_path);
                Ok(true)
            }
            MergeApplyStage::Prepared => {
                if current_oid.as_deref() == Some(ledger.new_oid.as_str())
                    && ledger.checked_out_in_repo_root
                {
                    self.reconcile_ref_updated_ledger(ledger_path, &ledger, current_oid.as_deref())
                } else {
                    let _ = std::fs::remove_file(ledger_path);
                    Ok(true)
                }
            }
            MergeApplyStage::RefUpdated => {
                self.reconcile_ref_updated_ledger(ledger_path, &ledger, current_oid.as_deref())
            }
        }
    }

    fn reconcile_ref_updated_ledger(
        &self,
        ledger_path: &Path,
        ledger: &MergeApplyLedger,
        current_oid: Option<&str>,
    ) -> CodeResult<bool> {
        if current_oid == Some(ledger.old_oid.as_str()) {
            let _ = std::fs::remove_file(ledger_path);
            return Ok(true);
        }
        if current_oid != Some(ledger.new_oid.as_str()) {
            return Err(CodeError::Conflict(format!(
                "merge apply ledger conflict on `{}`: expected ref at {} or {}, found {:?}",
                ledger.target_full_ref, ledger.old_oid, ledger.new_oid, current_oid
            )));
        }
        if !ledger.checked_out_in_repo_root {
            let _ = std::fs::remove_file(ledger_path);
            return Ok(true);
        }

        // Checked-out branch was updated to `new_oid`. If the working tree and index are still
        // cleanly at `old_oid`, roll back `update-ref` atomically to restore consistency.
        if self.tree_matches_commit(&ledger.repo_root, &ledger.old_oid)? {
            let rollback = self.git.run(
                &ledger.repo_root,
                [
                    "update-ref",
                    &ledger.target_full_ref,
                    &ledger.old_oid,
                    &ledger.new_oid,
                ],
            )?;
            if !rollback.ok {
                return Err(CodeError::Conflict(format!(
                    "failed to roll back diverged ref `{}` from {} to {}: {}",
                    ledger.target_full_ref,
                    ledger.new_oid,
                    ledger.old_oid,
                    if rollback.stderr.trim().is_empty() {
                        rollback.stdout.trim()
                    } else {
                        rollback.stderr.trim()
                    }
                )));
            }
            let verified = self.git.rev_parse_verify(
                &ledger.repo_root,
                &format!("{}^{{commit}}", ledger.target_full_ref),
            );
            if verified.as_deref() != Some(ledger.old_oid.as_str()) {
                return Err(CodeError::Conflict(format!(
                    "ref rollback verification mismatch on `{}`: expected {}, found {:?}",
                    ledger.target_full_ref, ledger.old_oid, verified
                )));
            }
            let _ = std::fs::remove_file(ledger_path);
            return Ok(true);
        }

        // If index & working tree already match `new_oid`, the apply actually finished before crash.
        if self.tree_matches_commit(&ledger.repo_root, &ledger.new_oid)? {
            let _ = std::fs::remove_file(ledger_path);
            return Ok(true);
        }

        Err(CodeError::Conflict(format!(
            "unresolved merge divergence on `{}` between ref {} and checked-out working tree (old_oid={})",
            ledger.target_full_ref, ledger.new_oid, ledger.old_oid
        )))
    }

    /// Reconciles any incomplete Git merge apply ledgers persisted under `data_dir`.
    pub fn reconcile_merge_ledgers(&self) -> CodeResult<usize> {
        let dir = self.merge_ledger_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(0);
        };
        let mut reconciled = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let ledger = MergeApplyLedger::from_json_bytes(&bytes)?;
            let repo_mutex = self.repo_lock(&ledger.repo_root)?;
            let _repo_guard = repo_mutex.lock().unwrap_or_else(PoisonError::into_inner);
            let _repo_file_lock = self.acquire_repo_file_lock(&ledger.repo_root)?;
            if self.reconcile_merge_ledger_file(&path)? {
                reconciled += 1;
            }
        }
        Ok(reconciled)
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
        let cas = match self.git.run(
            &record.repo_root,
            [
                "update-ref",
                &target_full_ref,
                &merged_commit,
                &before_commit,
            ],
        ) {
            Ok(out) => out,
            Err(err) => {
                let _ = std::fs::remove_file(&ledger_path);
                return Err(err);
            }
        };
        if !cas.ok {
            let _ = std::fs::remove_file(&ledger_path);
            return Err(CodeError::Conflict(format!(
                "atomic CAS update-ref for `{target_full_ref}` failed: {}",
                if cas.stderr.trim().is_empty() {
                    cas.stdout.trim()
                } else {
                    cas.stderr.trim()
                }
            )));
        }

        ledger.stage = MergeApplyStage::RefUpdated;
        ledger.updated_at_ms = now_ms();
        write_merge_ledger_durable(&ledger_path, &ledger)?;

        post_ref_update_hook(&record.repo_root)?;

        if checked_out_in_repo_root {
            let sync_result = self.git.run(
                &record.repo_root,
                ["read-tree", "-m", "-u", &before_commit, &merged_commit],
            );
            let failure_reason = match sync_result {
                Ok(sync_wt) if sync_wt.ok => None,
                Ok(sync_wt) => Some(format!(
                    "failed to advance checked-out target `{target_branch}` working tree: {}",
                    if sync_wt.stderr.trim().is_empty() {
                        sync_wt.stdout.trim()
                    } else {
                        sync_wt.stderr.trim()
                    }
                )),
                Err(run_err) => Some(format!(
                    "failed to execute read-tree for checked-out target `{target_branch}`: {run_err}"
                )),
            };
            if let Some(reason) = failure_reason {
                let rollback = self.git.run(
                    &record.repo_root,
                    [
                        "update-ref",
                        &target_full_ref,
                        &before_commit,
                        &merged_commit,
                    ],
                );
                match rollback {
                    Ok(rb) if rb.ok => {
                        let verified = self.git.rev_parse_verify(
                            &record.repo_root,
                            &format!("{target_full_ref}^{{commit}}"),
                        );
                        if verified.as_deref() == Some(before_commit.as_str()) {
                            let _ = std::fs::remove_file(&ledger_path);
                            return Err(CodeError::Git(reason));
                        }
                        return Err(CodeError::Conflict(format!(
                            "{reason}; rollback verification mismatch on `{target_full_ref}` (expected {before_commit}, got {verified:?})"
                        )));
                    }
                    Ok(rb) => {
                        let rb_msg = if rb.stderr.trim().is_empty() {
                            rb.stdout.trim()
                        } else {
                            rb.stderr.trim()
                        };
                        return Err(CodeError::Conflict(format!(
                            "{reason}; rollback update-ref also failed: {rb_msg}"
                        )));
                    }
                    Err(rb_err) => {
                        return Err(CodeError::Conflict(format!(
                            "{reason}; rollback update-ref invocation failed: {rb_err}"
                        )));
                    }
                }
            }
        }

        ledger.stage = MergeApplyStage::Committed;
        ledger.updated_at_ms = now_ms();
        write_merge_ledger_durable(&ledger_path, &ledger)?;
        let _ = std::fs::remove_file(&ledger_path);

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

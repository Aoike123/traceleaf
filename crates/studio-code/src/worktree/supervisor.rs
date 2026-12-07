use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use os_studio_sdk::{PrepareWorkspaceReq, WorkspaceHandle};

use crate::attention::{AttentionPort, NullAttention};
use crate::diff::DiffEngine;
use crate::error::{CodeError, CodeResult};
use crate::git::GitRunner;
use crate::path_guard::{is_within, local_path, reject_links, resolve_real_root};

use super::types::{
    ISOLATION_PREFIX, ReleaseOutcome, WorktreeConfig, WorktreeRecord, handle_from_record,
    handle_id, now_ms, slugify,
};

/// Directory prefix inside the worktree root.
const DIR_PREFIX: &str = "wt-";

/// Concurrency supervisor over isolated git worktrees.
pub struct WorktreeSupervisor {
    pub(super) git: GitRunner,
    pub(super) diff: DiffEngine,
    config: WorktreeConfig,
    pub(super) attention: Arc<dyn AttentionPort>,
    records: Mutex<BTreeMap<String, WorktreeRecord>>,
    op_locks: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    repo_locks: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>,
}

impl std::fmt::Debug for WorktreeSupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeSupervisor")
            .field("config", &self.config)
            .field(
                "records",
                &self.records.lock().map(|g| g.len()).unwrap_or(0),
            )
            .finish()
    }
}

impl Default for WorktreeSupervisor {
    fn default() -> Self {
        Self::new(GitRunner::default(), WorktreeConfig::default())
    }
}

impl WorktreeSupervisor {
    /// Creates a supervisor with the default (no-op) attention port.
    pub fn new(git: GitRunner, config: WorktreeConfig) -> Self {
        let diff = DiffEngine::new(git.clone());
        Self {
            git,
            diff,
            config,
            attention: Arc::new(NullAttention),
            records: Mutex::new(BTreeMap::new()),
            op_locks: Mutex::new(BTreeMap::new()),
            repo_locks: Mutex::new(BTreeMap::new()),
        }
    }

    /// Installs a real attention port (returns `self` for chaining).
    pub fn with_attention(mut self, port: Arc<dyn AttentionPort>) -> Self {
        self.attention = port;
        self
    }

    /// Installs a real attention port in place.
    pub fn set_attention(&mut self, port: Arc<dyn AttentionPort>) {
        self.attention = port;
    }

    pub(super) fn op_lock(&self, handle_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.op_locks.lock().unwrap_or_else(PoisonError::into_inner);
        if !locks.contains_key(handle_id) && locks.len() >= 512 {
            let live: HashSet<String> = self.lock().keys().cloned().collect();
            locks.retain(|key, mutex| live.contains(key) || Arc::strong_count(mutex) > 1);
        }
        locks
            .entry(handle_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub(super) fn repo_lock(&self, repo_root: &Path) -> CodeResult<Arc<Mutex<()>>> {
        let canonical = resolve_real_root(repo_root)?;
        let mut locks = self
            .repo_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !locks.contains_key(&canonical) && locks.len() >= 512 {
            let live: HashSet<PathBuf> = self
                .lock()
                .values()
                .map(|record| record.repo_root.clone())
                .collect();
            locks.retain(|key, mutex| live.contains(key) || Arc::strong_count(mutex) > 1);
        }
        Ok(locks
            .entry(canonical)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone())
    }

    fn prune_op_lock(&self, handle_id: &str) {
        let mut locks = self.op_locks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = locks.get(handle_id)
            && Arc::strong_count(entry) <= 2
        {
            locks.remove(handle_id);
        }
    }

    fn prune_repo_lock(&self, repo_root: &Path) {
        let still_live = self
            .lock()
            .values()
            .any(|record| record.repo_root == repo_root);
        if still_live {
            return;
        }
        let mut locks = self
            .repo_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = locks.get(repo_root)
            && Arc::strong_count(entry) <= 1
        {
            locks.remove(repo_root);
        }
    }

    /// Read-only access to the configuration.
    pub fn config(&self) -> &WorktreeConfig {
        &self.config
    }

    /// Diff engine sharing this supervisor's git runner.
    pub fn diff(&self) -> &DiffEngine {
        &self.diff
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, WorktreeRecord>> {
        self.records.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Creates (or re-uses) an isolated worktree for the request.
    pub fn prepare(&self, req: &PrepareWorkspaceReq) -> CodeResult<WorkspaceHandle> {
        if req.thread_id.trim().is_empty() {
            return Err(CodeError::InvalidArgument(
                "thread_id must not be empty".into(),
            ));
        }
        if req.root_path.as_os_str().is_empty() {
            return Err(CodeError::InvalidArgument(
                "root_path must not be empty".into(),
            ));
        }
        let repo_root = resolve_real_root(&self.git.repo_root(&req.root_path)?)?;
        let key = handle_id(&req.thread_id);
        let op_mutex = self.op_lock(&key);
        let _op_guard = op_mutex.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(record) = self.lock().get(&key).cloned() {
            if record.repo_root != repo_root || record.workspace_id != req.workspace_id {
                return Err(CodeError::Conflict(
                    "thread is bound to another workspace".into(),
                ));
            }
            resolve_real_root(&record.worktree_path)?;
            return Ok(handle_from_record(&record));
        }

        let root = std::path::absolute(local_path(&self.config.root)?)?;
        reject_links(&root)?;
        if root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(CodeError::PathViolation(
                "parent traversal in worktree root".into(),
            ));
        }
        let ancestor = root.ancestors().find(|p| p.exists()).ok_or_else(|| {
            CodeError::PathViolation("worktree root has no existing ancestor".into())
        })?;
        let suffix = root.strip_prefix(ancestor).map_err(|_| {
            CodeError::PathViolation("worktree root does not share prefix with ancestor".into())
        })?;
        let root = resolve_real_root(ancestor)?.join(suffix);
        if is_within(&repo_root, &root) {
            return Err(CodeError::PathViolation(
                "worktree root is inside the user repository".into(),
            ));
        }
        std::fs::create_dir_all(&root)?;
        let root_real = resolve_real_root(&root)?;

        let slug = slugify(&req.thread_id);
        let isolation_ref = format!("{ISOLATION_PREFIX}-{}", req.thread_id);
        let worktree_path = root_real.join(format!("{DIR_PREFIX}{slug}"));
        let branch = format!("{}/{}", self.config.branch_prefix, slug);
        let base_ref = self.base_ref_for(&repo_root);

        reject_links(&worktree_path)?;
        if is_within(&repo_root, &worktree_path) || is_within(&worktree_path, &repo_root) {
            return Err(CodeError::PathViolation(
                "worktree overlaps the user repository".into(),
            ));
        }
        let git_worktree = if worktree_path.try_exists()? {
            if !self.registered_worktree(&repo_root, &worktree_path)
                || self.git.current_branch(&worktree_path).as_deref() != Some(&branch)
            {
                return Err(CodeError::Conflict(
                    "existing directory is not this thread's worktree".into(),
                ));
            }
            true
        } else if self.git.is_unborn(&repo_root) {
            std::fs::create_dir(&worktree_path)?;
            false
        } else {
            self.add_worktree_branch(&repo_root, &worktree_path, &branch, &base_ref)?;
            true
        };

        let record = WorktreeRecord {
            handle_id: handle_id(&req.thread_id),
            isolation_ref,
            thread_id: req.thread_id.clone(),
            workspace_id: req.workspace_id.clone(),
            role_id: req.role_id.clone(),
            repo_root,
            worktree_path,
            git_worktree,
            branch,
            base_ref,
            created_at_ms: now_ms(),
        };
        let handle = handle_from_record(&record);
        self.lock().insert(record.handle_id.clone(), record);
        Ok(handle)
    }

    fn base_ref_for(&self, repo_root: &Path) -> String {
        if self.git.is_unborn(repo_root) {
            return "HEAD".to_string();
        }
        if let Some(branch) = self.git.current_branch(repo_root) {
            return branch;
        }
        self.git.default_branch(repo_root)
    }

    fn add_worktree_branch(
        &self,
        repo_root: &Path,
        worktree_path: &Path,
        branch: &str,
        base_ref: &str,
    ) -> CodeResult<()> {
        let path = worktree_path.as_os_str();
        let args = [
            "worktree".as_ref(),
            "add".as_ref(),
            "-b".as_ref(),
            branch.as_ref(),
            path,
            base_ref.as_ref(),
        ];
        let out = self.git.run(repo_root, args)?;
        if out.ok {
            return Ok(());
        }
        // Branch already exists → attach without `-b`.
        let args = ["worktree".as_ref(), "add".as_ref(), path, branch.as_ref()];
        let retry = self.git.run(repo_root, args)?;
        if retry.ok {
            return Ok(());
        }
        Err(CodeError::Git(format!(
            "git worktree add failed: {}",
            if retry.stderr.trim().is_empty() {
                out.stderr.trim().to_string()
            } else {
                retry.stderr.trim().to_string()
            }
        )))
    }

    fn registered_worktree(&self, repo: &Path, path: &Path) -> bool {
        self.check_registration(repo, path).unwrap_or(false)
    }

    fn check_registration(&self, repo: &Path, path: &Path) -> CodeResult<bool> {
        let real = resolve_real_root(path)?;
        if resolve_real_root(&self.git.repo_root(path)?)? != real {
            return Ok(false);
        }
        let gitfile = real.join(".git");
        if !gitfile.symlink_metadata()?.is_file() {
            return Ok(false);
        }
        reject_links(&gitfile)?;
        let common = self.git.run_ok(
            repo,
            ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let admin = self.git.run_ok(path, ["rev-parse", "--absolute-git-dir"])?;
        let admin = resolve_real_root(Path::new(&admin))?;
        let worktrees = resolve_real_root(&Path::new(&common).join("worktrees"))?;
        if admin.parent() != Some(worktrees.as_path()) {
            return Ok(false);
        }
        // Verify the reverse link too. A stale registration at this path can
        // coexist with a completely different repository on disk.
        let back = std::fs::read_to_string(admin.join("gitdir"))?;
        Ok(admin.join(back.trim_end()).canonicalize()? == gitfile.canonicalize()?)
    }

    /// Looks up a live record by handle id.
    pub fn record(&self, handle_id: &str) -> Option<WorktreeRecord> {
        self.lock().get(handle_id).cloned()
    }

    /// Looks up a live record by thread id.
    pub fn record_for_thread(&self, thread_id: &str) -> Option<WorktreeRecord> {
        self.record(&handle_id(thread_id))
    }

    /// Every live record, ordered by handle id.
    pub fn records(&self) -> Vec<WorktreeRecord> {
        self.lock().values().cloned().collect()
    }

    /// Resolves the effective working directory for a session.
    ///
    /// Falls back to the session root when no worktree has been prepared
    /// (read-only roles / non-git workspaces).
    pub fn effective_cwd(&self, thread_id: &str, fallback: &Path) -> PathBuf {
        match self.record_for_thread(thread_id) {
            Some(record) if record.worktree_path.is_dir() => record.worktree_path,
            _ => fallback.to_path_buf(),
        }
    }

    /// Releases a worktree: prunes git metadata and (optionally) deletes the directory.
    pub fn release(&self, handle_id: &str) -> CodeResult<ReleaseOutcome> {
        let op_mutex = self.op_lock(handle_id);
        let _op_guard = op_mutex.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(record) = self.lock().get(handle_id).cloned() else {
            return Ok(ReleaseOutcome::NotFound);
        };

        let outcome = if !self.config.remove_on_release
            || !record.git_worktree
            || !self.registered_worktree(&record.repo_root, &record.worktree_path)
        {
            ReleaseOutcome::KeptDirty
        } else {
            let status = self.git.run_ok(
                &record.worktree_path,
                [
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--ignored",
                    "--ignore-submodules=none",
                ],
            );
            match status {
                Ok(s) if s.is_empty() || !self.config.keep_dirty_on_release => {
                    let mut args = vec![std::ffi::OsStr::new("worktree"), "remove".as_ref()];
                    if !self.config.keep_dirty_on_release {
                        args.push("--force".as_ref());
                    }
                    args.push(record.worktree_path.as_os_str());
                    self.git.run_ok(&record.repo_root, args)?;
                    ReleaseOutcome::Removed
                }
                _ => ReleaseOutcome::KeptDirty,
            }
        };
        self.lock().remove(handle_id);
        self.prune_op_lock(handle_id);
        self.prune_repo_lock(&record.repo_root);
        Ok(outcome)
    }

    /// Releases every live worktree (used at shutdown / test teardown).
    pub fn release_all(&self) -> Vec<(String, ReleaseOutcome)> {
        let handles: Vec<String> = self.lock().keys().cloned().collect();
        handles
            .into_iter()
            .map(|h| {
                let outcome = self.release(&h).unwrap_or(ReleaseOutcome::NotFound);
                (h, outcome)
            })
            .collect()
    }

    /// Inspects the live git state of a worktree (branch, cleanliness, unmerged paths).
    pub fn status(&self, handle_id: &str) -> CodeResult<serde_json::Value> {
        let record = self
            .record(handle_id)
            .ok_or_else(|| CodeError::NotFound(format!("unknown worktree handle: {handle_id}")))?;
        let branch = self
            .git
            .current_branch(&record.worktree_path)
            .unwrap_or_else(|| record.branch.clone());
        let dirty_files = self.git.unstaged_files(&record.worktree_path);
        let staged_files = self.git.staged_files(&record.worktree_path);
        let untracked = self.git.untracked_files(&record.worktree_path);
        let conflicted = self.git.conflicted_files(&record.worktree_path);
        Ok(serde_json::json!({
            "handle_id": record.handle_id,
            "isolation_ref": record.isolation_ref,
            "branch": branch,
            "base_ref": record.base_ref,
            "worktree_path": crate::path_guard::to_posix(&record.worktree_path),
            "repo_root": crate::path_guard::to_posix(&record.repo_root),
            "dirty": !(dirty_files.is_empty() && staged_files.is_empty() && untracked.is_empty()),
            "unstaged": dirty_files,
            "staged": staged_files,
            "untracked": untracked,
            "conflicted": conflicted,
        }))
    }
}

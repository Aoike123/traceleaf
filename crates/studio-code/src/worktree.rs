//! Git worktree concurrency supervisor.
//!
//! **Exit Gate #4** — every worktree lives under a *dedicated OS worktree root*
//! (default `<temp>/meridian-worktrees`, overridable via `MERIDIAN_WORKTREE_ROOT`).
//! Nothing is ever created inside the user's project directory: no `.meridian/`,
//! no `.vw/`, no scratch database.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use os_studio_sdk::{PrepareWorkspaceReq, WorkspaceHandle};

use crate::attention::{AttentionPort, MergeConflictReport, NullAttention};
use crate::diff::{DiffEngine, MergeState};
use crate::error::{CodeError, CodeResult};
use crate::git::GitRunner;
use crate::path_guard::{is_within, local_path, reject_links, resolve_real_root};

/// Environment variable overriding the OS worktree root.
pub const WORKTREE_ROOT_ENV: &str = "MERIDIAN_WORKTREE_ROOT";
/// Branch prefix used for every isolated worktree branch.
pub const BRANCH_PREFIX: &str = "meridian/wt";
/// Handle id prefix (`code:<thread_id>`).
pub const HANDLE_PREFIX: &str = "code";
/// Isolation ref prefix (`wt-<thread_id>`).
pub const ISOLATION_PREFIX: &str = "wt";
/// Directory prefix inside the worktree root.
const DIR_PREFIX: &str = "wt-";
/// Files `git worktree add` may drop into the new worktree (never hidden Meridian state).
const GIT_WELL_KNOWN: [&str; 6] = [
    ".git",
    ".gitattributes",
    ".gitignore",
    ".gitmodules",
    ".mailmap",
    ".hgignore",
];

/// Tuning knobs for the supervisor.
#[derive(Clone, Debug)]
pub struct WorktreeConfig {
    /// Dedicated OS directory that holds every worktree.
    pub root: PathBuf,
    /// Branch prefix; the branch is `<prefix>/<slug>`.
    pub branch_prefix: String,
    /// When `true`, `release_workspace` deletes the worktree directory as well as pruning.
    pub remove_on_release: bool,
    /// When `true`, a dirty worktree is kept (only metadata pruned) to avoid data loss.
    pub keep_dirty_on_release: bool,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            root: default_worktree_root(),
            branch_prefix: BRANCH_PREFIX.to_string(),
            remove_on_release: true,
            keep_dirty_on_release: true,
        }
    }
}

/// Resolves the dedicated OS worktree root, honouring `MERIDIAN_WORKTREE_ROOT`.
pub fn default_worktree_root() -> PathBuf {
    if let Some(raw) = std::env::var_os(WORKTREE_ROOT_ENV) {
        let trimmed = raw.to_string_lossy().trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    std::env::temp_dir().join("meridian-worktrees")
}

/// Deterministic ASCII slug for an arbitrary identifier.
///
/// Non `[A-Za-z0-9._-]` bytes collapse to `-`; the result is length-capped and
/// suffixed with a short digest so two different ids never collide.
pub fn slugify(raw: &str) -> String {
    let mut base = String::with_capacity(raw.len());
    let mut last_dash = false;
    for ch in raw.chars() {
        let keep = ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-';
        if keep {
            base.push(ch);
            last_dash = false;
        } else if !last_dash {
            base.push('-');
            last_dash = true;
        }
    }
    let trimmed = base.trim_matches('-').to_string();
    let trimmed = if trimmed.is_empty() {
        "thread".to_string()
    } else {
        trimmed
    };
    let capped: String = trimmed.chars().take(48).collect();
    let digest = crate::hash::digest_strs([raw]);
    format!("{capped}-{}", &digest[..8])
}

/// Describes one live worktree.
#[derive(Clone, Debug)]
pub struct WorktreeRecord {
    /// `code:<thread_id>`
    pub handle_id: String,
    /// `wt-<thread_id>`
    pub isolation_ref: String,
    /// Owning thread.
    pub thread_id: String,
    /// Owning workspace id.
    pub workspace_id: String,
    /// Role that requested the worktree.
    pub role_id: String,
    /// Original user repository (never written to).
    pub repo_root: PathBuf,
    /// Directory inside the dedicated worktree root.
    pub worktree_path: PathBuf,
    /// False for a plain directory prepared for an unborn repository.
    pub git_worktree: bool,
    /// Branch created for this worktree.
    pub branch: String,
    /// Base revision the branch was created from.
    pub base_ref: String,
    /// Creation timestamp (epoch millis).
    pub created_at_ms: i64,
}

impl WorktreeRecord {
    /// Serializes for tool payloads.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "handle_id": self.handle_id,
            "isolation_ref": self.isolation_ref,
            "thread_id": self.thread_id,
            "workspace_id": self.workspace_id,
            "role_id": self.role_id,
            "repo_root": crate::path_guard::to_posix(&self.repo_root),
            "worktree_path": crate::path_guard::to_posix(&self.worktree_path),
            "branch": self.branch,
            "base_ref": self.base_ref,
            "created_at_ms": self.created_at_ms,
        })
    }
}

/// Outcome of releasing a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseOutcome {
    /// Worktree removed from git and deleted from disk.
    Removed,
    /// Worktree was dirty and therefore preserved (metadata only pruned).
    KeptDirty,
    /// Handle was unknown — nothing to do.
    NotFound,
}

impl ReleaseOutcome {
    /// Stable wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::KeptDirty => "kept_dirty",
            Self::NotFound => "not_found",
        }
    }
}

/// Result of safely merging a worktree branch into `target_branch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeReport {
    /// Handle id of the merged worktree.
    pub handle_id: String,
    /// Worktree branch that was merged.
    pub source_branch: String,
    /// Target branch that received the merge.
    pub target_branch: String,
    /// Commit OID of `target_branch` after the merge.
    pub merged_commit: String,
    /// Commit OID of `target_branch` prior to the merge.
    pub before_commit: String,
    /// `true` when `target_branch` was fast-forwarded.
    pub fast_forward: bool,
}

impl MergeReport {
    /// Serializes for `code_worktree` merge payloads.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "merged": true,
            "state": "clean",
            "handle_id": self.handle_id,
            "source_branch": self.source_branch,
            "target_branch": self.target_branch,
            "merged_commit": self.merged_commit,
            "before_commit": self.before_commit,
            "fast_forward": self.fast_forward,
        })
    }
}

/// Concurrency supervisor over isolated git worktrees.
pub struct WorktreeSupervisor {
    git: GitRunner,
    diff: DiffEngine,
    config: WorktreeConfig,
    attention: Arc<dyn AttentionPort>,
    records: Mutex<BTreeMap<String, WorktreeRecord>>,
    op_locks: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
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

    fn op_lock(&self, handle_id: &str) -> Arc<Mutex<()>> {
        let mut locks = match self.op_locks.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if !locks.contains_key(handle_id) && locks.len() >= 512 {
            let live: std::collections::HashSet<String> = self.lock().keys().cloned().collect();
            locks.retain(|key, mutex| live.contains(key) || Arc::strong_count(mutex) > 1);
        }
        locks
            .entry(handle_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn prune_op_lock(&self, handle_id: &str) {
        let mut locks = match self.op_locks.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(entry) = locks.get(handle_id)
            && Arc::strong_count(entry) <= 2
        {
            locks.remove(handle_id);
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
        match self.records.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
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
        let _op_guard = match op_mutex.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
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
        let root = resolve_real_root(ancestor)?.join(root.strip_prefix(ancestor).unwrap());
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
        let _op_guard = match op_mutex.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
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
        let _op_guard = match op_mutex.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };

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

fn handle_id(thread_id: &str) -> String {
    format!("{HANDLE_PREFIX}:{thread_id}")
}

fn handle_from_record(record: &WorktreeRecord) -> WorkspaceHandle {
    WorkspaceHandle {
        handle_id: record.handle_id.clone(),
        effective_cwd: record.worktree_path.clone(),
        isolation_ref: record.isolation_ref.clone(),
    }
}

/// Epoch milliseconds; falls back to 0 if the clock is before the Unix epoch.
pub fn now_ms() -> i64 {
    os_core::time::now_ms()
}

/// Verifies that a directory tree contains no Meridian-owned hidden state.
///
/// Used by the Exit Gate #4 regression test and by `verify_edits`.
pub fn scan_for_hidden_state(root: &Path, max_entries: usize) -> Vec<String> {
    const FORBIDDEN: [&str; 2] = [".meridian", ".vw"];
    let mut found: Vec<String> = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut visited = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 || visited >= max_entries {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > max_entries {
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            if FORBIDDEN.contains(&name.as_str()) {
                found.push(crate::path_guard::to_posix(&path));
                continue;
            }
            if name == ".git" {
                continue;
            }
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir {
                stack.push((path, depth + 1));
            }
        }
    }
    found.sort();
    found
}

/// Lists top-level entries of a directory, excluding git bookkeeping files.
///
/// Used by the Exit Gate #4 assertion: after a full prepare → edit → release cycle,
/// the user repo must contain only what it started with.
pub fn list_user_visible_entries(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if GIT_WELL_KNOWN.contains(&name.as_str()) {
            continue;
        }
        out.push(name);
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests;

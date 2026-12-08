use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use os_core::locks::{
    HostFileLock, PhysicalDirId, acquire_file_lock, physical_dir_id, sha256_hex,
    try_acquire_file_lock,
};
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

#[derive(Clone, Debug)]
struct PersistedWorktreeMeta {
    handle_id: String,
    thread_id: String,
    workspace_id: String,
    repo_root: PathBuf,
    common_dir: PathBuf,
    worktree_path: PathBuf,
    git_worktree: bool,
    branch: String,
    #[expect(dead_code, reason = "persisted in lock metadata JSON for diagnostics")]
    base_ref: String,
}

fn normalize_lock_path_key(path: &Path) -> String {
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

fn paths_same_identity(a: &Path, b: &Path) -> bool {
    normalize_lock_path_key(a) == normalize_lock_path_key(b)
}

/// Concurrency supervisor over isolated git worktrees.
pub struct WorktreeSupervisor {
    pub(super) git: GitRunner,
    pub(super) diff: DiffEngine,
    config: WorktreeConfig,
    pub(super) attention: Arc<dyn AttentionPort>,
    records: Mutex<BTreeMap<String, WorktreeRecord>>,
    wt_locks: Mutex<BTreeMap<String, HostFileLock>>,
    dir_ids: Mutex<BTreeMap<String, (PhysicalDirId, PhysicalDirId)>>,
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
            wt_locks: Mutex::new(BTreeMap::new()),
            dir_ids: Mutex::new(BTreeMap::new()),
            op_locks: Mutex::new(BTreeMap::new()),
            repo_locks: Mutex::new(BTreeMap::new()),
        }
    }

    /// Returns the lock directory under `data_dir/locks` (or configured fallback).
    #[must_use]
    pub fn locks_dir(&self) -> PathBuf {
        self.config.locks_dir()
    }

    fn worktree_locks_dir(&self) -> PathBuf {
        self.locks_dir().join("worktrees")
    }

    pub(crate) fn canonical_common_dir(&self, repo_root: &Path) -> CodeResult<PathBuf> {
        let canonical_repo = resolve_real_root(repo_root)?;
        if let Ok(common) = self.git.run_ok(
            &canonical_repo,
            ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ) {
            let trimmed = common.trim();
            if !trimmed.is_empty()
                && let Ok(resolved) = resolve_real_root(Path::new(trimmed))
            {
                return Ok(resolved);
            }
        }
        Ok(canonical_repo)
    }

    fn worktree_lock_and_meta_paths(
        &self,
        common_dir: &Path,
        worktree_path: &Path,
    ) -> (PathBuf, PathBuf) {
        let input = format!(
            "{}\0{}",
            normalize_lock_path_key(common_dir),
            normalize_lock_path_key(worktree_path)
        );
        let key = sha256_hex(input.as_bytes());
        let dir = self.worktree_locks_dir();
        (
            dir.join(format!("wt-{key}.lock")),
            dir.join(format!("wt-{key}.json")),
        )
    }

    pub(crate) fn repo_lock_path(&self, common_dir: &Path) -> PathBuf {
        let key = sha256_hex(normalize_lock_path_key(common_dir).as_bytes());
        self.worktree_locks_dir().join(format!("repo-{key}.lock"))
    }

    pub(super) fn acquire_repo_file_lock(&self, repo_root: &Path) -> CodeResult<HostFileLock> {
        self.acquire_repo_file_lock_with_deadline(repo_root, None)
    }

    pub(super) fn acquire_repo_file_lock_with_deadline(
        &self,
        repo_root: &Path,
        deadline: Option<Instant>,
    ) -> CodeResult<HostFileLock> {
        let common_dir = self.canonical_common_dir(repo_root)?;
        let lock_path = self.repo_lock_path(&common_dir);
        let Some(dl) = deadline else {
            return acquire_file_lock(&lock_path).map_err(|e| CodeError::Io(e.to_string()));
        };
        let mut backoff_ms = 2u64;
        loop {
            if let Some(guard) =
                try_acquire_file_lock(&lock_path).map_err(|e| CodeError::Io(e.to_string()))?
            {
                return Ok(guard);
            }
            let now = Instant::now();
            if now >= dl {
                return Err(CodeError::Conflict(format!(
                    "timed out waiting for repository file lock `{}` before shutdown deadline",
                    lock_path.display()
                )));
            }
            std::thread::sleep(Duration::from_millis(backoff_ms).min(dl - now));
            backoff_ms = (backoff_ms * 2).min(20);
        }
    }

    fn lock_mutex_with_deadline<'a>(
        mutex: &'a Mutex<()>,
        deadline: Option<Instant>,
        label: &str,
    ) -> CodeResult<MutexGuard<'a, ()>> {
        let Some(dl) = deadline else {
            return Ok(mutex.lock().unwrap_or_else(PoisonError::into_inner));
        };
        let mut backoff_ms = 2u64;
        loop {
            match mutex.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(poisoned)) => return Ok(poisoned.into_inner()),
                Err(TryLockError::WouldBlock) => {
                    let now = Instant::now();
                    if now >= dl {
                        return Err(CodeError::Conflict(format!(
                            "timed out waiting for {label} before shutdown deadline"
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(backoff_ms).min(dl - now));
                    backoff_ms = (backoff_ms * 2).min(20);
                }
            }
        }
    }

    fn read_worktree_meta(meta_path: &Path) -> CodeResult<Option<PersistedWorktreeMeta>> {
        let raw = match std::fs::read_to_string(meta_path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let value: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|e| CodeError::Io(format!("corrupt worktree lock metadata: {e}")))?;
        let str_field = |key: &str| -> CodeResult<String> {
            value
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| CodeError::Io(format!("missing `{key}` in worktree lock metadata")))
        };
        Ok(Some(PersistedWorktreeMeta {
            handle_id: str_field("handle_id")?,
            thread_id: str_field("thread_id")?,
            workspace_id: str_field("workspace_id")?,
            repo_root: PathBuf::from(str_field("repo_root")?),
            common_dir: PathBuf::from(str_field("common_dir")?),
            worktree_path: PathBuf::from(str_field("worktree_path")?),
            git_worktree: value
                .get("git_worktree")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            branch: str_field("branch")?,
            base_ref: str_field("base_ref")?,
        }))
    }

    fn write_worktree_meta(
        meta_path: &Path,
        common_dir: &Path,
        record: &WorktreeRecord,
    ) -> CodeResult<()> {
        if let Some(parent) = meta_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let payload = serde_json::json!({
            "version": 1,
            "handle_id": record.handle_id,
            "thread_id": record.thread_id,
            "workspace_id": record.workspace_id,
            "role_id": record.role_id,
            "repo_root": crate::path_guard::to_posix(&record.repo_root),
            "common_dir": crate::path_guard::to_posix(common_dir),
            "worktree_path": crate::path_guard::to_posix(&record.worktree_path),
            "git_worktree": record.git_worktree,
            "branch": record.branch,
            "base_ref": record.base_ref,
            "owner_pid": std::process::id(),
            "created_at_ms": record.created_at_ms,
        });
        let encoded = serde_json::to_vec_pretty(&payload)
            .map_err(|e| CodeError::Io(format!("serialize worktree metadata: {e}")))?;
        let tmp = meta_path.with_extension(format!("json.{}.tmp", std::process::id()));
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(&encoded)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, meta_path)?;
        Ok(())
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
        let canonical = self.canonical_common_dir(repo_root)?;
        let mut locks = self
            .repo_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !locks.contains_key(&canonical) && locks.len() >= 512 {
            let live: HashSet<PathBuf> = self
                .lock()
                .values()
                .filter_map(|record| self.canonical_common_dir(&record.repo_root).ok())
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

    fn prune_repo_lock(&self, common_dir: &Path) {
        let still_live = self.lock().values().any(|record| {
            self.canonical_common_dir(&record.repo_root)
                .is_ok_and(|dir| paths_same_identity(&dir, common_dir))
        });
        if still_live {
            return;
        }
        let mut locks = self
            .repo_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = locks.get(common_dir)
            && Arc::strong_count(entry) <= 1
        {
            locks.remove(common_dir);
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
        let common_dir = self.canonical_common_dir(&repo_root)?;
        let key = handle_id(&req.thread_id);
        let op_mutex = self.op_lock(&key);
        let _op_guard = op_mutex.lock().unwrap_or_else(PoisonError::into_inner);
        let existing = self.lock().get(&key).cloned();
        if let Some(record) = existing {
            if !paths_same_identity(&record.repo_root, &repo_root)
                || record.workspace_id != req.workspace_id
            {
                return Err(CodeError::Conflict(
                    "thread is bound to another workspace".into(),
                ));
            }
            drop(_op_guard);
            self.verify_dispatch_worktree(&key)?;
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

        let (wt_lock_path, wt_meta_path) =
            self.worktree_lock_and_meta_paths(&common_dir, &worktree_path);
        let wt_host_lock = try_acquire_file_lock(&wt_lock_path)
            .map_err(|e| CodeError::Io(e.to_string()))?
            .ok_or_else(|| {
                CodeError::Conflict("worktree is actively owned by another host process".into())
            })?;

        let persisted_meta = Self::read_worktree_meta(&wt_meta_path)?;
        if let Some(meta) = &persisted_meta
            && (meta.handle_id != key
                || meta.thread_id != req.thread_id
                || meta.workspace_id != req.workspace_id
                || !paths_same_identity(&meta.repo_root, &repo_root)
                || !paths_same_identity(&meta.common_dir, &common_dir)
                || !paths_same_identity(&meta.worktree_path, &worktree_path))
            && worktree_path.try_exists()?
        {
            return Err(CodeError::Conflict(
                "worktree lock metadata belongs to another thread or repository".into(),
            ));
        }

        let git_worktree = if worktree_path.try_exists()? {
            if self.registered_worktree(&repo_root, &worktree_path)
                && self.git.current_branch(&worktree_path).as_deref() == Some(&branch)
            {
                true
            } else if persisted_meta.as_ref().is_some_and(|meta| {
                !meta.git_worktree
                    && meta.thread_id == req.thread_id
                    && meta.workspace_id == req.workspace_id
                    && paths_same_identity(&meta.repo_root, &repo_root)
                    && meta.branch == branch
            }) && self.git.is_unborn(&repo_root)
            {
                resolve_real_root(&worktree_path)?;
                false
            } else {
                return Err(CodeError::Conflict(
                    "existing directory is not this thread's worktree".into(),
                ));
            }
        } else if self.git.is_unborn(&repo_root) {
            std::fs::create_dir(&worktree_path)?;
            false
        } else {
            let repo_mutex = self.repo_lock(&repo_root)?;
            let _repo_guard = repo_mutex.lock().unwrap_or_else(PoisonError::into_inner);
            let _repo_file_lock = self.acquire_repo_file_lock(&repo_root)?;
            self.add_worktree_branch(&repo_root, &worktree_path, &branch, &base_ref)?;
            true
        };

        let repo_dir_id = physical_dir_id(&repo_root).map_err(|e| CodeError::Io(e.to_string()))?;
        let wt_dir_id =
            physical_dir_id(&worktree_path).map_err(|e| CodeError::Io(e.to_string()))?;
        let record = WorktreeRecord {
            handle_id: key.clone(),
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
        Self::write_worktree_meta(&wt_meta_path, &common_dir, &record)?;
        let handle = handle_from_record(&record);
        self.wt_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), wt_host_lock);
        self.dir_ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), (repo_dir_id, wt_dir_id));
        self.lock().insert(key, record);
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

    pub(super) fn registered_worktree(&self, repo: &Path, path: &Path) -> bool {
        self.check_registration(repo, path).unwrap_or(false)
    }

    fn check_registration(&self, repo: &Path, path: &Path) -> CodeResult<bool> {
        self.check_registration_with_branch(repo, path, None)
    }

    fn check_registration_with_branch(
        &self,
        repo: &Path,
        path: &Path,
        expected_branch: Option<&str>,
    ) -> CodeResult<bool> {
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
        if admin.join(back.trim_end()).canonicalize()? != gitfile.canonicalize()? {
            return Ok(false);
        }

        // Also confirm bidirectional registration in `git worktree list --porcelain -z`.
        let list_out = self
            .git
            .run_ok(repo, ["worktree", "list", "--porcelain", "-z"])?;
        let expected_branch_ref = expected_branch.map(|b| format!("refs/heads/{b}"));
        let mut current_wt: Option<PathBuf> = None;
        let mut current_branch: Option<String> = None;
        let mut matched_porcelain = false;
        let mut finish_stanza = |wt: Option<PathBuf>, branch: Option<String>| {
            if let Some(wt_path) = wt
                && let Ok(wt_real) = resolve_real_root(&wt_path)
                && paths_same_identity(&wt_real, &real)
            {
                let branch_ok = expected_branch_ref
                    .as_deref()
                    .is_none_or(|exp| branch.as_deref() == Some(exp));
                if branch_ok {
                    matched_porcelain = true;
                }
            }
        };
        for token in list_out.split('\0') {
            if token.is_empty() {
                finish_stanza(current_wt.take(), current_branch.take());
                continue;
            }
            if let Some(wt) = token.strip_prefix("worktree ") {
                current_wt = Some(PathBuf::from(wt));
            } else if let Some(branch) = token.strip_prefix("branch ") {
                current_branch = Some(branch.to_string());
            }
        }
        finish_stanza(current_wt.take(), current_branch.take());
        Ok(matched_porcelain)
    }

    /// Verifies physical directory identity and bidirectional Git worktree registration
    /// before executing any write or shell dispatch against a prepared worktree.
    pub fn verify_dispatch_worktree(&self, handle_id: &str) -> CodeResult<PathBuf> {
        let record = self
            .record(handle_id)
            .ok_or_else(|| CodeError::InvalidArgument("workspace is not prepared".into()))?;
        let expected_ids = self
            .dir_ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(handle_id)
            .copied()
            .ok_or_else(|| {
                CodeError::Conflict("worktree physical identity is no longer registered".into())
            })?;

        let real_repo = resolve_real_root(&record.repo_root)?;
        let real_wt = resolve_real_root(&record.worktree_path)?;
        let actual_repo_id =
            physical_dir_id(&real_repo).map_err(|e| CodeError::Io(e.to_string()))?;
        let actual_wt_id = physical_dir_id(&real_wt).map_err(|e| CodeError::Io(e.to_string()))?;
        if actual_repo_id != expected_ids.0 || actual_wt_id != expected_ids.1 {
            return Err(CodeError::Conflict(
                "worktree or repository physical directory identity changed since prepare".into(),
            ));
        }

        if record.git_worktree {
            if !self
                .check_registration_with_branch(&real_repo, &real_wt, Some(&record.branch))
                .unwrap_or(false)
            {
                return Err(CodeError::Conflict(
                    "worktree bidirectional git registration verification failed".into(),
                ));
            }
        } else {
            if real_wt.join(".git").exists() {
                return Err(CodeError::Conflict(
                    "unborn worktree unexpectedly gained a .git entry".into(),
                ));
            }
            if !self.git.is_unborn(&real_repo) {
                return Err(CodeError::Conflict(
                    "unborn repository state changed before dispatch".into(),
                ));
            }
        }
        Ok(real_wt)
    }

    /// Looks up a live record by handle id.
    pub fn record(&self, handle_id: &str) -> Option<WorktreeRecord> {
        self.lock().get(handle_id).cloned()
    }

    /// Returns `true` when this supervisor currently holds an OS lock for `handle_id`.
    #[must_use]
    pub fn has_active_lock(&self, handle_id: &str) -> bool {
        self.wt_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(handle_id)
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
        self.release_with_deadline(handle_id, None)
    }

    /// Releases a worktree within `deadline`, returning a timeout conflict if lock
    /// acquisition or git cleanup cannot finish in time (leaving locks intact for retry).
    pub fn release_with_deadline(
        &self,
        handle_id: &str,
        deadline: Option<Instant>,
    ) -> CodeResult<ReleaseOutcome> {
        let op_mutex = self.op_lock(handle_id);
        let _op_guard = Self::lock_mutex_with_deadline(&op_mutex, deadline, "worktree op lock")?;
        let Some(record) = self.lock().get(handle_id).cloned() else {
            return Ok(ReleaseOutcome::NotFound);
        };

        let common_dir = self
            .canonical_common_dir(&record.repo_root)
            .unwrap_or_else(|_| record.repo_root.clone());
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
                    let repo_mutex = self.repo_lock(&record.repo_root)?;
                    let _repo_guard =
                        Self::lock_mutex_with_deadline(&repo_mutex, deadline, "repo mutex")?;
                    let _repo_file_lock =
                        self.acquire_repo_file_lock_with_deadline(&record.repo_root, deadline)?;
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
        if outcome == ReleaseOutcome::Removed {
            let (_, wt_meta_path) =
                self.worktree_lock_and_meta_paths(&common_dir, &record.worktree_path);
            let _ = std::fs::remove_file(&wt_meta_path);
        }
        self.lock().remove(handle_id);
        self.wt_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(handle_id);
        self.dir_ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(handle_id);
        self.prune_op_lock(handle_id);
        self.prune_repo_lock(&common_dir);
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

    /// Releases every live worktree within a shared `deadline`, failing closed on timeout
    /// so un-released locks remain held for subsequent shutdown retries.
    pub fn release_all_with_deadline(
        &self,
        deadline: Instant,
    ) -> CodeResult<Vec<(String, ReleaseOutcome)>> {
        let handles: Vec<String> = self.lock().keys().cloned().collect();
        let mut results = Vec::with_capacity(handles.len());
        for handle in handles {
            if Instant::now() >= deadline {
                return Err(CodeError::Conflict(format!(
                    "worktree release timed out before releasing `{handle}`"
                )));
            }
            let outcome = self.release_with_deadline(&handle, Some(deadline))?;
            results.push((handle, outcome));
        }
        Ok(results)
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

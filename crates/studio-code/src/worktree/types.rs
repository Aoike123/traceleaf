use std::path::PathBuf;

use os_studio_sdk::WorkspaceHandle;

/// Environment variable overriding the OS worktree root.
pub(crate) const WORKTREE_ROOT_ENV: &str = "MERIDIAN_WORKTREE_ROOT";
/// Branch prefix used for every isolated worktree branch.
pub(crate) const BRANCH_PREFIX: &str = "meridian/wt";
/// Handle id prefix (`code:<thread_id>`).
pub(crate) const HANDLE_PREFIX: &str = "code";
/// Isolation ref prefix (`wt-<thread_id>`).
pub(crate) const ISOLATION_PREFIX: &str = "wt";

/// Tuning knobs for the supervisor.
#[derive(Clone, Debug)]
pub struct WorktreeConfig {
    /// Dedicated OS directory that holds every worktree.
    pub root: PathBuf,
    /// Optional external host data directory whose `locks/` subdirectory stores
    /// cross-process worktree and file-edit lock metadata.
    pub data_dir: Option<PathBuf>,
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
            data_dir: None,
            branch_prefix: BRANCH_PREFIX.to_string(),
            remove_on_release: true,
            keep_dirty_on_release: true,
        }
    }
}

impl WorktreeConfig {
    /// Returns the external lock directory used for worktree and file-edit leases.
    #[must_use]
    pub fn locks_dir(&self) -> PathBuf {
        if let Some(dir) = &self.data_dir {
            return dir.join("locks");
        }
        if let Some(raw) = std::env::var_os("MERIDIAN_DATA_DIR") {
            let trimmed = raw.to_string_lossy().trim().to_string();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("locks");
            }
        }
        self.root.join("locks")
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
pub(crate) fn slugify(raw: &str) -> String {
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
    pub(crate) handle_id: String,
    /// `wt-<thread_id>`
    pub(crate) isolation_ref: String,
    /// Owning thread.
    pub(crate) thread_id: String,
    /// Owning workspace id.
    pub(crate) workspace_id: String,
    /// Role that requested the worktree.
    pub(crate) role_id: String,
    /// Original user repository (never written to).
    pub(crate) repo_root: PathBuf,
    /// Directory inside the dedicated worktree root.
    pub(crate) worktree_path: PathBuf,
    /// False for a plain directory prepared for an unborn repository.
    pub(crate) git_worktree: bool,
    /// Branch created for this worktree.
    pub(crate) branch: String,
    /// Base revision the branch was created from.
    pub(crate) base_ref: String,
    /// Creation timestamp (epoch millis).
    pub(crate) created_at_ms: i64,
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
    pub(crate) handle_id: String,
    /// Worktree branch that was merged.
    pub(crate) source_branch: String,
    /// Target branch that received the merge.
    pub(crate) target_branch: String,
    /// Commit OID of `target_branch` after the merge.
    pub(crate) merged_commit: String,
    /// Commit OID of `target_branch` prior to the merge.
    pub(crate) before_commit: String,
    /// `true` when `target_branch` was fast-forwarded.
    pub(crate) fast_forward: bool,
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

pub(crate) fn handle_id(thread_id: &str) -> String {
    format!("{HANDLE_PREFIX}:{thread_id}")
}

pub(crate) fn handle_from_record(record: &WorktreeRecord) -> WorkspaceHandle {
    WorkspaceHandle {
        handle_id: record.handle_id.clone(),
        effective_cwd: record.worktree_path.clone(),
        isolation_ref: record.isolation_ref.clone(),
    }
}

/// Epoch milliseconds; falls back to 0 if the clock is before the Unix epoch.
pub(crate) fn now_ms() -> i64 {
    os_core::time::now_ms()
}

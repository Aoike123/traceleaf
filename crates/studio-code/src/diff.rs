//! Diff parsing (`--numstat` + unified hunks) and single-file revert engine.
//!
//! The wire shape intentionally mirrors `apps/web/src/contracts/os.ts::CodeDiffFile`
//! so the D65 UI can render a diff box without any extra translation layer.

mod parse;
pub use parse::{
    parse_name_status, parse_numstat, parse_porcelain_status, parse_unified, split_unified,
};

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use crate::error::{CodeError, CodeResult};
use crate::git::GitRunner;
use crate::path_guard::{FileParent, open_workspace_file, writable_path};

/// Coarse per-file change classification surfaced to the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffStatus {
    /// Tracked file with content changes.
    Modified,
    /// New file (untracked or staged addition).
    Added,
    /// File reverted back to the base revision by this engine.
    Reverted,
}

impl DiffStatus {
    /// Wire string used by `CodeDiffFile.status`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Modified => "modified",
            Self::Added => "added",
            Self::Reverted => "reverted",
        }
    }

    fn from_git_code(code: &str) -> Self {
        if code.starts_with('A') || code == "??" {
            Self::Added
        } else {
            Self::Modified
        }
    }
}

/// One changed file inside a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    /// Owning worktree id (e.g. `wt-<thread_id>`).
    pub worktree_id: String,
    /// Branch that carries the change.
    pub branch: String,
    /// Repository-relative path, always forward-slash separated.
    pub file_path: String,
    /// Inserted line count.
    pub additions: u32,
    /// Deleted line count.
    pub deletions: u32,
    /// Coarse status.
    pub status: DiffStatus,
    /// Unified diff text for this file (may be empty when truncated or binary).
    pub hunk: String,
    /// True when git reported the file as binary (`-\t-` in `--numstat`).
    pub binary: bool,
}

impl FileDiff {
    /// Serializes into the exact JSON shape the web UI expects.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "worktree_id": self.worktree_id,
            "branch": self.branch,
            "file_path": self.file_path,
            "additions": self.additions,
            "deletions": self.deletions,
            "status": self.status.as_str(),
            "hunk": self.hunk,
            "binary": self.binary,
        })
    }
}

/// Aggregate diff payload for a worktree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeDiff {
    /// Owning worktree id.
    pub worktree_id: String,
    /// Branch that carries the changes.
    pub branch: String,
    /// Base revision the diff is computed against.
    pub base_ref: String,
    /// Per-file entries, sorted by path for determinism.
    pub files: Vec<FileDiff>,
}

impl WorktreeDiff {
    /// Sum of insertions across all files.
    pub fn total_additions(&self) -> u32 {
        self.files.iter().map(|f| f.additions).sum()
    }

    /// Sum of deletions across all files.
    pub fn total_deletions(&self) -> u32 {
        self.files.iter().map(|f| f.deletions).sum()
    }

    /// True when nothing changed.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Serializes into the UI-facing payload (including totals).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "worktree_id": self.worktree_id,
            "branch": self.branch,
            "base_ref": self.base_ref,
            "additions": self.total_additions(),
            "deletions": self.total_deletions(),
            "files": self.files.iter().map(FileDiff::to_json).collect::<Vec<_>>(),
        })
    }
}

/// Outcome of a single-file revert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevertOutcome {
    /// Tracked file restored to the base revision.
    Restored,
    /// Untracked / newly added file removed from disk.
    RemovedAdded,
    /// Nothing to do — the file already matches the base revision.
    Unchanged,
}

impl RevertOutcome {
    /// Stable wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Restored => "restored",
            Self::RemovedAdded => "removed_added",
            Self::Unchanged => "unchanged",
        }
    }
}

/// Result of `revert_file`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevertReport {
    /// Repository-relative path that was reverted.
    pub file_path: String,
    /// What actually happened.
    pub outcome: RevertOutcome,
    /// `true` when the file existed in the base revision.
    pub tracked_in_base: bool,
}

/// Conflict state discovered by a non-destructive merge probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeState {
    /// `source` merges cleanly into `target`.
    Clean,
    /// `source` cannot merge cleanly; paths listed.
    Conflicted(Vec<String>),
    /// Probe could not be completed (missing refs, unsupported git).
    Unknown(String),
}

impl MergeState {
    /// True when the probe proved a clean merge.
    pub fn is_clean(&self) -> bool {
        matches!(self, Self::Clean)
    }

    /// Conflicted paths, empty when clean or unknown.
    pub fn conflicts(&self) -> &[String] {
        match self {
            Self::Conflicted(paths) => paths.as_slice(),
            _ => &[],
        }
    }

    /// Wire string for the tool payload.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Conflicted(_) => "conflicted",
            Self::Unknown(_) => "unknown",
        }
    }
}

/// Which layers to include in a diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffScope {
    /// Uncommitted work only (staged + unstaged + untracked).
    Worktree,
    /// Committed work on the branch relative to its base.
    Branch,
    /// Both, merged per path.
    All,
}

impl DiffScope {
    /// Parses the tool argument; unknown values fall back to [`DiffScope::All`].
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or("all").trim().to_ascii_lowercase().as_str() {
            "worktree" | "unstaged" | "working" => Self::Worktree,
            "branch" | "committed" | "base" => Self::Branch,
            _ => Self::All,
        }
    }

    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Branch => "branch",
            Self::All => "all",
        }
    }
}

/// Tuning knobs for diff collection.
#[derive(Clone, Debug)]
pub struct DiffOptions {
    /// Which layers to include.
    pub scope: DiffScope,
    /// Maximum bytes of hunk text retained per file (`0` = unlimited).
    pub max_hunk_bytes: usize,
    /// Maximum number of files returned (`0` = unlimited).
    pub max_files: usize,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            scope: DiffScope::All,
            max_hunk_bytes: 200_000,
            max_files: 500,
        }
    }
}

/// Stateless diff engine bound to a git runner.
#[derive(Clone, Debug)]
pub struct DiffEngine {
    git: GitRunner,
}

impl Default for DiffEngine {
    fn default() -> Self {
        Self::new(GitRunner::default())
    }
}

impl DiffEngine {
    /// Creates an engine using the given git runner (injectable for tests).
    pub fn new(git: GitRunner) -> Self {
        Self { git }
    }

    /// Borrows the underlying runner (used by the worktree supervisor).
    pub fn git(&self) -> &GitRunner {
        &self.git
    }

    /// Collects a full diff for `repo_path`.
    pub fn collect(
        &self,
        repo_path: &Path,
        worktree_id: &str,
        branch: &str,
        base_ref: &str,
        opts: &DiffOptions,
    ) -> CodeResult<WorktreeDiff> {
        let mut additions: BTreeMap<String, (u32, u32, bool)> = BTreeMap::new();
        let mut hunks: BTreeMap<String, String> = BTreeMap::new();
        let mut statuses: BTreeMap<String, String> = BTreeMap::new();

        let include_worktree = matches!(opts.scope, DiffScope::Worktree | DiffScope::All);
        let include_branch = matches!(opts.scope, DiffScope::Branch | DiffScope::All);

        if include_branch && !base_ref.is_empty() && !base_ref.eq_ignore_ascii_case("HEAD") {
            let numstat = self
                .git
                .run(repo_path, ["diff", "--numstat", "--find-renames", base_ref])?;
            if numstat.ok {
                for (path, stats) in parse_numstat(&numstat.stdout) {
                    additions.insert(path, stats);
                }
            }
            let name_status = self.git.run(
                repo_path,
                ["diff", "--name-status", "--find-renames", base_ref],
            )?;
            if name_status.ok {
                statuses.extend(parse_name_status(&name_status.stdout));
            }
            let patch = self.git.run(
                repo_path,
                ["diff", "--unified=3", "--find-renames", base_ref],
            )?;
            if patch.ok {
                hunks.extend(parse_unified(&patch.stdout));
            }
        }

        if include_worktree {
            // Unstaged (tracked).
            let numstat = self
                .git
                .run(repo_path, ["diff", "--numstat", "--find-renames"])?;
            if numstat.ok {
                for (path, stats) in parse_numstat(&numstat.stdout) {
                    add_counts(&mut additions, &path, stats);
                }
            }
            let patch = self
                .git
                .run(repo_path, ["diff", "--unified=3", "--find-renames"])?;
            if patch.ok {
                for (path, hunk) in split_unified(&patch.stdout) {
                    hunks.entry(path).or_insert(hunk);
                }
            }
            // Staged.
            let staged_numstat = self.git.run(
                repo_path,
                ["diff", "--cached", "--numstat", "--find-renames"],
            )?;
            if staged_numstat.ok {
                for (path, stats) in parse_numstat(&staged_numstat.stdout) {
                    add_counts(&mut additions, &path, stats);
                }
            }
            let staged_patch = self.git.run(
                repo_path,
                ["diff", "--cached", "--unified=3", "--find-renames"],
            )?;
            if staged_patch.ok {
                for (path, hunk) in split_unified(&staged_patch.stdout) {
                    hunks.entry(path).or_insert(hunk);
                }
            }
            // Untracked.
            for path in self.git.untracked_files(repo_path) {
                let mut bytes = Vec::new();
                open_workspace_file(repo_path, &path)?.read_to_end(&mut bytes)?;
                let binary = bytes.contains(&0);
                let text = String::from_utf8_lossy(&bytes);
                let lines = if binary {
                    0
                } else {
                    text.lines().count() as u32
                };
                add_counts(&mut additions, &path, (lines, 0, binary));
                statuses.insert(path.clone(), "??".to_string());
                hunks.entry(path.clone()).or_insert_with(|| {
                    if binary {
                        return format!("Binary files /dev/null and b/{path} differ\n");
                    }
                    let mut hunk = format!("@@ -0,0 +1,{lines} @@\n");
                    for line in text.lines() {
                        hunk.push('+');
                        hunk.push_str(line);
                        hunk.push('\n');
                    }
                    hunk
                });
            }
            // Status codes from porcelain (authoritative for staged renames/deletes).
            if let Ok(status) = self.git.run(repo_path, ["status", "--porcelain"])
                && status.ok
            {
                for (path, code) in parse_porcelain_status(&status.stdout) {
                    statuses.insert(path, code);
                }
            }
        }

        let capacity = if opts.max_files == 0 {
            additions.len()
        } else {
            additions.len().min(opts.max_files)
        };
        let mut files = Vec::with_capacity(capacity);
        for (path, (add, del, binary)) in additions {
            crate::path_guard::assert_within_root(repo_path, &path)?;
            if opts.max_files > 0 && files.len() >= opts.max_files {
                break;
            }
            let code = statuses.get(&path).map(String::as_str).unwrap_or("M");
            let mut hunk = hunks.remove(&path).unwrap_or_default();
            if opts.max_hunk_bytes > 0 && hunk.len() > opts.max_hunk_bytes {
                hunk = truncate_utf8(&hunk, opts.max_hunk_bytes);
                hunk.push_str("\n... [hunk truncated by studio-code]\n");
            }
            files.push(FileDiff {
                worktree_id: worktree_id.to_string(),
                branch: branch.to_string(),
                file_path: path,
                additions: add,
                deletions: del,
                status: DiffStatus::from_git_code(code),
                hunk,
                binary,
            });
        }

        Ok(WorktreeDiff {
            worktree_id: worktree_id.to_string(),
            branch: branch.to_string(),
            base_ref: base_ref.to_string(),
            files,
        })
    }

    /// Restores a single file to its base-revision state.
    ///
    /// - Tracked in base → restore the index and worktree from the resolved commit.
    /// - Untracked / absent from base → removed from disk.
    ///
    /// The path is validated against the repo root first, so `..`, UNC and NUL
    /// inputs are rejected before git is ever invoked.
    pub fn revert_file(
        &self,
        repo_path: &Path,
        base_ref: &str,
        file_path: &str,
    ) -> CodeResult<RevertReport> {
        #[cfg(unix)]
        if file_path.contains('\\') {
            return Err(CodeError::PathViolation(
                "ambiguous backslash in Git file path".into(),
            ));
        }
        let literal = file_path.replace('\\', "/");
        if literal.starts_with(':')
            || literal.contains(['*', '?', '[', ']'])
            || literal.ends_with('/')
        {
            return Err(CodeError::InvalidArgument(
                "expected one literal file path".into(),
            ));
        }
        let (cwd, abs) = writable_path(repo_path, &literal)?;
        let rel = crate::path_guard::to_posix(
            abs.strip_prefix(&cwd)
                .map_err(|_| CodeError::PathViolation("file outside workspace".into()))?,
        );
        if rel.is_empty() || rel.starts_with(':') || abs.is_dir() {
            return Err(CodeError::InvalidArgument(
                "revert requires one file".into(),
            ));
        }
        let base = if base_ref.is_empty() {
            "HEAD"
        } else {
            base_ref
        };
        let oid = self.git.run_ok(
            &cwd,
            [
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{base}^{{commit}}"),
            ],
        )?;
        let tree = self.git.run_ok(
            &cwd,
            [
                "--literal-pathspecs",
                "ls-tree",
                "-z",
                "--full-tree",
                &oid,
                "--",
                &rel,
            ],
        )?;
        let tracked = !tree.is_empty();
        if tracked {
            let (header, name) = tree
                .split_once('\t')
                .ok_or_else(|| CodeError::Git("invalid ls-tree entry".into()))?;
            if name.strip_suffix('\0') != Some(&rel)
                || !(header.starts_with("100644 blob ") || header.starts_with("100755 blob "))
            {
                return Err(CodeError::InvalidArgument(
                    "revert requires a regular file in the base commit".into(),
                ));
            }
        }
        // A missing on-disk directory may still select a whole subtree in the index.
        let index = self
            .git
            .run_ok(&cwd, ["--literal-pathspecs", "ls-files", "-z", "--", &rel])?;
        if index.split_terminator('\0').any(|name| name != rel) {
            return Err(CodeError::InvalidArgument(
                "revert would affect other index entries".into(),
            ));
        }
        let outcome = if tracked || !index.is_empty() {
            self.git.run_ok(
                &cwd,
                [
                    "--literal-pathspecs",
                    "restore",
                    "--source",
                    &oid,
                    "--staged",
                    "--worktree",
                    "--",
                    &rel,
                ],
            )?;
            if tracked {
                RevertOutcome::Restored
            } else {
                RevertOutcome::RemovedAdded
            }
        } else if abs.try_exists()? {
            let parent = FileParent::new(&cwd, &abs, false)?;
            parent.open(crate::path_guard::FileAccess::Read)?;
            parent.remove_file()?;
            RevertOutcome::RemovedAdded
        } else {
            RevertOutcome::Unchanged
        };
        Ok(RevertReport {
            file_path: rel,
            outcome,
            tracked_in_base: tracked,
        })
    }

    /// Files currently in an unmerged state inside the repo.
    pub fn conflicted_files(&self, repo_path: &Path) -> Vec<String> {
        self.git.conflicted_files(repo_path)
    }

    /// Non-destructive merge probe used by `code_worktree` / `verify_edits`.
    pub fn merge_state(&self, repo_path: &Path, target: &str, source: &str) -> MergeState {
        match self.git.merge_conflicts(repo_path, target, source) {
            Ok(paths) if paths.is_empty() => MergeState::Clean,
            Ok(paths) => MergeState::Conflicted(paths),
            Err(err) => MergeState::Unknown(err.to_string()),
        }
    }
}

/// Truncates to at most `cap` bytes without splitting a UTF-8 code point.
fn truncate_utf8(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn add_counts(map: &mut BTreeMap<String, (u32, u32, bool)>, path: &str, stats: (u32, u32, bool)) {
    map.entry(path.to_string())
        .and_modify(|existing| {
            existing.0 = existing.0.saturating_add(stats.0);
            existing.1 = existing.1.saturating_add(stats.1);
            existing.2 = existing.2 || stats.2;
        })
        .or_insert(stats);
}

#[cfg(test)]
mod tests;

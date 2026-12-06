//! Diff parsing (`--numstat` + unified hunks) and single-file revert engine.
//!
//! The wire shape intentionally mirrors `apps/web/src/contracts/os.ts::CodeDiffFile`
//! so the D65 UI can render a diff box without any extra translation layer.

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

/// Pure `--numstat` parser.
///
/// Handles binary rows (`-\t-`), renames (`old => new`) and CRLF endings.
/// Returns a map keyed by the *new* path, sorted deterministically by the `BTreeMap`.
pub fn parse_numstat(raw: &str) -> BTreeMap<String, (u32, u32, bool)> {
    let mut out = BTreeMap::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let added = parts.next().unwrap_or("");
        let deleted = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("");
        if path.is_empty() {
            continue;
        }
        let binary = added.trim() == "-" || deleted.trim() == "-";
        let additions = added.trim().parse::<u32>().unwrap_or(0);
        let deletions = deleted.trim().parse::<u32>().unwrap_or(0);
        let path = normalize_rename_path(path);
        out.insert(path, (additions, deletions, binary));
    }
    out
}

/// Normalizes git's rename notation (`a => b`, `pre/{a => b}/post`) to the new path.
fn normalize_rename_path(path: &str) -> String {
    let trimmed = path.trim();
    if !trimmed.contains("=>") {
        return trimmed.replace('\\', "/");
    }
    if let (Some(open), Some(close)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if open < close {
            let prefix = &trimmed[..open];
            let suffix = &trimmed[close + 1..];
            let inner = &trimmed[open + 1..close];
            if let Some((_, new_part)) = inner.split_once("=>") {
                return format!("{prefix}{}{suffix}", new_part.trim()).replace('\\', "/");
            }
        }
    }
    match trimmed.split_once("=>") {
        Some((_, new_part)) => new_part.trim().replace('\\', "/"),
        None => trimmed.replace('\\', "/"),
    }
}

/// Splits a multi-file unified diff into `(path, hunk_text)` pairs.
///
/// `diff --git a/<p> b/<p>` is authoritative; `+++ b/<p>` is used as a fallback.
pub fn split_unified(raw: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut current: Option<(String, String)> = None;
    let mut saw_hunk_header = false;

    for line in raw.split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
        if let Some(rest) = trimmed.strip_prefix("diff --git ") {
            if let Some(entry) = current.take() {
                out.push(entry);
            }
            saw_hunk_header = false;
            let path = parse_diff_git_header(rest);
            current = Some((path, String::new()));
            continue;
        }
        let Some((_, buf)) = current.as_mut() else {
            continue;
        };
        if trimmed.starts_with("index ")
            || trimmed.starts_with("new file mode")
            || trimmed.starts_with("deleted file mode")
            || trimmed.starts_with("similarity index")
            || trimmed.starts_with("rename from ")
            || trimmed.starts_with("rename to ")
            || trimmed.starts_with("old mode")
            || trimmed.starts_with("new mode")
            || trimmed.starts_with("--- ")
            || trimmed.starts_with("+++ ")
            || trimmed.starts_with("Binary files ")
            || trimmed.starts_with("GIT binary patch")
        {
            continue;
        }
        if trimmed.starts_with("@@") {
            saw_hunk_header = true;
        }
        if saw_hunk_header {
            buf.push_str(line);
        }
    }
    if let Some(entry) = current.take() {
        out.push(entry);
    }
    out
}

fn parse_diff_git_header(rest: &str) -> String {
    // Prefer the `b/` side; fall back to `a/` for deletions.
    if let Some(idx) = rest.find(" b/") {
        return rest[idx + 3..].trim().replace('\\', "/");
    }
    if let Some(stripped) = rest.strip_prefix("a/") {
        return stripped.trim().replace('\\', "/");
    }
    rest.trim().replace('\\', "/")
}

/// Parses a unified diff and returns an **ordered** map of path → hunk text.
pub fn parse_unified(raw: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (path, hunk) in split_unified(raw) {
        out.entry(path).or_insert_with(|| hunk);
    }
    out
}

/// Parses `--name-status` output into a path → status-code map.
pub fn parse_name_status(raw: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let Some(code) = parts.next() else { continue };
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            continue;
        }
        // Renames carry both old and new path; the new path wins.
        let path = rest.last().copied().unwrap_or("");
        if path.is_empty() {
            continue;
        }
        out.insert(path.replace('\\', "/"), code.trim().to_string());
    }
    out
}

/// Parses porcelain v1 `git status --porcelain` output into path → status code.
///
/// Renames (`R  old -> new`) resolve to the new path.
pub fn parse_porcelain_status(raw: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.len() < 4 {
            continue;
        }
        let code = match line.get(..2) {
            Some(code) => code,
            None => continue,
        };
        let rest = line.get(3..).unwrap_or("").trim();
        if rest.is_empty() {
            continue;
        }
        let path = match rest.split_once(" -> ") {
            Some((_, new_path)) => new_path.trim(),
            None => rest,
        };
        out.insert(path.replace('\\', "/"), code.trim().to_string());
    }
    out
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
            if let Ok(status) = self.git.run(repo_path, ["status", "--porcelain"]) {
                if status.ok {
                    for (path, code) in parse_porcelain_status(&status.stdout) {
                        statuses.insert(path, code);
                    }
                }
            }
        }

        let mut files: Vec<FileDiff> = Vec::new();
        for (path, (add, del, binary)) in &additions {
            crate::path_guard::assert_within_root(repo_path, path)?;
            if opts.max_files > 0 && files.len() >= opts.max_files {
                break;
            }
            let code = statuses
                .get(path)
                .cloned()
                .unwrap_or_else(|| "M".to_string());
            let mut hunk = hunks.get(path).cloned().unwrap_or_default();
            if opts.max_hunk_bytes > 0 && hunk.len() > opts.max_hunk_bytes {
                hunk = truncate_utf8(&hunk, opts.max_hunk_bytes);
                hunk.push_str("\n... [hunk truncated by studio-code]\n");
            }
            files.push(FileDiff {
                worktree_id: worktree_id.to_string(),
                branch: branch.to_string(),
                file_path: path.clone(),
                additions: *add,
                deletions: *del,
                status: DiffStatus::from_git_code(&code),
                hunk,
                binary: *binary,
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
        let rel = crate::path_guard::to_posix(abs.strip_prefix(&cwd).unwrap());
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
mod tests {
    use super::*;

    #[test]
    fn numstat_parsing_handles_binary_and_renames() {
        let raw = "3\t1\tsrc/a.rs\n-\t-\tassets/clip.mp4\n2\t0\told/{x => y}/z.rs\n";
        let parsed = parse_numstat(raw);
        assert_eq!(parsed.get("src/a.rs"), Some(&(3, 1, false)));
        assert_eq!(parsed.get("assets/clip.mp4"), Some(&(0, 0, true)));
        assert_eq!(parsed.get("old/y/z.rs"), Some(&(2, 0, false)));
    }

    #[test]
    fn numstat_handles_crlf() {
        let parsed = parse_numstat("1\t2\tsrc/b.rs\r\n");
        assert_eq!(parsed.get("src/b.rs"), Some(&(1, 2, false)));
    }

    #[test]
    fn unified_split_keeps_only_hunks() {
        let raw = "\
diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,2 +1,3 @@
 keep
-old
+new
+extra
diff --git a/src/b.rs b/src/b.rs
new file mode 100644
--- /dev/null
+++ b/src/b.rs
@@ -0,0 +1 @@
+hello
";
        let parts = split_unified(raw);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].0, "src/a.rs");
        assert!(parts[0].1.starts_with("@@ -1,2 +1,3 @@"));
        assert!(!parts[0].1.contains("index "));
        assert!(!parts[0].1.contains("--- "));
        assert!(parts[0].1.contains("+extra\n"));
        assert_eq!(parts[1].0, "src/b.rs");
        assert!(parts[1].1.contains("+hello\n"));
    }

    #[test]
    fn diff_git_header_prefers_b_side() {
        assert_eq!(parse_diff_git_header("a/src/a.rs b/src/a.rs"), "src/a.rs");
        assert_eq!(
            parse_diff_git_header("a/deleted.rs b/deleted.rs"),
            "deleted.rs"
        );
    }

    #[test]
    fn name_status_and_porcelain_parsing() {
        let ns = parse_name_status("M\tsrc/a.rs\nR100\told.rs\tnew.rs\n");
        assert_eq!(ns.get("src/a.rs").map(String::as_str), Some("M"));
        assert_eq!(ns.get("new.rs").map(String::as_str), Some("R100"));

        let porcelain =
            parse_porcelain_status(" M src/a.rs\n?? new/file.rs\nR  old.rs -> new.rs\n");
        assert_eq!(porcelain.get("src/a.rs").map(String::as_str), Some("M"));
        assert_eq!(porcelain.get("new/file.rs").map(String::as_str), Some("??"));
        assert_eq!(porcelain.get("new.rs").map(String::as_str), Some("R"));
    }

    #[test]
    fn diff_status_mapping() {
        assert_eq!(DiffStatus::from_git_code("??"), DiffStatus::Added);
        assert_eq!(DiffStatus::from_git_code("A"), DiffStatus::Added);
        assert_eq!(DiffStatus::from_git_code("M"), DiffStatus::Modified);
        assert_eq!(DiffStatus::from_git_code("R100"), DiffStatus::Modified);
    }

    #[test]
    fn scope_parsing_defaults_to_all() {
        assert_eq!(DiffScope::parse(Some("worktree")), DiffScope::Worktree);
        assert_eq!(DiffScope::parse(Some("BRANCH")), DiffScope::Branch);
        assert_eq!(DiffScope::parse(None), DiffScope::All);
        assert_eq!(DiffScope::parse(Some("nonsense")), DiffScope::All);
    }

    #[test]
    fn merge_state_helpers() {
        assert!(MergeState::Clean.is_clean());
        assert_eq!(MergeState::Clean.kind(), "clean");
        let conflicted = MergeState::Conflicted(vec!["a.rs".into()]);
        assert_eq!(conflicted.conflicts(), ["a.rs".to_string()]);
        assert_eq!(conflicted.kind(), "conflicted");
        assert_eq!(MergeState::Unknown("x".into()).kind(), "unknown");
    }

    #[test]
    fn file_diff_json_matches_ui_contract() {
        let d = FileDiff {
            worktree_id: "wt-1".into(),
            branch: "feat/x".into(),
            file_path: "src/a.rs".into(),
            additions: 2,
            deletions: 1,
            status: DiffStatus::Modified,
            hunk: "@@ -1 +1,2 @@\n".into(),
            binary: false,
        };
        let v = d.to_json();
        assert_eq!(v["worktree_id"], "wt-1");
        assert_eq!(v["branch"], "feat/x");
        assert_eq!(v["file_path"], "src/a.rs");
        assert_eq!(v["additions"], 2);
        assert_eq!(v["deletions"], 1);
        assert_eq!(v["status"], "modified");
        assert_eq!(v["hunk"], "@@ -1 +1,2 @@\n");
    }

    #[test]
    fn revert_file_rejects_traversal_and_missing_base() {
        let cwd = std::env::temp_dir().join(format!(
            "meridian-diff-guard-{}-{}",
            std::process::id(),
            crate::worktree::now_ms()
        ));
        std::fs::create_dir_all(&cwd).unwrap();
        let engine = DiffEngine::default();
        for bad in ["../escape.txt", "bad\0file.txt", r"\\srv\share\x"] {
            let err = engine.revert_file(&cwd, "HEAD", bad).unwrap_err();
            assert_eq!(err.kind(), "path_violation", "input {bad}");
        }
        assert_eq!(
            engine.revert_file(&cwd, "HEAD", ".").unwrap_err().kind(),
            "invalid_argument"
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn truncate_utf8_never_splits_a_code_point() {
        // 'é' is two bytes; cutting at 1 must back off to 0.
        assert_eq!(truncate_utf8("aé", 2), "a");
        assert_eq!(truncate_utf8("aé", 3), "aé");
        assert_eq!(truncate_utf8("abc", 10), "abc");
        assert_eq!(truncate_utf8("abc", 0), "");
    }

    #[test]
    fn add_counts_accumulates() {
        let mut map = BTreeMap::new();
        add_counts(&mut map, "a.rs", (1, 2, false));
        add_counts(&mut map, "a.rs", (3, 4, true));
        assert_eq!(map.get("a.rs"), Some(&(4, 6, true)));
    }
}

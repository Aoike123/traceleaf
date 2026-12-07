use std::path::{Path, PathBuf};

/// Maximum directory recursion depth under `root` (`0` = `root` itself).
const MAX_SCAN_DEPTH: usize = 6;

/// Files `git worktree add` may drop into the new worktree (never hidden Meridian state).
const GIT_WELL_KNOWN: [&str; 6] = [
    ".git",
    ".gitattributes",
    ".gitignore",
    ".gitmodules",
    ".mailmap",
    ".hgignore",
];

fn normalize_ntfs_segment(name: &str) -> &str {
    // Strip NTFS Alternate Data Stream suffix (`name:stream`) and trailing dots/spaces
    // that Win32 path resolution folds to the same file or directory name.
    let before_ads = name.split(':').next().unwrap_or(name);
    before_ads.trim_end_matches(['.', ' '])
}

/// Returns `true` when `name` matches `.meridian` or `.vw` (case-insensitive,
/// accounting for NTFS trailing dots/spaces and alternate data streams).
pub(crate) fn is_forbidden_hidden_segment(name: &str) -> bool {
    let norm = normalize_ntfs_segment(name);
    norm.eq_ignore_ascii_case(".meridian") || norm.eq_ignore_ascii_case(".vw")
}

/// Returns `true` when `name` matches `.git` (case-insensitive, accounting for
/// NTFS trailing dots/spaces and alternate data streams).
pub(crate) fn is_git_segment(name: &str) -> bool {
    normalize_ntfs_segment(name).eq_ignore_ascii_case(".git")
}

/// Returns `true` when any path segment in a candidate Git tree/diff targets
/// `.meridian`, `.vw`, or `.git` (case-insensitive, with NTFS trailing dot/space
/// and ADS normalization).
#[must_use]
pub fn has_forbidden_tree_segment(rel_path: &str) -> bool {
    rel_path
        .split(['/', '\\'])
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .any(|seg| is_forbidden_hidden_segment(seg) || is_git_segment(seg))
}

/// Scans a collection of repository-relative tree/diff paths and returns any
/// sorted unique paths containing `.meridian`, `.vw`, or `.git` segments.
#[must_use]
pub fn scan_git_tree_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut hits: Vec<String> = paths
        .into_iter()
        .filter(|path| has_forbidden_tree_segment(path))
        .map(|path| path.replace('\\', "/"))
        .collect();
    hits.sort();
    hits.dedup();
    hits
}

/// Structured result of [`scan_for_hidden_state`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HiddenScanResult {
    /// Sorted POSIX paths of any forbidden `.meridian` or `.vw` entries discovered.
    pub hits: Vec<String>,
    /// `true` only when every directory and entry under `root` was inspected.
    pub complete: bool,
    /// Reason the scan stopped early or encountered unreadable entries (`None` when `complete` is `true`).
    pub truncated_reason: Option<String>,
}

/// Verifies that a directory tree contains no Meridian-owned hidden state.
///
/// Reports `complete == false` with `truncated_reason` whenever depth limits,
/// entry limits, or directory read errors prevent an exhaustive scan.
pub fn scan_for_hidden_state(root: &Path, max_entries: usize) -> HiddenScanResult {
    let mut hits: Vec<String> = Vec::new();
    let mut truncated_reason: Option<String> = None;
    let mut record_truncation = |reason: String| {
        if truncated_reason.is_none() {
            truncated_reason = Some(reason);
        }
    };

    if max_entries == 0 {
        return HiddenScanResult {
            hits,
            complete: false,
            truncated_reason: Some("entry limit reached (max_entries = 0)".to_string()),
        };
    }

    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut visited = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_SCAN_DEPTH {
            record_truncation(format!(
                "depth limit exceeded at {} (max_depth = {MAX_SCAN_DEPTH})",
                crate::path_guard::to_posix(&dir)
            ));
            continue;
        }
        if visited >= max_entries {
            record_truncation(format!("entry limit reached (max_entries = {max_entries})"));
            break;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) => {
                record_truncation(format!(
                    "failed to read directory {}: {err}",
                    crate::path_guard::to_posix(&dir)
                ));
                continue;
            }
        };
        for entry_res in entries {
            if visited >= max_entries {
                record_truncation(format!("entry limit reached (max_entries = {max_entries})"));
                break;
            }
            let entry = match entry_res {
                Ok(entry) => entry,
                Err(err) => {
                    record_truncation(format!(
                        "failed to read directory entry in {}: {err}",
                        crate::path_guard::to_posix(&dir)
                    ));
                    continue;
                }
            };
            visited += 1;
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            if is_forbidden_hidden_segment(&name) {
                hits.push(crate::path_guard::to_posix(&path));
                continue;
            }
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(err) => {
                    record_truncation(format!(
                        "failed to inspect entry type for {}: {err}",
                        crate::path_guard::to_posix(&path)
                    ));
                    continue;
                }
            };
            if file_type.is_dir() {
                if depth >= MAX_SCAN_DEPTH {
                    record_truncation(format!(
                        "depth limit reached at {} (max_depth = {MAX_SCAN_DEPTH})",
                        crate::path_guard::to_posix(&path)
                    ));
                    continue;
                }
                stack.push((path, depth + 1));
            }
        }
    }
    hits.sort();
    HiddenScanResult {
        hits,
        complete: truncated_reason.is_none(),
        truncated_reason,
    }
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
        if GIT_WELL_KNOWN
            .iter()
            .any(|well_known| name.eq_ignore_ascii_case(well_known))
        {
            continue;
        }
        out.push(name);
    }
    out.sort();
    out
}

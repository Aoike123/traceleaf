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
    const FORBIDDEN: [&str; 2] = [".meridian", ".vw"];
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
            if FORBIDDEN.contains(&name.as_str()) {
                hits.push(crate::path_guard::to_posix(&path));
                continue;
            }
            if name == ".git" {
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
        if GIT_WELL_KNOWN.contains(&name.as_str()) {
            continue;
        }
        out.push(name);
    }
    out.sort();
    out
}

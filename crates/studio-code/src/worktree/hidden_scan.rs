use std::path::{Path, PathBuf};

/// Files `git worktree add` may drop into the new worktree (never hidden Meridian state).
const GIT_WELL_KNOWN: [&str; 6] = [
    ".git",
    ".gitattributes",
    ".gitignore",
    ".gitmodules",
    ".mailmap",
    ".hgignore",
];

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

//! Decode Git diff output, including rename and binary-file records.

use std::collections::BTreeMap;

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

pub(super) fn parse_diff_git_header(rest: &str) -> String {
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

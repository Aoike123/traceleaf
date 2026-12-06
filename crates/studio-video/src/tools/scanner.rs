use super::collation::sort_names;
use super::hash::Sha256;
use super::path_guard::{
    absolute, hidden, is_link, lstat, no_symlinks, resolve_safe_workspace_path, workspace_root,
};
use super::{Result, ToolError};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub struct WorkspaceScanSummary {
    pub root_path: PathBuf,
    pub has_canvas: bool,
    pub total_files: usize,
    pub truncated: bool,
    pub by_extension: BTreeMap<String, usize>,
    pub sample_files: Vec<String>,
    pub state_hash: String,
}

#[derive(Debug, Serialize)]
pub struct LegacyHomeScan {
    pub home_dir: PathBuf,
    pub exists: bool,
    pub assets_dir_exists: bool,
    pub methods_dir_exists: bool,
    pub asset_files: Vec<String>,
    pub method_files: Vec<String>,
}

pub(crate) fn legacy_home(raw: Option<&Path>) -> Result<PathBuf> {
    match raw.filter(|s| !s.as_os_str().is_empty() && !s.to_string_lossy().trim().is_empty()) {
        Some(p) => absolute(p),
        None => absolute(
            &std::env::home_dir()
                .ok_or_else(|| ToolError::Invalid("home directory unavailable".into()))?
                .join(".video-workbench"),
        ),
    }
}

pub(super) fn plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|s| s.is_dir() && !is_link(&s))
        && no_symlinks(path).is_ok()
}

/// Iterative depth-first traversal matches the worker's per-directory ordering and entry limit.
pub(super) fn walk_files(
    dir: &Path,
    max_depth: usize,
    limit: usize,
    skip: impl Fn(&str, bool) -> bool,
) -> (Vec<String>, bool) {
    fn names(dir: &Path) -> Vec<String> {
        if !plain_dir(dir) {
            return vec![];
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return vec![];
        };
        let mut names: Vec<_> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        sort_names(&mut names);
        names
    }
    let mut stack = vec![(dir.to_path_buf(), names(dir).into_iter())];
    let mut files = Vec::new();
    while let Some((parent, entries)) = stack.last_mut() {
        let Some(name) = entries.next() else {
            stack.pop();
            continue;
        };
        if files.len() >= limit {
            return (files, true);
        }
        let path = parent.join(&name);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_link(&meta) || skip(&name, meta.is_dir()) {
            continue;
        }
        if meta.is_dir() && stack.len() <= max_depth {
            let children = names(&path);
            stack.push((path, children.into_iter()));
        } else if meta.is_file() {
            files.push(
                path.strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
    (files, false)
}

// Node path.extname keeps a trailing dot, but a single leading dot is not a suffix.
pub(super) fn extension(name: &str) -> &str {
    let name = name.rsplit('/').next().unwrap_or(name);
    name.rfind('.')
        .filter(|&i| i > 0 && name != "..")
        .map(|i| &name[i..])
        .unwrap_or("")
}

pub fn scan_workspace(root: &Path) -> Result<WorkspaceScanSummary> {
    let root_path = workspace_root(root)?;
    let (files, truncated) = walk_files(&root_path, 10, 2000, |name, dir| {
        hidden(name) || dir && matches!(name, ".git" | "node_modules" | ".next" | "dist" | "target")
    });
    let mut digest = Sha256::new();
    let mut by_extension = BTreeMap::new();
    for name in &files {
        digest.update(name.as_bytes());
        digest.update(b"\n");
        let ext = extension(name);
        let ext = if ext.is_empty() { "(no_ext)" } else { ext };
        *by_extension.entry(ext.to_lowercase()).or_insert(0) += 1;
    }
    Ok(WorkspaceScanSummary {
        root_path,
        has_canvas: files.iter().any(|p| p == "canvas.json"),
        total_files: files.len(),
        truncated,
        by_extension,
        sample_files: files.into_iter().take(40).collect(),
        state_hash: digest.finish()[..16].into(),
    })
}

pub fn read_canvas(root: &Path) -> Result<Value> {
    let path = resolve_safe_workspace_path(root, "canvas.json")?.abs_path;
    if lstat(&path)?.is_none() {
        return Ok(json!({"exists":false}));
    }
    let parsed: Result<Value> = (|| Ok(serde_json::from_slice(&fs::read(&path)?)?))();
    Ok(match parsed {
        Ok(canvas) => json!({"exists":true,"path":path,"canvas":canvas}),
        Err(e) => json!({"exists":true,"path":path,"error":e.to_string()}),
    })
}

pub fn scan_legacy_home(home: Option<&Path>) -> Result<LegacyHomeScan> {
    let home_dir = legacy_home(home)?;
    let assets = home_dir.join("assets");
    let methods = home_dir.join("methods");
    let list = |d: &Path| walk_files(d, usize::MAX, 500, |_, _| false).0;
    Ok(LegacyHomeScan {
        exists: plain_dir(&home_dir),
        assets_dir_exists: plain_dir(&assets),
        methods_dir_exists: plain_dir(&methods),
        asset_files: list(&assets),
        method_files: list(&methods),
        home_dir,
    })
}

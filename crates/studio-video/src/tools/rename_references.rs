//! Reference updates for a workspace rename. The caller holds the workspace write lock.
use super::node_io::{MAX_JSON_DOC_BYTES, read_bounded_bytes};
use super::path_guard::{WorkspacePath, resolve_safe_workspace_path};
use super::storage::atomic_write;
use super::{Result, ToolError, list_dir};
use serde_json::{Value, json};
use std::{io::Write, path::Path};

struct ReferenceEdit {
    path: WorkspacePath,
    before: Vec<u8>,
    after: Vec<u8>,
}

fn rewrite(value: &mut Value, from: &str, to: &str) -> bool {
    let Some(path) = value.as_str() else {
        return false;
    };
    let normal = path.replace('\\', "/");
    if normal == from {
        *value = Value::String(to.into());
    } else if let Some(rest) = normal
        .strip_prefix(from)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        *value = Value::String(format!("{to}/{rest}"));
    } else {
        return false;
    }
    true
}

fn collect(root: &Path, from: &str, to: &str) -> Result<Vec<ReferenceEdit>> {
    let mut dirs = vec![String::new()];
    let mut edits = Vec::new();
    while let Some(dir) = dirs.pop() {
        let listing = list_dir(root, &json!({"path":dir,"recursive":false}))?;
        if listing["truncated"] == true {
            return Err(ToolError::Invalid(format!(
                "incomplete directory listing: {dir}"
            )));
        }
        for entry in listing["entries"].as_array().into_iter().flatten() {
            let Some(rel) = entry["path"].as_str() else {
                continue;
            };
            if entry["dir"] == true {
                dirs.push(rel.to_owned());
                continue;
            }
            let canvas = rel == "canvas.json";
            if !canvas && !rel.to_ascii_lowercase().ends_with(".composition.json") {
                continue;
            }
            let path = resolve_safe_workspace_path(root, rel)?;
            let before = read_bounded_bytes(&path.abs_path, MAX_JSON_DOC_BYTES, rel)?;
            let mut doc: Value = serde_json::from_slice(&before)?;
            if !doc.is_object() {
                return Err(ToolError::Invalid(format!(
                    "invalid project document: {rel}"
                )));
            }
            let mut changed = false;
            if canvas {
                if let Some(path) = doc.get_mut("rootComposition") {
                    changed |= rewrite(path, from, to);
                }
                if let Some(sources) = doc.get_mut("productSources").and_then(Value::as_object_mut)
                {
                    for source in sources.values_mut() {
                        if let Some(path) = source.get_mut("compositionPath") {
                            changed |= rewrite(path, from, to);
                        }
                    }
                }
                for node in doc["nodes"].as_array_mut().into_iter().flatten() {
                    if let Some(asset) = node.get_mut("asset") {
                        changed |= rewrite(asset, from, to);
                    }
                }
            } else if let Some(sources) = doc["sources"].as_object_mut() {
                for source in sources.values_mut() {
                    if let Some(path) = source.get_mut("path") {
                        changed |= rewrite(path, from, to);
                    }
                }
            }
            if changed {
                let after = serde_json::to_vec_pretty(&doc)?;
                edits.push(ReferenceEdit {
                    path,
                    before,
                    after,
                });
            }
        }
    }
    Ok(edits)
}

impl ReferenceEdit {
    fn publish(&self, root: &Path, rollback: bool) -> Result<()> {
        let (expected, next) = if rollback {
            (&self.after, &self.before)
        } else {
            (&self.before, &self.after)
        };
        let rel = &self.path.rel_path;
        atomic_write(
            &self.path.abs_path,
            |candidate| super::file_ops::verify_safe_target(root, rel, &self.path, candidate),
            |f| Ok(f.write_all(next)?),
            || {
                if &read_bounded_bytes(&self.path.abs_path, MAX_JSON_DOC_BYTES, rel)? != expected {
                    return Err(ToolError::Conflict(format!(
                        "external edit during rename: {rel}"
                    )));
                }
                Ok(())
            },
        )?;
        Ok(())
    }
}

pub(super) fn with_reference_updates(
    root: &Path,
    from: &str,
    to: &str,
    rename: impl FnOnce() -> Result<()>,
) -> Result<Vec<String>> {
    if from == "canvas.json" || to == "canvas.json" {
        return Err(ToolError::Invalid(
            "canvas.json is the workspace document".into(),
        ));
    }
    let edits = collect(root, from, to)?;
    let mut committed = 0;
    let operation = (|| {
        for edit in &edits {
            edit.publish(root, false)?;
            committed += 1;
        }
        rename()
    })();
    if let Err(error) = operation {
        let mut failed = Vec::new();
        for edit in edits[..committed].iter().rev() {
            if let Err(cause) = edit.publish(root, true) {
                failed.push(format!("{}: {cause}", edit.path.rel_path));
            }
        }
        if !failed.is_empty() {
            return Err(ToolError::Conflict(format!(
                "{error}; review references in {}",
                failed.join(", ")
            )));
        }
        return Err(error);
    }
    Ok(edits.into_iter().map(|edit| edit.path.rel_path).collect())
}

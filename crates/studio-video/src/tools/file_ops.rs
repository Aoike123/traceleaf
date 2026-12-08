//! Safe workspace directory/file CRUD operations (`vw_file_ops`) backed by
//! `path_guard` and `ManagedTrashStore` for soft-delete & restore.

use super::path_guard::{
    RegisteredProjectRoots, VerifiedDir, WorkspacePath, is_link, is_within_normalized, lstat,
    no_symlinks, resolve_safe_workspace_path, same, workspace_root,
};
use super::storage::{ensure_dir, with_target_lock};
use super::{Result, ToolError, VideoSessionCtx, opt_bool, string_arg};
use crate::project::trash::rename_exclusive;
use crate::project::{ManagedTrashStore, TrashError};
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

fn trash_err(err: TrashError) -> ToolError {
    match err {
        TrashError::Io(e) => ToolError::Io(e),
        TrashError::Conflict(msg) => ToolError::Conflict(msg),
        other => ToolError::Invalid(other.to_string()),
    }
}

pub(super) fn verify_safe_target(
    root: &Path,
    raw: &str,
    initial: &WorkspacePath,
    candidate: &Path,
) -> Result<()> {
    let now = resolve_safe_workspace_path(root, raw)?;
    if !same(&now.abs_path, &initial.abs_path) {
        return Err(ToolError::Conflict("target path changed".into()));
    }
    let verified = if same(candidate, &initial.real_root) {
        workspace_root(root)?
    } else {
        resolve_safe_workspace_path(&initial.real_root, candidate)?.abs_path
    };
    if !same(&verified, candidate) {
        return Err(ToolError::Conflict("publication path changed".into()));
    }
    Ok(())
}

fn lock_pair<T>(p1: &Path, p2: &Path, op: impl FnOnce() -> Result<T>) -> Result<T> {
    #[cfg(windows)]
    let (k1, k2) = (
        p1.to_string_lossy().to_lowercase(),
        p2.to_string_lossy().to_lowercase(),
    );
    #[cfg(not(windows))]
    let (k1, k2) = (p1.to_path_buf(), p2.to_path_buf());
    if k1 == k2 {
        return with_target_lock(p1, op);
    }
    if k1 < k2 {
        with_target_lock(p1, || with_target_lock(p2, op))
    } else {
        with_target_lock(p2, || with_target_lock(p1, op))
    }
}

fn open_trash_store(
    data_dir: &Path,
    registered_roots: &[PathBuf],
    ctx: &VideoSessionCtx,
) -> Result<ManagedTrashStore> {
    let workspace_id = if ctx.workspace_id.trim().is_empty() {
        "ws_default"
    } else {
        ctx.workspace_id.as_str()
    };
    let roots = RegisteredProjectRoots::default();
    roots.register(&ctx.root_path)?;
    for extra in registered_roots {
        roots.register(extra)?;
    }
    ManagedTrashStore::new(data_dir, workspace_id, &ctx.root_path)
        .and_then(|store| store.with_registered_roots(roots))
        .map_err(trash_err)
}

fn op_mkdir(root: &Path, args: &Value) -> Result<(Value, Vec<String>)> {
    let _workspace = crate::project::workspace_write_lock(root)?;
    let raw = string_arg(args, "path")?;
    let initial = resolve_safe_workspace_path(root, raw)?;
    with_target_lock(&initial.abs_path, || {
        verify_safe_target(root, raw, &initial, &initial.abs_path)?;
        if let Some(meta) = lstat(&initial.abs_path)? {
            if meta.is_dir() && !is_link(&meta) {
                return Ok((
                    json!({
                        "action": "mkdir",
                        "path": initial.rel_path,
                        "created": false,
                    }),
                    Vec::new(),
                ));
            }
            return Err(ToolError::Conflict(format!(
                "path already exists and is not a directory: {}",
                initial.rel_path
            )));
        }
        ensure_dir(&initial.abs_path, &|candidate| {
            verify_safe_target(root, raw, &initial, candidate)
        })?;
        Ok((
            json!({
                "action": "mkdir",
                "path": initial.rel_path,
                "created": true,
            }),
            vec![initial.rel_path.clone()],
        ))
    })
}

fn op_rename_or_move(root: &Path, action: &str, args: &Value) -> Result<(Value, Vec<String>)> {
    let _workspace = crate::project::workspace_write_lock(root)?;
    let src_raw = string_arg(args, "path")?;
    let dst_raw = string_arg(args, "target_path")?;
    let src = resolve_safe_workspace_path(root, src_raw)?;
    let dst = resolve_safe_workspace_path(root, dst_raw)?;

    if same(&src.abs_path, &dst.abs_path) {
        return Err(ToolError::Invalid(
            "source path and target_path must differ".into(),
        ));
    }
    if is_within_normalized(&src.abs_path, &dst.abs_path) {
        return Err(ToolError::Invalid(
            "cannot move a directory into itself".into(),
        ));
    }

    lock_pair(&src.abs_path, &dst.abs_path, || {
        verify_safe_target(root, src_raw, &src, &src.abs_path)?;
        verify_safe_target(root, dst_raw, &dst, &dst.abs_path)?;

        let src_meta = lstat(&src.abs_path)?.ok_or_else(|| {
            ToolError::Invalid(format!("source path not found: {}", src.rel_path))
        })?;
        if is_link(&src_meta) {
            return Err(ToolError::Invalid(format!(
                "refusing to {action} symlink: {}",
                src.rel_path
            )));
        }
        if lstat(&dst.abs_path)?.is_some() {
            return Err(ToolError::Conflict(format!(
                "target_path already exists: {}",
                dst.rel_path
            )));
        }

        let src_parent = src
            .abs_path
            .parent()
            .ok_or_else(|| ToolError::Invalid("missing source parent directory".into()))?;
        let dst_parent = dst
            .abs_path
            .parent()
            .ok_or_else(|| ToolError::Invalid("missing destination parent directory".into()))?;

        ensure_dir(dst_parent, &|candidate| {
            verify_safe_target(root, dst_raw, &dst, candidate)
        })?;
        no_symlinks(&src.abs_path)?;
        no_symlinks(dst_parent)?;
        let _src_dir = VerifiedDir::open(src_parent)?;
        let _dst_dir = VerifiedDir::open(dst_parent)?;

        verify_safe_target(root, src_raw, &src, &src.abs_path)?;
        verify_safe_target(root, dst_raw, &dst, &dst.abs_path)?;

        let mut written = super::rename_references::with_reference_updates(
            root,
            &src.rel_path,
            &dst.rel_path,
            || {
                verify_safe_target(root, src_raw, &src, &src.abs_path)?;
                verify_safe_target(root, dst_raw, &dst, &dst.abs_path)?;
                rename_exclusive(&src.abs_path, &dst.abs_path).map_err(|e| {
                    if e.kind() == ErrorKind::AlreadyExists {
                        ToolError::Conflict(format!("target_path already exists: {}", dst.rel_path))
                    } else {
                        e.into()
                    }
                })
            },
        )?;
        written.extend([src.rel_path.clone(), dst.rel_path.clone()]);

        Ok((
            json!({
                "action": action,
                "path": src.rel_path,
                "target_path": dst.rel_path,
            }),
            written,
        ))
    })
}

fn op_delete(
    data_dir: &Path,
    registered_roots: &[PathBuf],
    ctx: &VideoSessionCtx,
    args: &Value,
) -> Result<(Value, Vec<String>)> {
    let raw = string_arg(args, "path")?;
    let target = resolve_safe_workspace_path(&ctx.root_path, raw)?;
    let store = open_trash_store(data_dir, registered_roots, ctx)?;
    let actor = if ctx.role_id.trim().is_empty() {
        "video"
    } else {
        ctx.role_id.as_str()
    };
    let entry = store
        .soft_delete(&target.rel_path, actor)
        .map_err(trash_err)?;
    Ok((
        json!({
            "action": "delete",
            "path": entry.relative_path,
            "trash_id": entry.id,
            "entry": entry,
        }),
        vec![entry.relative_path],
    ))
}

fn op_restore(
    data_dir: &Path,
    registered_roots: &[PathBuf],
    ctx: &VideoSessionCtx,
    args: &Value,
) -> Result<(Value, Vec<String>)> {
    let store = open_trash_store(data_dir, registered_roots, ctx)?;
    let overwrite = opt_bool(args, &["overwrite"])?.unwrap_or(false);
    let trash_id = args
        .get("trash_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let entry = if let Some(id) = trash_id {
        store
            .restore_with_overwrite(id, overwrite)
            .map_err(trash_err)?
    } else {
        let raw_path = string_arg(args, "path")?;
        let target = resolve_safe_workspace_path(&ctx.root_path, raw_path)?;
        let items = store.list().map_err(trash_err)?;
        let matched = items
            .into_iter()
            .find(|e| e.relative_path == target.rel_path)
            .ok_or_else(|| {
                ToolError::Invalid(format!(
                    "no trash entry found for path: {}",
                    target.rel_path
                ))
            })?;
        store
            .restore_with_overwrite(&matched.id, overwrite)
            .map_err(trash_err)?
    };

    Ok((
        json!({
            "action": "restore",
            "path": entry.relative_path,
            "trash_id": entry.id,
            "entry": entry,
        }),
        vec![entry.relative_path],
    ))
}

pub fn file_ops(
    data_dir: &Path,
    registered_roots: &[PathBuf],
    ctx: &VideoSessionCtx,
    args: &Value,
) -> Result<(Value, Vec<String>)> {
    let action = string_arg(args, "action")?;
    match action {
        "mkdir" => op_mkdir(&ctx.root_path, args),
        "rename" | "move" => op_rename_or_move(&ctx.root_path, action, args),
        "delete" => op_delete(data_dir, registered_roots, ctx, args),
        "restore" => op_restore(data_dir, registered_roots, ctx, args),
        other => Err(ToolError::Invalid(format!(
            "unsupported vw_file_ops action: {other}"
        ))),
    }
}

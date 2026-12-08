//! Canonical workspace paths and the host's set of protected session roots.

mod verified;
pub(crate) use verified::{
    VerifiedDir, file_identity, open_regular, open_regular_for_sync, verify_open,
};

use super::{Result, ToolError};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard};

/// Host-observed session roots. An external write holds a read guard so a new
/// registration and the write have a well-defined order.
#[derive(Clone, Debug, Default)]
pub struct RegisteredProjectRoots(Arc<RwLock<HashSet<PathBuf>>>);

impl RegisteredProjectRoots {
    pub fn register(&self, path: &Path) -> Result<()> {
        let root = resolve_canonical_path(path)?;
        if self.read().contains(&root) {
            return Ok(());
        }
        self.0
            .write()
            .map_err(|_| ToolError::Invalid("registered project roots lock poisoned".into()))?
            .insert(root);
        Ok(())
    }

    pub fn read(&self) -> RwLockReadGuard<'_, HashSet<PathBuf>> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[derive(Debug, Clone)]
pub struct WorkspacePath {
    pub real_root: PathBuf,
    pub abs_path: PathBuf,
    pub rel_path: String,
}

fn unsafe_path(path: &Path) -> ToolError {
    ToolError::Invalid(format!("unsafe path: {}", path.display()))
}

pub(crate) fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes directory junctions and other reparse points.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

pub(crate) fn lstat(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn checked_spelling(path: &Path) -> Result<PathBuf> {
    let raw = path.to_str().ok_or_else(|| unsafe_path(path))?;
    let portable = raw.replace('\\', "/");
    if raw.is_empty()
        || raw.contains('\0')
        || portable.starts_with("//")
        || portable.split('/').any(|seg| seg == "..")
    {
        return Err(unsafe_path(path));
    }
    let path = PathBuf::from(portable);
    for c in path.components() {
        if let Component::Normal(name) = c {
            let name = name.to_string_lossy();
            let stem = name
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end()
                .to_ascii_uppercase();
            let numbered = stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"));
            if name.ends_with(['.', ' '])
                || name.contains([':', '*', '?', '<', '>', '|', '"'])
                || name.chars().any(|c| c < ' ')
                || matches!(
                    stem.as_str(),
                    "NUL" | "CON" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
                )
                || numbered.is_some_and(|n| {
                    matches!(
                        n,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            {
                return Err(unsafe_path(&path));
            }
        }
    }
    #[cfg(windows)]
    if !path.is_absolute()
        && (path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))))
    {
        return Err(unsafe_path(&path));
    }
    Ok(path)
}

pub(crate) fn absolute(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(checked_spelling(path)?)?;
    Ok(path.components().collect())
}

fn native_realpath(path: &Path) -> Result<PathBuf> {
    let real = fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if let Some(Component::Prefix(prefix)) = real.components().next() {
            if let Prefix::VerbatimDisk(_) = prefix.kind() {
                // Keep wire paths and subsequent validation in ordinary drive notation.
                if let Some(dos) = real.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
                    return Ok(PathBuf::from(dos));
                }
            }
            if !matches!(prefix.kind(), Prefix::Disk(_)) {
                return Err(unsafe_path(path));
            }
        }
    }
    Ok(real)
}

/// Canonicalizes the nearest existing ancestor, including links, then appends the missing suffix.
pub fn resolve_canonical_path(path: impl AsRef<Path>) -> Result<PathBuf> {
    let abs = absolute(path.as_ref())?;
    for ancestor in abs.ancestors() {
        if let Some(meta) = lstat(ancestor)? {
            let mut real = native_realpath(ancestor)?; // A dangling link is an error.
            let Ok(suffix) = abs.strip_prefix(ancestor) else {
                continue;
            };
            if !suffix.as_os_str().is_empty() {
                if !meta.is_dir() && !real.is_dir() {
                    return Err(unsafe_path(ancestor));
                }
                real.push(suffix);
            }
            return Ok(real);
        }
    }
    Err(unsafe_path(&abs))
}

fn equal_component(a: &OsStr, b: &OsStr) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Both arguments must already be normalized absolute paths.
pub fn is_within_normalized(root: impl AsRef<Path>, candidate: impl AsRef<Path>) -> bool {
    let root = root.as_ref();
    let candidate = candidate.as_ref();
    let normalized = |p: &Path| {
        let raw = p.as_os_str().as_encoded_bytes();
        let separator = |b: &u8| matches!(b, b'/' | b'\\');
        p.is_absolute()
            && !raw.contains(&0)
            && !(raw.len() >= 2 && separator(&raw[0]) && separator(&raw[1]))
            && !raw.split(separator).any(|part| part == b"..")
    };
    let mut parts = candidate.components();
    normalized(root)
        && normalized(candidate)
        && root.components().all(|r| {
            parts
                .next()
                .is_some_and(|p| equal_component(r.as_os_str(), p.as_os_str()))
        })
}

pub(crate) fn same(a: &Path, b: &Path) -> bool {
    is_within_normalized(a, b) && is_within_normalized(b, a)
}

pub(crate) fn is_reserved_segment(name: &str) -> bool {
    let normalized = name.trim_end_matches(['.', ' ']);
    normalized.eq_ignore_ascii_case(".git")
        || normalized.eq_ignore_ascii_case(".meridian")
        || normalized.eq_ignore_ascii_case(".vw")
}

pub(crate) fn hidden(name: &str) -> bool {
    is_reserved_segment(name)
}

pub(crate) fn reject_hidden(path: &Path) -> Result<()> {
    if path
        .components()
        .any(|c| hidden(&c.as_os_str().to_string_lossy()))
    {
        return Err(ToolError::Invalid(format!(
            "hidden metadata directory forbidden: {}",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) fn no_symlinks(path: &Path) -> Result<()> {
    for part in path.ancestors() {
        if lstat(part)?.is_some_and(|meta| is_link(&meta)) {
            return Err(ToolError::Invalid(format!(
                "symlink path segment blocked: {}",
                part.display()
            )));
        }
    }
    Ok(())
}

pub(crate) fn workspace_root(root: &Path) -> Result<PathBuf> {
    let root = native_realpath(&absolute(root)?)?;
    if !fs::metadata(&root)?.is_dir() {
        return Err(unsafe_path(&root));
    }
    Ok(root)
}

pub fn resolve_safe_workspace_path(
    root: impl AsRef<Path>,
    target: impl AsRef<Path>,
) -> Result<WorkspacePath> {
    resolve_workspace_path(root.as_ref(), target.as_ref(), false)
}

pub(crate) fn resolve_workspace_parent(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.as_os_str().is_empty() {
        return workspace_root(root);
    }
    Ok(resolve_workspace_path(root, relative, true)?.abs_path)
}

fn resolve_workspace_path(
    root: &Path,
    target: &Path,
    parent_directory: bool,
) -> Result<WorkspacePath> {
    let real_root = workspace_root(root)?;
    let target = checked_spelling(target)?;
    let relative: PathBuf = if target.is_absolute() {
        let resolved_target = resolve_canonical_path(&target)?;
        if !is_within_normalized(&real_root, &resolved_target) {
            return Err(unsafe_path(&target));
        }
        let spelled = absolute(root)?;
        let prefix = [&real_root, &spelled]
            .into_iter()
            .find(|r| is_within_normalized(r, &target))
            .ok_or_else(|| unsafe_path(&target))?;
        target
            .components()
            .skip(prefix.components().count())
            .collect()
    } else {
        target
    };
    reject_hidden(&relative)?;
    let mut ancestor = real_root.clone();
    for part in relative.components() {
        ancestor.push(part);
        if lstat(&ancestor)?.is_some_and(|m| is_link(&m)) {
            let real = native_realpath(&ancestor)?;
            if !is_within_normalized(&real_root, &real) {
                return Err(unsafe_path(&relative));
            }
            let inside: PathBuf = real
                .components()
                .skip(real_root.components().count())
                .collect();
            reject_hidden(&inside)?;
        }
    }
    if !parent_directory && lstat(&real_root.join(&relative))?.is_some_and(|s| is_link(&s)) {
        return Err(unsafe_path(&relative));
    }
    // The shared guard checks containment after resolving each existing component.
    let checked = os_core::path_guard::normalize_and_validate_path(&real_root, &relative)?;
    let abs_path = if checked.exists() {
        native_realpath(&checked)?
    } else {
        resolve_canonical_path(real_root.join(&relative))?
    };
    if !is_within_normalized(&real_root, &abs_path)
        || (!parent_directory && same(&real_root, &abs_path))
    {
        return Err(unsafe_path(&relative));
    }
    let rel: PathBuf = abs_path
        .components()
        .skip(real_root.components().count())
        .collect();
    reject_hidden(&rel)?;
    let rel_path = rel.to_string_lossy().replace('\\', "/");
    Ok(WorkspacePath {
        real_root,
        abs_path,
        rel_path,
    })
}

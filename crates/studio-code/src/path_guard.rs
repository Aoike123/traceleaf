//! Workspace path guard: rejects NUL bytes, UNC paths, `..` traversal, absolute
//! escapes and symlink escapes — ported in spirit from `workers/video-node/src/path-guard.ts`.
//!
//! Exit Gate #4: the guard only ever *resolves* paths; it never creates directories,
//! so a guarded call can never plant `.meridian/` or `.vw/` inside a user workspace.

use std::borrow::Cow;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::{CodeError, CodeResult};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    GetFileInformationByHandle,
};

/// Use ordinary drive and UNC spellings for path comparisons and Git for Windows.
fn plain_path(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::path::Prefix;

        let mut parts = path.components();
        if let Some(Component::Prefix(prefix)) = parts.next() {
            let mut plain = match prefix.kind() {
                Prefix::VerbatimDisk(drive) if parts.as_path().has_root() => {
                    OsString::from(format!("{}:", char::from(drive)))
                }
                Prefix::VerbatimUNC(server, share) => {
                    let mut unc = OsString::from(r"\\");
                    unc.push(server);
                    unc.push(r"\");
                    unc.push(share);
                    unc
                }
                _ => return Cow::Borrowed(path),
            };
            plain.push(parts.as_path());
            return Cow::Owned(PathBuf::from(plain));
        }
    }
    Cow::Borrowed(path)
}

pub(crate) fn local_path(path: &Path) -> CodeResult<Cow<'_, Path>> {
    let path = plain_path(path);
    let raw = path.to_string_lossy();
    if matches!(raw.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..])
        || raw.chars().any(char::is_control)
    {
        return Err(CodeError::PathViolation(
            "invalid path: control character or UNC/device path".into(),
        ));
    }
    Ok(path)
}

fn canonical_local_path(path: &Path) -> CodeResult<PathBuf> {
    let real = fs::canonicalize(path)
        .map_err(|e| CodeError::Io(format!("cannot canonicalize {}: {e}", path.display())))?;
    Ok(local_path(&real)?.into_owned())
}

/// Normalizes a path **lexically** (no filesystem access): collapses `.`, resolves
/// `..` against the accumulated prefix, and drops redundant separators.
///
/// A leading `..` that cannot be absorbed is *kept* so the containment check can
/// reject it rather than silently treating the path as root-relative.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in plain_path(path).components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = out
                    .components()
                    .next_back()
                    .is_some_and(|c| matches!(c, Component::Normal(_)));
                if can_pop {
                    out.pop();
                } else {
                    out.push(Component::ParentDir.as_os_str());
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// True when `raw` contains a NUL byte or starts with a UNC / network prefix.
pub fn has_unc_or_control(raw: &str) -> bool {
    local_path(Path::new(raw)).is_err()
}

/// True when the raw relative path contains a literal `..` segment.
pub fn has_parent_dir_segment(raw: &str) -> bool {
    Path::new(raw)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
}

/// Canonicalizes an existing directory root.
///
/// Mirrors `resolveRealRoot` in the Node worker: rejects empty / NUL / UNC roots and
/// requires the directory to exist before resolving symlinks.
pub fn resolve_real_root(root: &Path) -> CodeResult<PathBuf> {
    let root = local_path(root)?;
    if root.to_string_lossy().trim().is_empty() {
        return Err(CodeError::PathViolation("invalid root: empty path".into()));
    }
    if !root.exists() {
        return Err(CodeError::NotFound(format!(
            "workspace base does not exist: {}",
            root.display()
        )));
    }
    reject_links(&std::path::absolute(&root)?)?;
    let real = canonical_local_path(&root)?;
    if !real.is_dir() {
        return Err(CodeError::PathViolation(
            "workspace root must be a directory".into(),
        ));
    }
    Ok(real)
}

/// Containment test used for both lexical and realpath-resolved candidates.
///
/// `rel == ""` means the candidate *is* the root, which counts as inside.
pub fn is_within(root: &Path, candidate: &Path) -> bool {
    let candidate = plain_path(candidate);
    let rel = candidate.strip_prefix(plain_path(root));
    match rel {
        Ok(rel) => {
            if rel.as_os_str().is_empty() {
                return true;
            }
            !rel.components().any(|c| matches!(c, Component::ParentDir)) && !rel.is_absolute()
        }
        Err(_) => false,
    }
}

pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

pub(crate) fn reject_links(path: &Path) -> CodeResult<()> {
    for p in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match p.symlink_metadata() {
            Ok(m) if is_link(&m) => {
                return Err(CodeError::PathViolation(format!(
                    "link in path: {}",
                    p.display()
                )));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Resolves an existing path or a new suffix without following workspace links.
pub fn assert_within_root(root: &Path, target: &str) -> CodeResult<PathBuf> {
    resolve_within_root(root, target).map(|(_, path)| path)
}

pub(crate) fn resolve_within_root(root: &Path, target: &str) -> CodeResult<(PathBuf, PathBuf)> {
    if target.trim().is_empty() || has_parent_dir_segment(target) {
        return Err(CodeError::PathViolation(
            "empty path or parent traversal".into(),
        ));
    }
    let target = local_path(Path::new(target))?;
    let root = resolve_real_root(root)?;
    let abs = root.join(&target);
    if !is_within(&root, &abs) {
        return Err(CodeError::PathViolation("path outside workspace".into()));
    }
    reject_links(&abs)?;
    // Also reject platform aliases (devices, alternate streams, trailing dots/spaces).
    let canonical = os_core::path_guard::normalize_and_validate_path(&root, &target)
        .map_err(|e| CodeError::PathViolation(e.to_string()))?;
    let path = local_path(&canonical)?.into_owned();
    if !is_within(&root, &path) {
        return Err(CodeError::PathViolation(
            "resolved path outside workspace".into(),
        ));
    }
    Ok((root, path))
}

pub(crate) fn writable_path(root: &Path, target: &str) -> CodeResult<(PathBuf, PathBuf)> {
    let (root, path) = resolve_within_root(root, target)?;
    let relative = path
        .strip_prefix(&root)
        .map_err(|_| CodeError::PathViolation("path outside workspace".into()))?;
    if relative.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        name.eq_ignore_ascii_case(".meridian")
            || name.eq_ignore_ascii_case(".vw")
            || name.eq_ignore_ascii_case(".git")
    }) {
        return Err(CodeError::PathViolation(
            "reserved workspace directory".into(),
        ));
    }
    Ok((root, path))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileAccess {
    Read,
    Edit,
    WriteExisting,
    CreateNew,
}

/// Pins each parent while opening the leaf. On Unix each lookup is relative to
/// the preceding directory descriptor. On Windows directory handles deny rename
/// and reparse-point writes for the lifetime of the lookup.
pub(crate) struct FileParent {
    #[cfg(unix)]
    dir: fs::File,
    #[cfg(unix)]
    leaf: std::ffi::CString,
    #[cfg(windows)]
    _dirs: Vec<fs::File>,
    #[cfg(windows)]
    path: PathBuf,
}
impl FileParent {
    pub(crate) fn new(root: &Path, path: &Path, create: bool) -> CodeResult<Self> {
        let rel = path
            .strip_prefix(root)
            .map_err(|_| CodeError::PathViolation("file outside workspace".into()))?;
        let parent = rel
            .parent()
            .ok_or_else(|| CodeError::InvalidArgument("expected a file path".into()))?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let pin = |p: &Path| -> CodeResult<fs::File> {
                let f = fs::OpenOptions::new()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .share_mode(FILE_SHARE_READ)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(p)?;
                let m = f.metadata()?;
                if !m.is_dir() || is_link(&m) {
                    return Err(CodeError::PathViolation(
                        "expected a non-link directory".into(),
                    ));
                }
                Ok(f)
            };
            let ancestors: Vec<_> = root.ancestors().collect();
            let mut dirs = ancestors
                .into_iter()
                .rev()
                .map(pin)
                .collect::<CodeResult<Vec<_>>>()?;
            let mut cursor = root.to_owned();
            for part in parent.components() {
                cursor.push(part);
                if create {
                    match fs::create_dir(&cursor) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                dirs.push(pin(&cursor)?);
            }
            Ok(Self {
                _dirs: dirs,
                path: path.into(),
            })
        }
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::{
                fd::{AsRawFd, FromRawFd},
                unix::{ffi::OsStrExt, fs::OpenOptionsExt},
            };
            let name = |s: &std::ffi::OsStr| {
                CString::new(s.as_bytes())
                    .map_err(|_| CodeError::PathViolation("NUL in file name".into()))
            };
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            let mut dir = fs::OpenOptions::new()
                .read(true)
                .custom_flags(flags)
                .open("/")?;
            let existing = root
                .components()
                .filter(|c| matches!(c, Component::Normal(_)))
                .map(|c| (c, false));
            for (c, mkdir) in existing.chain(parent.components().map(|c| (c, create))) {
                let part = name(c.as_os_str())?;
                // The descriptor and NUL-terminated component live across each syscall.
                if mkdir && unsafe { libc::mkdirat(dir.as_raw_fd(), part.as_ptr(), 0o777) } < 0 {
                    let e = std::io::Error::last_os_error();
                    if e.kind() != std::io::ErrorKind::AlreadyExists {
                        return Err(e.into());
                    }
                }
                let fd = unsafe { libc::openat(dir.as_raw_fd(), part.as_ptr(), flags) };
                if fd < 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                dir = unsafe { fs::File::from_raw_fd(fd) };
            }
            Ok(Self {
                dir,
                leaf: name(rel.file_name().unwrap())?,
            })
        }
    }

    pub(crate) fn open(&self, access: FileAccess) -> std::io::Result<fs::File> {
        #[cfg(unix)]
        let file = {
            use std::os::fd::{AsRawFd, FromRawFd};
            let mut flags = libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
            flags |= match access {
                FileAccess::Read => libc::O_RDONLY,
                FileAccess::Edit => libc::O_RDWR,
                FileAccess::WriteExisting => libc::O_WRONLY,
                FileAccess::CreateNew => libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            };
            let fd = unsafe {
                libc::openat(
                    self.dir.as_raw_fd(),
                    self.leaf.as_ptr(),
                    flags,
                    0o666 as libc::c_uint,
                )
            };
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            unsafe { fs::File::from_raw_fd(fd) }
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(matches!(access, FileAccess::Read | FileAccess::Edit))
                .write(access != FileAccess::Read)
                .create_new(access == FileAccess::CreateNew)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&self.path)?
        };
        let meta = file.metadata()?;
        if !meta.is_file() || is_link(&meta) {
            return Err(std::io::Error::other("expected a regular non-link file"));
        }
        if matches!(access, FileAccess::WriteExisting | FileAccess::Edit) {
            #[cfg(unix)]
            let multi_link = std::os::unix::fs::MetadataExt::nlink(&meta) > 1;
            #[cfg(windows)]
            let multi_link = {
                use std::os::windows::io::AsRawHandle;
                let mut info = BY_HANDLE_FILE_INFORMATION::default();
                if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                info.nNumberOfLinks > 1
            };
            if multi_link {
                return Err(std::io::Error::other(
                    "refusing to modify a hard-linked file in place",
                ));
            }
        }
        Ok(file)
    }

    pub(crate) fn remove_file(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            if unsafe { libc::unlinkat(self.dir.as_raw_fd(), self.leaf.as_ptr(), 0) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(windows)]
        fs::remove_file(&self.path)
    }
}

/// Opens an existing regular file for reading under a workspace root.
pub fn open_workspace_file(root: &Path, target: &str) -> CodeResult<fs::File> {
    let (root, path) = resolve_within_root(root, target)?;
    Ok(FileParent::new(&root, &path, false)?.open(FileAccess::Read)?)
}

/// Creates a new regular file under an existing directory without replacing any entry.
pub fn create_workspace_file(root: &Path, target: &str) -> CodeResult<fs::File> {
    let (root, path) = writable_path(root, target)?;
    Ok(FileParent::new(&root, &path, false)?.open(FileAccess::CreateNew)?)
}

/// Renders a path with forward slashes for stable, cross-platform tool payloads.
pub fn to_posix(path: &Path) -> String {
    plain_path(path).to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let mut p = std::env::temp_dir();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            p.push(format!("meridian-pg-{tag}-{}-{nanos}", std::process::id()));
            fs::create_dir_all(&p).expect("create temp dir");
            Self(fs::canonicalize(&p).expect("canonicalize temp dir"))
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn accepts_in_root_paths() {
        let tmp = TempDir::new("ok");
        let resolved = assert_within_root(tmp.path(), "src/main.rs").expect("in root");
        assert!(is_within(tmp.path(), &resolved));
        assert_eq!(
            assert_within_root(tmp.path(), ".").unwrap(),
            plain_path(tmp.path())
        );
    }

    #[test]
    fn rejects_traversal_nul_and_unc() {
        let tmp = TempDir::new("bad");
        assert!(assert_within_root(tmp.path(), "../escape.txt").is_err());
        assert!(assert_within_root(tmp.path(), "a/../../escape.txt").is_err());
        assert!(assert_within_root(tmp.path(), "bad\0file.txt").is_err());
        assert!(assert_within_root(tmp.path(), r"\\server\share\file.rs").is_err());
        assert!(assert_within_root(tmp.path(), "//server/share/file.rs").is_err());
        assert!(assert_within_root(tmp.path(), "   ").is_err());
        assert!(assert_within_root(tmp.path(), "a\nb").is_err());
    }

    #[test]
    fn rejects_absolute_paths_outside_root() {
        let tmp = TempDir::new("abs");
        let outside = std::env::temp_dir().join("definitely-outside-meridian.txt");
        assert!(assert_within_root(tmp.path(), &outside.to_string_lossy()).is_err());
    }

    #[test]
    fn rejects_nonexistent_root() {
        let missing = std::env::temp_dir().join("meridian-pg-missing-root-xyz");
        let err = assert_within_root(&missing, "a.txt").unwrap_err();
        assert_eq!(err.kind(), "not_found");
    }

    #[test]
    fn lexical_normalization_is_stable() {
        assert_eq!(
            normalize_lexical(Path::new("a/./b/../c")),
            PathBuf::from("a/c")
        );
        assert_eq!(normalize_lexical(Path::new("../x")), PathBuf::from("../x"));
    }

    #[test]
    fn detects_parent_segments() {
        assert!(has_parent_dir_segment("a/../b"));
        assert!(!has_parent_dir_segment("a/b..c"));
    }

    #[test]
    fn posix_rendering_uses_forward_slashes() {
        assert_eq!(to_posix(Path::new(r"a\b\c.rs")), "a/b/c.rs");
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_drive_targets_resolve_under_either_root_spelling() {
        let tmp = TempDir::new("verbatim");
        let verbatim_root = tmp.path();
        let root = resolve_real_root(verbatim_root).unwrap();
        assert!(!root.as_os_str().to_string_lossy().starts_with(r"\\?\"));
        fs::write(root.join("existing.txt"), "ok").unwrap();

        for rel in ["existing.txt", "new/file.txt"] {
            let expected = root.join(rel);
            let verbatim = verbatim_root.join(rel);
            assert_eq!(
                assert_within_root(&root, &verbatim.to_string_lossy()).unwrap(),
                expected
            );
            assert_eq!(
                assert_within_root(verbatim_root, &expected.to_string_lossy()).unwrap(),
                expected
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_unc_paths_remain_network_paths() {
        let unc = Path::new(r"\\server\share\folder");
        let verbatim = Path::new(r"\\?\UNC\server\share\folder");
        assert_eq!(plain_path(verbatim).as_ref(), unc);
        for path in [
            unc,
            verbatim,
            Path::new(r"\\.\device"),
            Path::new(r"\\?\other\folder"),
        ] {
            assert!(has_unc_or_control(path.to_str().unwrap()));
            assert_eq!(
                resolve_real_root(path).unwrap_err().kind(),
                "path_violation"
            );
            assert_eq!(
                assert_within_root(Path::new("."), path.to_str().unwrap())
                    .unwrap_err()
                    .kind(),
                "path_violation"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn rejects_symlink_escape_on_windows() {
        let tmp = TempDir::new("sym");
        let outside = TempDir::new("sym-outside");
        fs::write(outside.path().join("secret.txt"), b"secret").unwrap();
        let link = tmp.path().join("link.txt");
        if std::os::windows::fs::symlink_file(outside.path().join("secret.txt"), &link).is_err() {
            return; // no symlink privilege on this host — guard still covered by lexical tests
        }
        assert!(assert_within_root(tmp.path(), "link.txt").is_err());
    }
}

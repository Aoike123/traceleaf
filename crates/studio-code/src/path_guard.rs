//! Workspace path guard: rejects NUL bytes, UNC paths, `..` traversal, absolute
//! escapes and symlink escapes — ported in spirit from `workers/video-node/src/path-guard.ts`.
//!
//! Exit Gate #4: the guard only ever *resolves* paths; it never creates directories,
//! so a guarded call can never plant `.meridian/` or `.vw/` inside a user workspace.

use std::borrow::Cow;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{CodeError, CodeResult};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, GetFileInformationByHandle, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub use os_core::path_guard::{is_within, normalize_lexical};

fn map_core_path_err(err: os_core::OsError) -> CodeError {
    match err {
        os_core::OsError::NotFound(msg) => CodeError::NotFound(msg),
        os_core::OsError::Storage(msg) => CodeError::Io(msg),
        other => CodeError::PathViolation(other.to_string()),
    }
}

fn plain_path(path: &Path) -> Cow<'_, Path> {
    os_core::path_guard::plain_path(path)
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
    os_core::path_guard::resolve_real_root(root).map_err(map_core_path_err)
}

pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    os_core::path_guard::is_reparse_or_symlink(meta)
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
    CreateNew,
}

/// Snapshot of a regular file's identity and revision used to detect concurrent races
/// before an atomic temp-file replace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileRevision {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    mode: u32,
    #[cfg(windows)]
    volume_serial: u32,
    #[cfg(windows)]
    file_index: u64,
    #[cfg(windows)]
    last_write_time: u64,
    len: u64,
    #[cfg(unix)]
    modified: Option<std::time::SystemTime>,
}

pub(crate) enum ReplaceTarget<'a> {
    CreateNew,
    Existing {
        revision: FileRevision,
        expected_bytes: Option<&'a [u8]>,
    },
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
                if mkdir {
                    // SAFETY: `dir.as_raw_fd()` is an open directory descriptor (`O_DIRECTORY`)
                    // and `part.as_ptr()` points to a valid NUL-terminated `CString` for this call.
                    if unsafe { libc::mkdirat(dir.as_raw_fd(), part.as_ptr(), 0o777) } < 0 {
                        let e = std::io::Error::last_os_error();
                        if e.kind() != std::io::ErrorKind::AlreadyExists {
                            return Err(e.into());
                        }
                    }
                }
                // SAFETY: `dir.as_raw_fd()` is a valid open directory fd, `part.as_ptr()` is
                // NUL-terminated for the call, and `flags` contains `O_CLOEXEC | O_NOFOLLOW`.
                let fd = unsafe { libc::openat(dir.as_raw_fd(), part.as_ptr(), flags) };
                if fd < 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                // SAFETY: `fd >= 0` was just returned as a newly opened owned descriptor from
                // `openat` above and ownership transfers exclusively to `fs::File`.
                dir = unsafe { fs::File::from_raw_fd(fd) };
            }
            let leaf = rel
                .file_name()
                .ok_or_else(|| CodeError::InvalidArgument("expected a file path".into()))?;
            Ok(Self {
                dir,
                leaf: name(leaf)?,
            })
        }
    }

    pub(crate) fn open(&self, access: FileAccess) -> std::io::Result<fs::File> {
        self.open_with_revision(access).map(|(file, _)| file)
    }

    pub(crate) fn open_with_revision(
        &self,
        access: FileAccess,
    ) -> std::io::Result<(fs::File, FileRevision)> {
        #[cfg(unix)]
        let file = {
            use std::os::fd::{AsRawFd, FromRawFd};
            let mut flags = libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
            flags |= match access {
                FileAccess::Read => libc::O_RDONLY,
                FileAccess::Edit => libc::O_RDWR,
                FileAccess::CreateNew => libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            };
            // SAFETY: `self.dir` is a valid open directory fd and `self.leaf` is NUL-terminated.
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
            // SAFETY: `fd` was just returned as a valid owned file descriptor from `openat`.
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
        if access == FileAccess::Edit {
            #[cfg(unix)]
            let multi_link = std::os::unix::fs::MetadataExt::nlink(&meta) > 1;
            #[cfg(windows)]
            let multi_link = file_info(&file)?.nNumberOfLinks > 1;
            if multi_link {
                return Err(std::io::Error::other(
                    "refusing to modify a hard-linked file in place",
                ));
            }
        }
        let rev = capture_revision(&file, &meta)?;
        Ok((file, rev))
    }

    pub(crate) fn inspect_existing(&self) -> std::io::Result<(fs::File, FileRevision)> {
        #[cfg(unix)]
        let file = {
            use std::os::fd::{AsRawFd, FromRawFd};
            let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
            // SAFETY: `self.dir` is a valid open directory fd and `self.leaf` is NUL-terminated.
            let fd = unsafe { libc::openat(self.dir.as_raw_fd(), self.leaf.as_ptr(), flags, 0) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: `fd` was just returned as a valid owned file descriptor from `openat`.
            unsafe { fs::File::from_raw_fd(fd) }
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&self.path)?
        };
        let meta = file.metadata()?;
        if !meta.is_file() || is_link(&meta) {
            return Err(std::io::Error::other("expected a regular non-link file"));
        }
        #[cfg(unix)]
        let multi_link = std::os::unix::fs::MetadataExt::nlink(&meta) > 1;
        #[cfg(windows)]
        let multi_link = file_info(&file)?.nNumberOfLinks > 1;
        if multi_link {
            return Err(std::io::Error::other(
                "refusing to modify a hard-linked file in place",
            ));
        }
        let rev = capture_revision(&file, &meta)?;
        Ok((file, rev))
    }

    /// Writes payload to an exclusive temp file inside this pinned parent directory,
    /// calls `sync_all()`, verifies target identity/revision, and atomically replaces
    /// (or creates) the target without ever truncating a live handle.
    pub(crate) fn atomic_write_with<W, H>(
        &self,
        target: ReplaceTarget<'_>,
        write_fn: W,
        pre_commit_hook: H,
    ) -> CodeResult<()>
    where
        W: FnOnce(&mut fs::File) -> std::io::Result<()>,
        H: FnOnce(),
    {
        let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".sc-tmp-{}-{seq}", std::process::id());

        #[cfg(unix)]
        let tmp_cstr = std::ffi::CString::new(tmp_name.as_str())
            .map_err(|_| CodeError::PathViolation("NUL in temp file name".into()))?;
        #[cfg(windows)]
        let tmp_path = {
            let parent_dir = self
                .path
                .parent()
                .ok_or_else(|| CodeError::InvalidArgument("expected a file path".into()))?;
            parent_dir.join(&tmp_name)
        };

        struct TempGuard<'a> {
            #[cfg(unix)]
            dir: &'a fs::File,
            #[cfg(unix)]
            tmp_cstr: &'a std::ffi::CString,
            #[cfg(windows)]
            tmp_path: &'a Path,
            armed: bool,
        }
        impl Drop for TempGuard<'_> {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                #[cfg(unix)]
                {
                    use std::os::fd::AsRawFd;
                    // SAFETY: `self.dir` is an open directory fd and `self.tmp_cstr` is NUL-terminated.
                    unsafe {
                        let _ = libc::unlinkat(self.dir.as_raw_fd(), self.tmp_cstr.as_ptr(), 0);
                    }
                }
                #[cfg(windows)]
                {
                    let _ = fs::remove_file(self.tmp_path);
                }
            }
        }

        #[cfg(unix)]
        let mut tmp_file = {
            use std::os::fd::{AsRawFd, FromRawFd};
            let flags =
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            // SAFETY: `self.dir` is a valid open directory fd and `tmp_cstr` is NUL-terminated.
            let fd = unsafe {
                libc::openat(
                    self.dir.as_raw_fd(),
                    tmp_cstr.as_ptr(),
                    flags,
                    0o666 as libc::c_uint,
                )
            };
            if fd < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            // SAFETY: `fd` is a newly opened owned file descriptor from `openat`.
            unsafe { fs::File::from_raw_fd(fd) }
        };
        #[cfg(windows)]
        let mut tmp_file = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&tmp_path)?
        };

        let mut guard = TempGuard {
            #[cfg(unix)]
            dir: &self.dir,
            #[cfg(unix)]
            tmp_cstr: &tmp_cstr,
            #[cfg(windows)]
            tmp_path: &tmp_path,
            armed: true,
        };

        write_fn(&mut tmp_file)?;
        if let ReplaceTarget::Existing { revision, .. } = &target {
            #[cfg(unix)]
            {
                use std::os::fd::AsRawFd;
                let mode = (revision.mode & 0o7777) as libc::mode_t;
                // SAFETY: `tmp_file` is a valid open file descriptor.
                if unsafe { libc::fchmod(tmp_file.as_raw_fd(), mode) } < 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
            let _ = revision;
        }
        tmp_file.sync_all()?;
        drop(tmp_file);

        pre_commit_hook();

        match target {
            ReplaceTarget::Existing {
                revision,
                expected_bytes,
            } => {
                let (mut current_file, current_rev) = match self.inspect_existing() {
                    Ok(pair) => pair,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        return Err(CodeError::Conflict(
                            "target file disappeared during atomic write".into(),
                        ));
                    }
                    Err(err) => return Err(err.into()),
                };
                if current_rev != revision {
                    return Err(CodeError::Conflict(
                        "target file was modified concurrently during atomic write".into(),
                    ));
                }
                if let Some(expected) = expected_bytes {
                    let mut actual = Vec::with_capacity(expected.len());
                    current_file.read_to_end(&mut actual)?;
                    if actual != expected {
                        return Err(CodeError::Conflict(
                            "target file content changed concurrently during atomic edit".into(),
                        ));
                    }
                }
                drop(current_file);

                #[cfg(unix)]
                {
                    use std::os::fd::AsRawFd;
                    // SAFETY: `self.dir` is a valid directory fd and both names are NUL-terminated.
                    if unsafe {
                        libc::renameat(
                            self.dir.as_raw_fd(),
                            tmp_cstr.as_ptr(),
                            self.dir.as_raw_fd(),
                            self.leaf.as_ptr(),
                        )
                    } < 0
                    {
                        return Err(std::io::Error::last_os_error().into());
                    }
                    let _ = self.dir.sync_all();
                }
                #[cfg(windows)]
                {
                    let src = wide_null(&tmp_path);
                    let dst = wide_null(&self.path);
                    // SAFETY: `src` and `dst` are valid NUL-terminated UTF-16 path strings.
                    if unsafe {
                        MoveFileExW(
                            src.as_ptr(),
                            dst.as_ptr(),
                            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                        )
                    } == 0
                    {
                        return Err(std::io::Error::last_os_error().into());
                    }
                }
                guard.armed = false;
            }
            ReplaceTarget::CreateNew => {
                #[cfg(unix)]
                {
                    use std::os::fd::AsRawFd;
                    // SAFETY: `self.dir` is a valid directory fd and both names are NUL-terminated.
                    if unsafe {
                        libc::linkat(
                            self.dir.as_raw_fd(),
                            tmp_cstr.as_ptr(),
                            self.dir.as_raw_fd(),
                            self.leaf.as_ptr(),
                            0,
                        )
                    } < 0
                    {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::AlreadyExists {
                            return Err(CodeError::Conflict(
                                "target file appeared concurrently during atomic write".into(),
                            ));
                        }
                        return Err(err.into());
                    }
                    // Unlink the temporary name now that the target link is established.
                    // SAFETY: `self.dir` is a valid directory fd and `tmp_cstr` is NUL-terminated.
                    unsafe {
                        let _ = libc::unlinkat(self.dir.as_raw_fd(), tmp_cstr.as_ptr(), 0);
                    }
                    let _ = self.dir.sync_all();
                    guard.armed = false;
                }
                #[cfg(windows)]
                {
                    let src = wide_null(&tmp_path);
                    let dst = wide_null(&self.path);
                    // SAFETY: `src` and `dst` are valid NUL-terminated UTF-16 path strings.
                    if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::AlreadyExists {
                            return Err(CodeError::Conflict(
                                "target file appeared concurrently during atomic write".into(),
                            ));
                        }
                        return Err(err.into());
                    }
                    guard.armed = false;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn remove_file(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: `self.dir` is a valid open directory fd and `self.leaf` is a NUL-terminated `CString`.
            if unsafe { libc::unlinkat(self.dir.as_raw_fd(), self.leaf.as_ptr(), 0) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(windows)]
        fs::remove_file(&self.path)
    }
}

#[cfg(windows)]
fn file_info(file: &fs::File) -> std::io::Result<BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` is a valid open handle and `info` is stack-allocated.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(info)
}

#[cfg(windows)]
fn wide_null(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn capture_revision(file: &fs::File, meta: &fs::Metadata) -> std::io::Result<FileRevision> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = file;
        Ok(FileRevision {
            dev: meta.dev(),
            ino: meta.ino(),
            mode: meta.mode(),
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
    #[cfg(windows)]
    {
        let info = file_info(file)?;
        Ok(FileRevision {
            volume_serial: info.dwVolumeSerialNumber,
            file_index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            last_write_time: (u64::from(info.ftLastWriteTime.dwHighDateTime) << 32)
                | u64::from(info.ftLastWriteTime.dwLowDateTime),
            len: meta.len(),
        })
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

/// Acquires a cross-process exclusive OS file lock keyed by canonical
/// `(physical_parent_dir_id, case_folded_leaf_name)` inside `locks_dir`.
pub(crate) fn acquire_target_file_lock(
    locks_dir: &Path,
    abs_path: &Path,
) -> CodeResult<os_core::locks::HostFileLock> {
    let lock_path =
        os_core::locks::lock_path_for_target(locks_dir, abs_path).map_err(map_core_path_err)?;
    os_core::locks::acquire_file_lock(&lock_path).map_err(map_core_path_err)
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

//! Bind path checks to the file or directory handle used for I/O.

use super::{Result, ToolError, is_link, lstat, native_realpath, no_symlinks, same, unsafe_path};
use std::fs::{self, File, OpenOptions};
use std::io;
#[cfg(windows)]
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::Path;
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, GetFileInformationByHandle,
    },
};

#[cfg(windows)]
fn metadata_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    options
}

#[cfg(windows)]
fn handle_id(file: &File) -> io::Result<(u64, u64)> {
    let handle: HANDLE = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` owns an open OS `HANDLE` that remains valid and non-dangling for the
    // duration of this call, and `&mut info` points to an aligned, properly sized, writable
    // `BY_HANDLE_FILE_INFORMATION` structure on the stack.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

#[cfg(unix)]
fn handle_id(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()))
}

pub(crate) fn file_identity(path: &Path) -> Result<Option<(u64, u64)>> {
    no_symlinks(path)?;
    let Some(meta) = lstat(path)? else {
        return Ok(None);
    };
    if is_link(&meta) || !same(&native_realpath(path)?, path) {
        return Err(unsafe_path(path));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(Some((meta.dev(), meta.ino())))
    }
    #[cfg(windows)]
    {
        let named = metadata_options().open(path)?;
        if is_link(&named.metadata()?) {
            return Err(unsafe_path(path));
        }
        Ok(Some(handle_id(&named)?))
    }
}

pub(crate) fn verify_open(path: &Path, file: &File) -> Result<()> {
    if is_link(&file.metadata()?) || file_identity(path)? != Some(handle_id(file)?) {
        return Err(ToolError::Conflict(format!(
            "open file changed: {}",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) fn open_regular(path: &Path) -> Result<File> {
    open_regular_with_mode(path, false)
}

pub(crate) fn open_regular_for_sync(path: &Path) -> Result<File> {
    open_regular_with_mode(path, cfg!(windows))
}

fn open_regular_with_mode(path: &Path, writable: bool) -> Result<File> {
    let expected = file_identity(path)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(unsafe_path(path));
    }
    let mut options = OpenOptions::new();
    options.read(true).write(writable);
    #[cfg(windows)]
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW | O_NONBLOCK on the desktop Unix ABIs. Nonblocking also
        // prevents a substituted FIFO from trapping the caller inside open().
        let flags = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos" | "ios" | "freebsd" | "netbsd" | "openbsd" | "dragonfly", _) => 0x100 | 4,
            ("linux" | "android", "arm" | "aarch64" | "powerpc" | "powerpc64") => 0x8000 | 0x800,
            ("linux" | "android", "x86" | "x86_64" | "riscv64" | "s390x" | "loongarch64") => {
                0x20000 | 0x800
            }
            _ => 0, // The pre/post-open identity and physical path checks apply on every ABI.
        };
        options.custom_flags(flags);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() || handle_id(&file)? != expected {
        return Err(unsafe_path(path));
    }
    verify_open(path, &file)?;
    Ok(file)
}

pub(crate) struct VerifiedDir<'a> {
    path: &'a Path,
    handle: File,
}

impl<'a> VerifiedDir<'a> {
    pub(crate) fn open(path: &'a Path) -> Result<Self> {
        no_symlinks(path)?;
        #[cfg(windows)]
        // Keep the verified parent from being renamed or made a junction.
        let handle = metadata_options().share_mode(FILE_SHARE_READ).open(path)?;
        #[cfg(unix)]
        let handle = File::open(path)?;
        if !handle.metadata()?.is_dir() {
            return Err(unsafe_path(path));
        }
        let dir = Self { path, handle };
        dir.verify()?;
        Ok(dir)
    }

    /// Flush the directory whose entry was just renamed. On Windows our publication
    /// guard denies writes to the directory itself, including a flush-capable reopen.
    pub(crate) fn sync_after_publish(self) -> Result<()> {
        #[cfg(unix)]
        {
            Ok(self.handle.sync_all()?)
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::GENERIC_WRITE;
            let expected = handle_id(&self.handle)?;
            let path = self.path;
            drop(self);
            let dir = crate::project::store::retry_transient_io(|| {
                metadata_options()
                    .access_mode(FILE_READ_ATTRIBUTES | GENERIC_WRITE)
                    .open(path)
            })?;
            if handle_id(&dir)? != expected || is_link(&dir.metadata()?) {
                return Err(ToolError::Conflict(
                    "published directory changed before sync".into(),
                ));
            }
            Ok(dir.sync_all()?)
        }
    }

    pub(crate) fn verify(&self) -> Result<()> {
        verify_open(self.path, &self.handle)
    }

    pub(crate) fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.verify()?;
        if from.parent() != Some(self.path) || to.parent() != Some(self.path) {
            return Err(unsafe_path(to));
        }
        #[cfg(windows)]
        fs::rename(from, to)?;
        #[cfg(unix)]
        {
            use std::ffi::{CString, c_char, c_int};
            use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
            unsafe extern "C" {
                fn renameat(
                    from_fd: c_int,
                    from: *const c_char,
                    to_fd: c_int,
                    to: *const c_char,
                ) -> c_int;
            }
            let name = |path: &Path| {
                let file_name = path.file_name().ok_or_else(|| unsafe_path(path))?;
                CString::new(file_name.as_bytes()).map_err(|_| unsafe_path(path))
            };
            let (from, to) = (name(from)?, name(to)?);
            let fd = self.handle.as_raw_fd();
            // SAFETY: `fd` is a valid open directory descriptor owned by `self.handle`,
            // and `from.as_ptr()` / `to.as_ptr()` are valid NUL-terminated C strings whose
            // lifetimes span the `renameat` syscall.
            if unsafe { renameat(fd, from.as_ptr(), fd, to.as_ptr()) } != 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        Ok(())
    }
}

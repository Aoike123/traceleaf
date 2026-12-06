//! Bind path checks to the file or directory handle used for I/O.

use super::{Result, ToolError, is_link, lstat, native_realpath, no_symlinks, same, unsafe_path};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

#[cfg(windows)]
fn metadata_options() -> OpenOptions {
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    // FILE_READ_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT.
    options
        .access_mode(0x80)
        .custom_flags(0x0200_0000 | 0x0020_0000);
    options
}

#[cfg(windows)]
fn handle_id(file: &File) -> io::Result<(u64, u64)> {
    use std::mem::MaybeUninit;
    use std::os::windows::io::{AsRawHandle, RawHandle};
    #[repr(C)]
    struct ByHandleFileInformation {
        attributes: u32,
        times: [[u32; 2]; 3],
        volume: u32,
        size: [u32; 2],
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(file: RawHandle, info: *mut ByHandleFileInformation) -> i32;
    }
    let mut info = MaybeUninit::uninit();
    // The handle stays open and Win32 initializes the entire structure on success.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    Ok((
        info.volume.into(),
        (u64::from(info.index_high) << 32) | u64::from(info.index_low),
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
    let expected = file_identity(path)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(unsafe_path(path));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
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
        let handle = {
            use std::os::windows::fs::OpenOptionsExt;
            // Keep the verified parent from being renamed or made a junction.
            metadata_options().share_mode(1).open(path)?
        };
        #[cfg(unix)]
        let handle = File::open(path)?;
        if !handle.metadata()?.is_dir() {
            return Err(unsafe_path(path));
        }
        let dir = Self { path, handle };
        dir.verify()?;
        Ok(dir)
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
                CString::new(path.file_name().unwrap().as_bytes()).map_err(|_| unsafe_path(path))
            };
            let (from, to) = (name(from)?, name(to)?);
            let fd = self.handle.as_raw_fd();
            // Both single-component names are relative to the same pinned directory.
            if unsafe { renameat(fd, from.as_ptr(), fd, to.as_ptr()) } != 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        Ok(())
    }
}

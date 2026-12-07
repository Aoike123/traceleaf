//! Move trash payloads across volumes and reject symlinks during directory copies.

use super::TrashError;
use crate::tools::path_guard::{VerifiedDir, file_identity, is_link, no_symlinks, open_regular};
use std::{
    cell::Cell,
    fs::{self, Metadata, OpenOptions},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) struct StagingDir {
    pub(super) path: PathBuf,
    identity: (u64, u64),
    pub(super) keep: Cell<bool>,
}

impl StagingDir {
    pub(super) fn at_path(path: &Path) -> Result<Self, TrashError> {
        let parent = path
            .parent()
            .ok_or_else(|| TrashError::UnsafePath(path.display().to_string()))?;
        let parent_handle = VerifiedDir::open(parent)?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        parent_handle.verify()?;
        match builder.create(path) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                // Allow reusing an already-created empty staging directory at this exact path.
            }
            result => result?,
        }
        let identity =
            file_identity(path)?.ok_or_else(|| TrashError::NotFound(path.display().to_string()))?;
        Ok(Self {
            path: path.to_path_buf(),
            identity,
            keep: Cell::new(false),
        })
    }

    pub(super) fn new(parent: &Path) -> Result<Self, TrashError> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let parent_handle = VerifiedDir::open(parent)?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(false); // Existing directory entries must produce AlreadyExists.
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        loop {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                ".meridian-restore-{}-{seq}.tmp",
                std::process::id()
            ));
            parent_handle.verify()?;
            match builder.create(&path) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                result => result?,
            }
            let identity = file_identity(&path)?
                .ok_or_else(|| TrashError::NotFound(path.display().to_string()))?;
            return Ok(Self {
                path,
                identity,
                keep: Cell::new(false),
            });
        }
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if !self.keep.get() && file_identity(&self.path).ok() == Some(Some(self.identity)) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub(super) fn remove_payload(path: &Path, is_dir_hint: bool) -> Result<(), TrashError> {
    match path.symlink_metadata() {
        Ok(meta) => {
            if meta.is_dir() || is_dir_hint {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(TrashError::Io(err)),
    }
    Ok(())
}

pub(super) fn compute_size(path: &Path, meta: &Metadata) -> Result<u64, TrashError> {
    if meta.is_file() {
        return Ok(meta.len());
    }
    if !meta.is_dir() {
        return Ok(0);
    }
    let mut total = 0u64;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() || is_link(&entry.path().symlink_metadata()?) {
            continue;
        }
        let child_meta = entry.metadata()?;
        total = total.saturating_add(compute_size(&entry.path(), &child_meta)?);
    }
    Ok(total)
}

pub(crate) fn rename_exclusive(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        }
        let wide = |p: &Path| {
            // Canonicalize only the parent: the leaf may itself be a link.
            let parent = p
                .parent()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
            let file_name = p.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "path has no file name")
            })?;
            let path = fs::canonicalize(parent)?.join(file_name);
            Ok::<Vec<u16>, io::Error>(path.as_os_str().encode_wide().chain(Some(0)).collect())
        };
        let (src, dst) = (wide(src)?, wide(dst)?);
        // Zero flags forbid both replacement and the implicit cross-volume copy.
        if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        use std::ffi::{CString, c_char, c_int, c_uint};
        use std::os::unix::ffi::OsStrExt;
        let src = CString::new(src.as_os_str().as_bytes())?;
        let dst = CString::new(dst.as_os_str().as_bytes())?;
        // These APIs check destination absence as part of the rename.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let result = {
            unsafe extern "C" {
                fn renameat2(
                    fd: c_int,
                    src: *const c_char,
                    to_fd: c_int,
                    dst: *const c_char,
                    flags: c_uint,
                ) -> c_int;
            }
            unsafe { renameat2(-100, src.as_ptr(), -100, dst.as_ptr(), 1) } // AT_FDCWD, RENAME_NOREPLACE
        };
        #[cfg(target_vendor = "apple")]
        let result = {
            unsafe extern "C" {
                fn renamex_np(src: *const c_char, dst: *const c_char, flags: c_uint) -> c_int;
            }
            unsafe { renamex_np(src.as_ptr(), dst.as_ptr(), 4) } // RENAME_EXCL
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(any(
        windows,
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple"
    )))]
    {
        // POSIX platforms without an exclusive rename can reserve the target
        // first. Keep the reservation open so cleanup can verify its identity.
        let directory = fs::symlink_metadata(src)?.is_dir();
        let reservation = if directory {
            fs::create_dir(dst)?;
            fs::File::open(dst)?
        } else {
            fs::File::create_new(dst)?
        };
        let result = fs::rename(src, dst);
        if result.is_err() && crate::tools::path_guard::verify_open(dst, &reservation).is_ok() {
            if directory {
                fs::remove_dir(dst)?;
            } else {
                fs::remove_file(dst)?;
            }
        }
        result
    }
}

pub(super) fn check_destination(dst: &Path, overwrite: bool) -> Result<(), TrashError> {
    match fs::symlink_metadata(dst) {
        Ok(_) if !overwrite => Err(TrashError::Conflict(format!(
            "target already exists: {}",
            dst.display()
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn publish(src: &Path, dst: &Path, overwrite: bool) -> Result<(), TrashError> {
    let parent = dst
        .parent()
        .ok_or_else(|| TrashError::UnsafePath(dst.display().to_string()))?;
    let _parent = VerifiedDir::open(parent)?;
    check_destination(dst, overwrite)?;
    // Windows cannot rename a file over a directory junction. Move the link
    // itself aside, and put it back if the payload cannot be installed.
    if overwrite && fs::symlink_metadata(dst).is_ok_and(|m| is_link(&m)) {
        let stage = StagingDir::new(parent)?;
        let saved = stage.path.join("link");
        rename_exclusive(dst, &saved)?;
        if let Err(error) = rename_exclusive(src, dst) {
            if let Err(rollback) = rename_exclusive(&saved, dst) {
                stage.keep.set(true);
                return Err(TrashError::Conflict(format!(
                    "{error}; link saved at {}: {rollback}",
                    saved.display()
                )));
            }
            return Err(error.into());
        }
        return Ok(());
    }
    let result = if overwrite {
        fs::rename(src, dst)
    } else {
        rename_exclusive(src, dst)
    };
    match result {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            Err(TrashError::Conflict(dst.display().to_string()))
        }
        other => Ok(other?),
    }
}

pub(super) fn move_with_fallback(
    src: &Path,
    dst: &Path,
    overwrite: bool,
) -> Result<(), TrashError> {
    move_with_fallback_staged(src, dst, overwrite, None)
}

pub(super) fn move_with_fallback_staged(
    src: &Path,
    dst: &Path,
    overwrite: bool,
    source_staging_path: Option<&Path>,
) -> Result<(), TrashError> {
    no_symlinks(src)?;
    match publish(src, dst, overwrite) {
        Err(TrashError::Io(e)) if e.kind() == ErrorKind::CrossesDevices => {
            copy_across_volumes_staged(src, dst, overwrite, source_staging_path)
        }
        result => result,
    }
}

#[cfg(test)]
pub(super) fn copy_across_volumes(
    src: &Path,
    dst: &Path,
    overwrite: bool,
) -> Result<(), TrashError> {
    copy_across_volumes_staged(src, dst, overwrite, None)
}

fn copy_across_volumes_staged(
    src: &Path,
    dst: &Path,
    overwrite: bool,
    source_staging_path: Option<&Path>,
) -> Result<(), TrashError> {
    check_destination(dst, overwrite)?;
    let dst_parent = dst
        .parent()
        .ok_or_else(|| TrashError::UnsafePath(dst.display().to_string()))?;
    let stage = StagingDir::new(dst_parent)?;
    let copy = stage.path.join("payload");
    let original =
        file_identity(src)?.ok_or_else(|| TrashError::NotFound(src.display().to_string()))?;
    copy_payload(src, &copy)?;
    // Unlinking a directory recursively could fail halfway. Detach the
    // complete original with a same-volume rename before publishing the copy.
    let src_parent = src
        .parent()
        .ok_or_else(|| TrashError::UnsafePath(src.display().to_string()))?;
    let source_stage = match source_staging_path.and_then(Path::parent) {
        Some(dir) => StagingDir::at_path(dir)?,
        None => StagingDir::new(src_parent)?,
    };
    let saved = match source_staging_path {
        Some(path) => path.to_path_buf(),
        None => source_stage.path.join("original"),
    };
    if file_identity(src)? != Some(original) {
        return Err(TrashError::Conflict(format!(
            "source changed: {}",
            src.display()
        )));
    }
    rename_exclusive(src, &saved)?;
    if let Err(error) = publish(&copy, dst, overwrite) {
        if let Err(rollback) = rename_exclusive(&saved, src) {
            source_stage.keep.set(true);
            return Err(TrashError::Conflict(format!(
                "{error}; original saved at {}: {rollback}",
                saved.display()
            )));
        }
        return Err(error);
    }
    Ok(())
}

fn copy_payload(src: &Path, dst: &Path) -> Result<(), TrashError> {
    let meta = fs::symlink_metadata(src)?;
    if is_link(&meta) {
        return Err(TrashError::UnsafePath(format!(
            "refusing to copy link {}",
            src.display()
        )));
    }
    if meta.is_dir() {
        let _source = VerifiedDir::open(src)?;
        fs::create_dir(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_payload(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        let mut source = open_regular(src)?;
        let mut copy = OpenOptions::new().write(true).create_new(true).open(dst)?;
        io::copy(&mut source, &mut copy)?;
        copy.set_permissions(source.metadata()?.permissions())?;
        copy.sync_all()?;
    }
    Ok(())
}

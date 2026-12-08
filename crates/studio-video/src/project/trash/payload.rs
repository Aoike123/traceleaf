//! Move trash payloads across volumes and reject symlinks during directory copies.

use super::TrashError;
use crate::project::store::sync_dir;
use crate::tools::path_guard::{VerifiedDir, file_identity, is_link, no_symlinks, open_regular};
use std::{
    cell::Cell,
    fs::{self, Metadata, OpenOptions},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Outcome of a cross-volume payload move, distinguishing rollback from staged preservation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrossVolumeOutcome {
    /// The payload was durably published to the target path.
    Published,
    /// Publishing failed and the original payload was safely restored to its source path.
    PrePublishFailed,
    /// The rename succeeded but its directory sync failed. Recovery must retry the sync.
    PublishedPendingSync,
    /// Publishing failed and rollback could not restore the source path; original remains staged.
    OriginalStaged {
        /// Staging path holding the preserved original payload on the source volume.
        staged_path: PathBuf,
    },
}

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
                if fs::read_dir(path)?.next().is_some() {
                    return Err(TrashError::Conflict(format!(
                        "occupied staging directory: {}",
                        path.display()
                    )));
                }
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
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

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
        // Zero flags forbid both replacement (`MOVEFILE_REPLACE_EXISTING`) and implicit
        // cross-volume copy (`MOVEFILE_COPY_ALLOWED`), matching POSIX `RENAME_NOREPLACE`.
        // SAFETY: `src` and `dst` are owned NUL-terminated UTF-16 buffers whose backing
        // `Vec<u16>` allocations remain valid and immutable for the entire `MoveFileExW` call.
        // The non-zero return invariant is checked immediately via `last_os_error()`.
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
        // These APIs check destination absence atomically as part of the rename.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let result = {
            // Linux `<fcntl.h>` `AT_FDCWD` and `<linux/fs.h>` `RENAME_NOREPLACE`.
            const AT_FDCWD: c_int = -100;
            const RENAME_NOREPLACE: c_uint = 1;
            unsafe extern "C" {
                fn renameat2(
                    fd: c_int,
                    src: *const c_char,
                    to_fd: c_int,
                    dst: *const c_char,
                    flags: c_uint,
                ) -> c_int;
            }
            // SAFETY: `src` and `dst` are valid NUL-terminated `CString` pointers alive for the
            // duration of the `renameat2` syscall; `AT_FDCWD` is a sentinel requiring no FD
            // ownership transfer, and `!= 0` is checked immediately via `last_os_error()`.
            unsafe {
                renameat2(
                    AT_FDCWD,
                    src.as_ptr(),
                    AT_FDCWD,
                    dst.as_ptr(),
                    RENAME_NOREPLACE,
                )
            }
        };
        #[cfg(target_vendor = "apple")]
        let result = {
            // Darwin `<stdio.h>` `RENAME_EXCL`.
            const RENAME_EXCL: c_uint = 4;
            unsafe extern "C" {
                fn renamex_np(src: *const c_char, dst: *const c_char, flags: c_uint) -> c_int;
            }
            // SAFETY: `src` and `dst` are valid NUL-terminated `CString` pointers alive for the
            // duration of the `renamex_np` syscall, and `!= 0` is checked immediately via
            // `last_os_error()`.
            unsafe { renamex_np(src.as_ptr(), dst.as_ptr(), RENAME_EXCL) }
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
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            Err(TrashError::Conflict(dst.display().to_string()))
        }
        Err(e) => Err(e.into()),
    }
}

pub(super) fn recover_move(src: &Path, dst: &Path) -> Result<(), TrashError> {
    match rename_exclusive(src, dst) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            let parent = dst
                .parent()
                .ok_or_else(|| TrashError::UnsafePath(dst.display().to_string()))?;
            let stage = StagingDir::new(parent)?;
            let copy = stage.path.join("payload");
            copy_verified(src, &copy)?;
            rename_exclusive(&copy, dst)?;
            sync_dir(parent)?;
            remove_payload(src, fs::symlink_metadata(src)?.is_dir())?;
        }
        Err(error) => return Err(error.into()),
    }
    sync_move_parents(src, dst)?;
    Ok(())
}

fn sync_move_parents(src: &Path, dst: &Path) -> io::Result<()> {
    let sync = |p: &Path| sync_dir(p.parent().expect("payload has a parent"));
    sync(dst)?;
    sync(src)
}

fn sync_published(src: &Path, dst: &Path) -> (CrossVolumeOutcome, Option<TrashError>) {
    match sync_move_parents(src, dst) {
        Ok(()) => (CrossVolumeOutcome::Published, None),
        Err(err) => (CrossVolumeOutcome::PublishedPendingSync, Some(err.into())),
    }
}

pub(super) fn move_with_fallback_staged_outcome(
    src: &Path,
    dst: &Path,
    overwrite: bool,
    source_staging_path: Option<&Path>,
) -> Result<(CrossVolumeOutcome, Option<TrashError>), TrashError> {
    no_symlinks(src)?;
    match publish(src, dst, overwrite) {
        Ok(()) => Ok(sync_published(src, dst)),
        Err(TrashError::Io(e)) if e.kind() == ErrorKind::CrossesDevices => {
            copy_across_volumes_with_publish_hook(src, dst, overwrite, source_staging_path, publish)
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
pub(super) fn copy_across_volumes(
    src: &Path,
    dst: &Path,
    overwrite: bool,
) -> Result<(), TrashError> {
    match copy_across_volumes_with_publish_hook(src, dst, overwrite, None, publish)? {
        (CrossVolumeOutcome::Published, _) => Ok(()),
        (
            CrossVolumeOutcome::PrePublishFailed | CrossVolumeOutcome::PublishedPendingSync,
            cause,
        ) => Err(cause
            .unwrap_or_else(|| TrashError::Conflict("cross-volume copy rolled back".to_string()))),
        (CrossVolumeOutcome::OriginalStaged { staged_path }, cause) => {
            Err(cause.unwrap_or_else(|| {
                TrashError::Conflict(format!(
                    "original preserved at {} after rollback conflict",
                    staged_path.display()
                ))
            }))
        }
    }
}

pub(super) fn copy_across_volumes_with_publish_hook<F>(
    src: &Path,
    dst: &Path,
    overwrite: bool,
    source_staging_path: Option<&Path>,
    publish_fn: F,
) -> Result<(CrossVolumeOutcome, Option<TrashError>), TrashError>
where
    F: FnOnce(&Path, &Path, bool) -> Result<(), TrashError>,
{
    check_destination(dst, overwrite)?;
    let dst_parent = dst
        .parent()
        .ok_or_else(|| TrashError::UnsafePath(dst.display().to_string()))?;
    let stage = StagingDir::new(dst_parent)?;
    let copy = stage.path.join("payload");
    let original =
        file_identity(src)?.ok_or_else(|| TrashError::NotFound(src.display().to_string()))?;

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
    sync_dir(
        source_stage
            .path
            .parent()
            .expect("source staging has a parent"),
    )?;
    rename_exclusive(src, &saved)?;
    // From this rename until the indexes commit, the journal owns the original.
    source_stage.keep.set(true);
    let mut copy_id = None;
    let publish_copy = || {
        sync_dir(&source_stage.path)?;
        sync_dir(src_parent)?;
        copy_verified(&saved, &copy)?;
        copy_id = file_identity(&copy)?;
        publish_fn(&copy, dst, overwrite)
    };
    if let Err(error) = publish_copy() {
        // A failing publication hook can report a sync error after the rename.
        if copy_id.is_some() && !copy.try_exists()? && file_identity(dst)? == copy_id {
            return Ok((CrossVolumeOutcome::PublishedPendingSync, Some(error)));
        }
        if let Err(rollback) = rename_exclusive(&saved, src) {
            source_stage.keep.set(true);
            return Ok((
                CrossVolumeOutcome::OriginalStaged {
                    staged_path: saved.clone(),
                },
                Some(TrashError::Conflict(format!(
                    "{error}; original preserved at {}: {rollback}",
                    saved.display()
                ))),
            ));
        }
        source_stage.keep.set(false);
        sync_dir(src_parent)?;
        return Ok((CrossVolumeOutcome::PrePublishFailed, Some(error)));
    }
    let outcome = sync_published(&copy, dst);
    if source_staging_path.is_none() && outcome.0 == CrossVolumeOutcome::Published {
        source_stage.keep.set(false);
    }
    Ok(outcome)
}

fn copy_verified(src: &Path, dst: &Path) -> Result<(), TrashError> {
    copy_payload(src, dst)?;
    if super::ManagedTrashStore::payload_digest(src)?
        != super::ManagedTrashStore::payload_digest(dst)?
    {
        return Err(TrashError::Conflict(
            "cross-volume copy digest mismatch".into(),
        ));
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
        sync_dir(dst)?;
    } else {
        let mut source = open_regular(src)?;
        let mut copy = OpenOptions::new().write(true).create_new(true).open(dst)?;
        io::copy(&mut source, &mut copy)?;
        copy.set_permissions(source.metadata()?.permissions())?;
        copy.sync_all()?;
    }
    Ok(())
}

//! Shared in-process publication primitives for workspace edits and the import manifest.

use super::path_guard::{VerifiedDir, file_identity, is_link, lstat, no_symlinks, verify_open};
use super::{Result, ToolError};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

thread_local! {
    static HELD_LOCK_PATHS: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new());
}

struct HeldPathRegistration(Option<PathBuf>);

impl Drop for HeldPathRegistration {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            HELD_LOCK_PATHS.with(|set| {
                set.borrow_mut().remove(&path);
            });
        }
    }
}

pub(super) fn with_target_lock<T>(path: &Path, op: impl FnOnce() -> Result<T>) -> Result<T> {
    with_target_lock_in(&os_core::locks::default_locks_dir(), path, op)
}

pub(super) fn with_target_lock_in<T>(
    locks_dir: &Path,
    path: &Path,
    op: impl FnOnce() -> Result<T>,
) -> Result<T> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();
    let lock_path = os_core::locks::lock_path_for_target(locks_dir, path)?;
    let already_held = HELD_LOCK_PATHS.with(|set| set.borrow().contains(&lock_path));
    if already_held {
        return op();
    }

    let mut table = LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    table.retain(|_, lock| lock.strong_count() != 0);
    let entry = table.entry(lock_path.clone()).or_default();
    let lock = entry.upgrade().unwrap_or_else(|| {
        let lock = Arc::new(Mutex::new(()));
        *entry = Arc::downgrade(&lock);
        lock
    });
    drop(table);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let _host_lock = os_core::locks::acquire_file_lock(&lock_path)?;
    HELD_LOCK_PATHS.with(|set| {
        set.borrow_mut().insert(lock_path.clone());
    });
    let _reg = HeldPathRegistration(Some(lock_path));
    op()
}

pub(super) fn millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => ((d.as_nanos() + 500_000) / 1_000_000) as i64,
        Err(e) => -(((e.duration().as_nanos() + 499_999) / 1_000_000) as i64),
    }
}

pub(super) fn ensure_dir(path: &Path, check: &impl Fn(&Path) -> Result<()>) -> Result<()> {
    no_symlinks(path)?;
    if lstat(path)?.is_none() {
        let parent = path
            .parent()
            .ok_or_else(|| ToolError::Invalid("missing filesystem root".into()))?;
        if lstat(parent)?.is_none() {
            ensure_dir(parent, check)?;
        }
        check(path)?;
        let _parent = VerifiedDir::open(parent)?;
        match fs::create_dir(path) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            result => result?,
        }
    }
    check(path)?;
    if !lstat(path)?.is_some_and(|m| m.is_dir() && !is_link(&m)) {
        return Err(ToolError::Invalid(format!(
            "invalid parent directory: {}",
            path.display()
        )));
    }
    Ok(())
}

/// Every name is rechecked immediately before it is used for a mutation, including cleanup.
pub(super) fn atomic_write(
    dest: &Path,
    check: impl Fn(&Path) -> Result<()>,
    write: impl FnOnce(&mut File) -> Result<()>,
    before_publish: impl Fn() -> Result<()>,
) -> Result<fs::Metadata> {
    check(dest)?;
    let parent = dest
        .parent()
        .ok_or_else(|| ToolError::Invalid("missing parent directory".into()))?;
    ensure_dir(parent, &check)?;
    // Acquire the canonical `(physical_parent_dir_id, case_folded_leaf_name)` host lock
    // if `ensure_dir` just created `parent` or the caller did not enter via `with_target_lock`.
    with_target_lock(dest, || {
        atomic_write_locked(dest, parent, check, write, before_publish, |dir| {
            dir.sync_after_publish()
        })
    })
}

pub(super) fn atomic_write_locked(
    dest: &Path,
    parent: &Path,
    check: impl Fn(&Path) -> Result<()>,
    write: impl FnOnce(&mut File) -> Result<()>,
    before_publish: impl Fn() -> Result<()>,
    sync: impl FnOnce(VerifiedDir<'_>) -> Result<()>,
) -> Result<fs::Metadata> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let dir = VerifiedDir::open(parent)?;
    let initial = file_identity(dest)?;
    let (tmp, mut file) = loop {
        let seq = SERIAL.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".video-{}-{seq}.tmp", std::process::id()));
        check(&tmp)?;
        dir.verify()?;
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    let result: Result<fs::Metadata> = (|| {
        check(&tmp)?;
        verify_open(&tmp, &file)?;
        write(&mut file)?;
        file.flush()?;
        file.sync_all()?;
        let metadata = file.metadata()?;
        let publish = || {
            before_publish()?;
            check(&tmp)?;
            check(dest)?;
            if file_identity(dest)? != initial {
                return Err(ToolError::Conflict("publication target changed".into()));
            }
            verify_open(&tmp, &file)?;
            dir.rename(&tmp, dest)
        };
        retry_publish(publish)?;
        Ok(metadata)
    })();
    if result.is_err()
        && dir.verify().is_ok()
        && check(&tmp).is_ok()
        && verify_open(&tmp, &file).is_ok()
    {
        let _ = fs::remove_file(&tmp);
    }
    let metadata = result?;
    sync(dir)?;
    Ok(metadata)
}

fn retry_publish(publish: impl Fn() -> Result<()>) -> Result<()> {
    #[cfg(windows)]
    for delay in [10, 20, 40] {
        match publish() {
            Err(ToolError::Io(e)) if matches!(e.raw_os_error(), Some(5 | 32 | 33 | 170)) => {
                std::thread::sleep(std::time::Duration::from_millis(delay))
            }
            result => return result,
        }
    }
    publish()
}

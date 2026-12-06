//! Shared in-process publication primitives for workspace edits and the import manifest.

use super::path_guard::{is_link, lstat};
use super::{Result, ToolError};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn with_target_lock<T>(path: &Path, op: impl FnOnce() -> Result<T>) -> Result<T> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();
    let mut table = LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    table.retain(|_, lock| lock.strong_count() != 0);
    #[cfg(windows)]
    let key = PathBuf::from(path.to_string_lossy().to_lowercase());
    #[cfg(not(windows))]
    let key = path.to_owned();
    let entry = table.entry(key).or_default();
    let lock = entry.upgrade().unwrap_or_else(|| {
        let lock = Arc::new(Mutex::new(()));
        *entry = Arc::downgrade(&lock);
        lock
    });
    drop(table);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    op()
}

pub(super) fn millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => ((d.as_nanos() + 500_000) / 1_000_000) as i64,
        Err(e) => -(((e.duration().as_nanos() + 499_999) / 1_000_000) as i64),
    }
}

pub(super) fn ensure_dir(path: &Path, check: &impl Fn(&Path) -> Result<()>) -> Result<()> {
    if lstat(path)?.is_none() {
        let parent = path
            .parent()
            .ok_or_else(|| ToolError::Invalid("missing filesystem root".into()))?;
        if lstat(parent)?.is_none() {
            ensure_dir(parent, check)?;
        }
        check(path)?;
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
) -> Result<()> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    check(dest)?;
    let parent = dest
        .parent()
        .ok_or_else(|| ToolError::Invalid("missing parent directory".into()))?;
    ensure_dir(parent, &check)?;
    let (tmp, mut file) = loop {
        let seq = SERIAL.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".video-{}-{seq}.tmp", std::process::id()));
        check(&tmp)?;
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    let result = (|| {
        check(&tmp)?;
        write(&mut file)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        let publish = || {
            before_publish()?;
            if !lstat(&tmp)?.is_some_and(|m| m.is_file() && !is_link(&m)) {
                return Err(ToolError::Invalid("unsafe publication temp file".into()));
            }
            check(&tmp)?;
            check(dest)?;
            Ok(fs::rename(&tmp, dest)?)
        };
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
    })();
    if result.is_err() && check(&tmp).is_ok() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

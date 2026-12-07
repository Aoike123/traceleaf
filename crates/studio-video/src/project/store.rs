//! Thread-safe and cross-process path lock table (`TargetLockMap`) and atomic storage helpers.

// Rust guideline compliant 2026-10-09

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;
use thiserror::Error;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn append_normalized_suffix(mut base: PathBuf, suffix: &Path) -> Result<PathBuf, StoreError> {
    for component in suffix.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(seg) => base.push(seg),
            Component::ParentDir => {
                if !base.pop() {
                    return Err(StoreError::InvalidPath(
                        "target path escapes filesystem root".to_string(),
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    Ok(base)
}

/// Keeps the same canonical spelling before and after a storage file is created.
fn physical_path(path: &Path) -> Result<PathBuf, StoreError> {
    let absolute = std::path::absolute(path)?;
    for parent in absolute.ancestors() {
        match fs::canonicalize(parent) {
            Ok(base) => {
                let Ok(suffix) = absolute.strip_prefix(parent) else {
                    continue;
                };
                if suffix.as_os_str().is_empty() {
                    return Ok(base);
                }
                return append_normalized_suffix(base, suffix);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(StoreError::Io(e)),
        }
    }
    Err(StoreError::Io(ErrorKind::NotFound.into()))
}

fn canonical_parent_and_name(resolved: &Path) -> Result<(PathBuf, String), StoreError> {
    let parent = resolved
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| StoreError::InvalidPath(resolved.display().to_string()))?;
    let file_name = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| StoreError::InvalidPath(resolved.display().to_string()))?;
    Ok((parent.to_path_buf(), file_name.to_string()))
}

fn lock_file_path(resolved: &Path) -> Result<(PathBuf, PathBuf), StoreError> {
    let (parent, file_name) = canonical_parent_and_name(resolved)?;
    let lock_path = parent.join(format!(".{file_name}.lock"));
    Ok((parent, lock_path))
}

#[cfg(windows)]
fn sync_dir(dir: &Path) -> Result<(), std::io::Error> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

    let handle = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)?;
    match handle.sync_all() {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::PermissionDenied => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(not(windows))]
fn sync_dir(dir: &Path) -> Result<(), std::io::Error> {
    File::open(dir)?.sync_all()
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("storage I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("target lock is busy: {0}")]
    LockBusy(String),
    #[error("invalid storage path: {0}")]
    InvalidPath(String),
    #[error("revision conflict: expected {expected}, found {actual}")]
    RevisionConflict { expected: u64, actual: u64 },
    #[error("corrupt storage data: {0}")]
    CorruptData(String),
}

#[derive(Default)]
struct LockState {
    readers: usize,
    writer: bool,
}

#[derive(Default)]
struct LockSlot {
    state: Mutex<LockState>,
    cvar: Condvar,
}

struct SlotLockGuard {
    slot: Arc<LockSlot>,
    exclusive: bool,
}

impl Drop for SlotLockGuard {
    fn drop(&mut self) {
        let mut state = match self.slot.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if self.exclusive {
            state.writer = false;
            self.slot.cvar.notify_all();
        } else {
            state.readers = state.readers.saturating_sub(1);
            if state.readers == 0 {
                self.slot.cvar.notify_all();
            }
        }
    }
}

struct AdvisoryFileLock(File);

impl Drop for AdvisoryFileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// RAII guard for an acquired per-path lock in [`TargetLockMap`].
pub struct TargetLockGuard {
    // Field drop order is significant: release OS lock before waking in-process waiters.
    _file_lock: Option<AdvisoryFileLock>,
    _slot_guard: SlotLockGuard,
}

/// Thread-safe and cross-process lock table keyed by normalized filesystem path.
#[derive(Clone, Default)]
pub struct TargetLockMap {
    slots: Arc<Mutex<HashMap<String, Weak<LockSlot>>>>,
}

impl std::fmt::Debug for TargetLockMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TargetLockMap")
            .field("active_slots", &self.active_count())
            .finish()
    }
}

impl TargetLockMap {
    /// Creates an empty [`TargetLockMap`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of currently active in-process lock slots.
    pub fn active_count(&self) -> usize {
        let guard = match self.slots.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.values().filter(|w| w.strong_count() > 0).count()
    }

    fn key_from_resolved(resolved: &Path) -> String {
        let raw = resolved.to_string_lossy();
        #[cfg(windows)]
        {
            raw.replace('/', "\\").to_lowercase()
        }
        #[cfg(target_os = "macos")]
        {
            raw.to_lowercase()
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            raw.into_owned()
        }
    }

    fn resolve_path_and_key(path: &Path) -> Result<(PathBuf, String), StoreError> {
        if path.as_os_str().is_empty() {
            return Err(StoreError::InvalidPath("empty target path".to_string()));
        }
        let resolved = physical_path(path)?;
        let key = Self::key_from_resolved(&resolved);
        Ok((resolved, key))
    }

    fn slot_for_key(&self, key: String) -> Arc<LockSlot> {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        if slots.len() > 128 {
            slots.retain(|_, weak| weak.strong_count() > 0);
        }
        let weak = slots.entry(key).or_default();
        weak.upgrade().unwrap_or_else(|| {
            let slot = Arc::new(LockSlot::default());
            *weak = Arc::downgrade(&slot);
            slot
        })
    }

    fn open_lock_file(lock_path: &Path) -> Result<File, StoreError> {
        Ok(OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?)
    }

    /// Acquires an exclusive in-process and cross-process advisory lock for `path`.
    ///
    /// # Errors
    /// Returns [`StoreError`] if `path` is invalid or lock file creation/locking fails.
    pub fn lock(&self, path: &Path) -> Result<TargetLockGuard, StoreError> {
        let (resolved, key) = Self::resolve_path_and_key(path)?;
        let (parent, lock_path) = lock_file_path(&resolved)?;
        let slot = self.slot_for_key(key);

        let state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = slot
            .cvar
            .wait_while(state, |s| s.writer || s.readers > 0)
            .unwrap_or_else(|e| e.into_inner());
        state.writer = true;
        drop(state);

        let slot_guard = SlotLockGuard {
            slot,
            exclusive: true,
        };

        fs::create_dir_all(&parent)?;
        let file = Self::open_lock_file(&lock_path)?;
        file.lock()?;

        Ok(TargetLockGuard {
            _file_lock: Some(AdvisoryFileLock(file)),
            _slot_guard: slot_guard,
        })
    }

    /// Acquires a shared in-process and cross-process advisory lock for `path`.
    ///
    /// # Errors
    /// Returns [`StoreError`] if `path` is invalid or lock file locking fails.
    pub fn lock_shared(&self, path: &Path) -> Result<TargetLockGuard, StoreError> {
        let (resolved, key) = Self::resolve_path_and_key(path)?;
        let (parent, lock_path) = lock_file_path(&resolved)?;
        let slot = self.slot_for_key(key);

        let state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = slot
            .cvar
            .wait_while(state, |s| s.writer)
            .unwrap_or_else(|e| e.into_inner());
        state.readers += 1;
        drop(state);

        let slot_guard = SlotLockGuard {
            slot,
            exclusive: false,
        };

        let file_lock = if parent.exists() {
            let file = Self::open_lock_file(&lock_path)?;
            file.lock_shared()?;
            Some(AdvisoryFileLock(file))
        } else {
            None
        };

        Ok(TargetLockGuard {
            _file_lock: file_lock,
            _slot_guard: slot_guard,
        })
    }

    /// Attempts to acquire the exclusive per-path lock without blocking.
    ///
    /// # Errors
    /// Returns [`StoreError`] if `path` is invalid or lock file operations fail.
    pub fn try_lock(&self, path: &Path) -> Result<Option<TargetLockGuard>, StoreError> {
        let (resolved, key) = Self::resolve_path_and_key(path)?;
        let (parent, lock_path) = lock_file_path(&resolved)?;
        let slot = self.slot_for_key(key);

        {
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.writer || state.readers > 0 {
                return Ok(None);
            }
            state.writer = true;
        }

        let slot_guard = SlotLockGuard {
            slot,
            exclusive: true,
        };

        fs::create_dir_all(&parent)?;
        let file = Self::open_lock_file(&lock_path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(TargetLockGuard {
                _file_lock: Some(AdvisoryFileLock(file)),
                _slot_guard: slot_guard,
            })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(err)) => Err(StoreError::Io(err)),
        }
    }

    /// Runs `f` while holding the exclusive lock for `path`.
    ///
    /// # Errors
    /// Propagates lock acquisition errors or errors returned by `f`.
    pub fn with_lock<F, T>(&self, path: &Path, f: F) -> Result<T, StoreError>
    where
        F: FnOnce() -> Result<T, StoreError>,
    {
        let _guard = self.lock(path)?;
        f()
    }

    /// Runs `f` while holding the shared read lock for `path`.
    ///
    /// # Errors
    /// Propagates lock acquisition errors or errors returned by `f`.
    pub fn with_shared_lock<F, T>(&self, path: &Path, f: F) -> Result<T, StoreError>
    where
        F: FnOnce() -> Result<T, StoreError>,
    {
        let _guard = self.lock_shared(path)?;
        f()
    }
}

fn temp_sibling_path(target: &Path) -> Result<(PathBuf, PathBuf), StoreError> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| StoreError::InvalidPath(target.display().to_string()))?;
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.{}.{seq}.tmp", std::process::id());
    Ok((parent.clone(), parent.join(tmp_name)))
}

fn retry_transient_rename(from: &Path, to: &Path) -> Result<(), std::io::Error> {
    let mut attempt = 0u32;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && attempt < 4
                    && (err.kind() == ErrorKind::PermissionDenied
                        || matches!(err.raw_os_error(), Some(5 | 32 | 33))) =>
            {
                std::thread::sleep(Duration::from_millis(10u64 << attempt));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Atomically writes `bytes` to `target` using temp file, `sync_all`, rename, and `sync_dir`.
///
/// # Errors
/// Returns [`StoreError`] if path validation, file write, sync, or rename fails.
pub fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    if target.as_os_str().is_empty() {
        return Err(StoreError::InvalidPath("empty target path".to_string()));
    }
    let (parent, tmp_path) = temp_sibling_path(target)?;
    fs::create_dir_all(&parent)?;

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;

    let write_res = (|| -> Result<(), std::io::Error> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(StoreError::Io(err));
    }

    if let Err(err) = retry_transient_rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(StoreError::Io(err));
    }
    sync_dir(&parent)?;
    Ok(())
}

pub fn atomic_write_str(target: &Path, text: &str) -> Result<(), StoreError> {
    atomic_write_bytes(target, text.as_bytes())
}

pub fn atomic_write_json<T: Serialize>(target: &Path, value: &T) -> Result<(), StoreError> {
    let body = serde_json::to_string_pretty(value)?;
    atomic_write_bytes(target, body.as_bytes())
}

pub fn read_json<T: DeserializeOwned>(target: &Path) -> Result<T, StoreError> {
    let raw = fs::read_to_string(target)?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    Ok(serde_json::from_str(stripped)?)
}

pub fn read_json_or_default<T: DeserializeOwned + Default>(target: &Path) -> Result<T, StoreError> {
    match fs::read_to_string(target) {
        Ok(raw) => {
            let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            Ok(serde_json::from_str(stripped)?)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(T::default()),
        Err(err) => Err(StoreError::Io(err)),
    }
}

pub fn locked_write_bytes(
    locks: &TargetLockMap,
    target: &Path,
    bytes: &[u8],
) -> Result<(), StoreError> {
    locks.with_lock(target, || atomic_write_bytes(target, bytes))
}

pub fn locked_write_json<T: Serialize>(
    locks: &TargetLockMap,
    target: &Path,
    value: &T,
) -> Result<(), StoreError> {
    locks.with_lock(target, || atomic_write_json(target, value))
}

pub fn locked_read_json<T: DeserializeOwned>(
    locks: &TargetLockMap,
    target: &Path,
) -> Result<T, StoreError> {
    locks.with_shared_lock(target, || read_json(target))
}

pub fn locked_update_json<T, F, R>(
    locks: &TargetLockMap,
    target: &Path,
    default_fn: impl FnOnce() -> T,
    f: F,
) -> Result<(T, R), StoreError>
where
    T: Serialize + DeserializeOwned,
    F: FnOnce(&mut T) -> Result<R, StoreError>,
{
    locks.with_lock(target, || {
        let mut current: T = match fs::read_to_string(target) {
            Ok(raw) => {
                let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                serde_json::from_str(stripped)?
            }
            Err(err) if err.kind() == ErrorKind::NotFound => default_fn(),
            Err(err) => return Err(StoreError::Io(err)),
        };
        let out = f(&mut current)?;
        atomic_write_json(target, &current)?;
        Ok((current, out))
    })
}

/// Optimistic-concurrency versioned JSON wrapper (`version: 3`, monotonic `rev`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionedDoc<T> {
    pub version: u32,
    pub rev: u64,
    pub data: T,
}

impl<T> VersionedDoc<T> {
    pub fn new(rev: u64, data: T) -> Self {
        Self {
            version: 3,
            rev,
            data,
        }
    }
}

pub fn read_versioned_json<T: DeserializeOwned + Default>(
    locks: &TargetLockMap,
    target: &Path,
) -> Result<VersionedDoc<T>, StoreError> {
    locks.with_shared_lock(target, || match fs::read_to_string(target) {
        Ok(raw) => {
            let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            let doc: VersionedDoc<T> = serde_json::from_str(stripped)?;
            if doc.version == 0 {
                return Err(StoreError::CorruptData(
                    "versioned document has invalid version 0".to_string(),
                ));
            }
            Ok(doc)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(VersionedDoc::new(0, T::default())),
        Err(err) => Err(StoreError::Io(err)),
    })
}

pub fn write_versioned_json<T: Serialize + DeserializeOwned + Default>(
    locks: &TargetLockMap,
    target: &Path,
    expected_rev: Option<u64>,
    next_data: T,
) -> Result<VersionedDoc<T>, StoreError> {
    locks.with_lock(target, || {
        let current: VersionedDoc<T> = match fs::read_to_string(target) {
            Ok(raw) => {
                let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                serde_json::from_str(stripped)?
            }
            Err(err) if err.kind() == ErrorKind::NotFound => VersionedDoc::new(0, T::default()),
            Err(err) => return Err(StoreError::Io(err)),
        };
        if let Some(exp) = expected_rev
            && current.rev != exp
        {
            return Err(StoreError::RevisionConflict {
                expected: exp,
                actual: current.rev,
            });
        }
        let next = VersionedDoc::new(current.rev + 1, next_data);
        atomic_write_json(target, &next)?;
        Ok(next)
    })
}

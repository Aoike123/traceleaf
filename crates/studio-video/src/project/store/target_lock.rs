use super::*;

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

    pub(super) fn key_from_resolved(resolved: &Path) -> String {
        #[cfg(windows)]
        {
            let raw = resolved.to_string_lossy().replace('/', "\\");
            let stripped = if raw
                .get(..8)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("\\\\?\\unc\\"))
            {
                format!("\\\\{}", &raw[8..])
            } else if let Some(rest) = raw.strip_prefix("\\\\?\\") {
                rest.to_string()
            } else {
                raw
            };
            let mut normalized = PathBuf::new();
            let mut has_root = false;
            let mut normal_depth = 0usize;
            for component in Path::new(&stripped).components() {
                match component {
                    Component::Prefix(prefix) => {
                        normalized.push(prefix.as_os_str());
                    }
                    Component::RootDir => {
                        normalized.push(component.as_os_str());
                        has_root = true;
                    }
                    Component::CurDir => {}
                    Component::ParentDir => {
                        if normal_depth > 0 {
                            normalized.pop();
                            normal_depth -= 1;
                        } else if !has_root {
                            normalized.push(component.as_os_str());
                        }
                    }
                    Component::Normal(seg) => {
                        normalized.push(seg);
                        normal_depth += 1;
                    }
                }
            }
            normalized.to_string_lossy().to_lowercase()
        }
        #[cfg(target_os = "macos")]
        {
            resolved.to_string_lossy().to_lowercase()
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            resolved.to_string_lossy().into_owned()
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
        Ok(retry_transient_io(|| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(lock_path)
        })?)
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

        retry_transient_io(|| fs::create_dir_all(&parent))?;
        let file = Self::open_lock_file(&lock_path)?;
        retry_transient_io(|| file.lock())?;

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

        let file_lock = if matches!(retry_transient_io(|| parent.try_exists()), Ok(true)) {
            let file = Self::open_lock_file(&lock_path)?;
            retry_transient_io(|| file.lock_shared())?;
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

        retry_transient_io(|| fs::create_dir_all(&parent))?;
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

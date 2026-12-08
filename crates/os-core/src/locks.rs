//! Cross-process OS file locks, bounded multi-slot gate semaphores, and canonical target lock keys.

// Rust guideline compliant 2026-10-09

use crate::OsError;
use crate::path_guard::{is_reparse_or_symlink, normalize_lexical, plain_path};
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LOCK_RETRY_MAX: u32 = 10;
const LOCK_RETRY_BASE_MS: u64 = 5;

fn storage(err: std::io::Error) -> OsError {
    OsError::Storage(err.to_string())
}

fn is_transient_open_error(err: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        err.kind() == ErrorKind::PermissionDenied || matches!(err.raw_os_error(), Some(5 | 32 | 33))
    }
    #[cfg(not(windows))]
    {
        err.kind() == ErrorKind::Interrupted
    }
}

fn open_lock_file(lock_path: &Path) -> Result<File, OsError> {
    if lock_path.as_os_str().is_empty() {
        return Err(OsError::InvalidArgument(
            "lock file path must not be empty".into(),
        ));
    }
    let parent = lock_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            OsError::InvalidArgument(format!(
                "lock path has no parent directory: {}",
                lock_path.display()
            ))
        })?;
    for ancestor in parent.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if is_reparse_or_symlink(&meta) => {
                return Err(OsError::InvalidArgument(format!(
                    "lock directory ancestor must not be a symlink: {}",
                    ancestor.display()
                )));
            }
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(storage(err)),
        }
    }
    fs::create_dir_all(parent).map_err(storage)?;
    match fs::symlink_metadata(lock_path) {
        Ok(meta) if is_reparse_or_symlink(&meta) || meta.is_dir() => {
            return Err(OsError::InvalidArgument(format!(
                "lock file target is not a regular file: {}",
                lock_path.display()
            )));
        }
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(storage(err)),
    }

    let mut attempt = 0u32;
    loop {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
        {
            Ok(file) => return Ok(file),
            Err(err) if attempt < LOCK_RETRY_MAX && is_transient_open_error(&err) => {
                std::thread::sleep(Duration::from_millis(
                    LOCK_RETRY_BASE_MS.saturating_mul(1u64 << attempt.min(6)),
                ));
                attempt += 1;
            }
            Err(err) => return Err(storage(err)),
        }
    }
}

/// Exclusive cross-process OS advisory file lock (`LockFileEx` on Windows, `flock` on Unix).
///
/// The underlying OS lock is released automatically when dropped.
///
/// Callers must keep the backing lockfile persistent on disk and never unlink it after
/// unlocking; unlinking a lockfile on Unix breaks inode continuity for concurrent waiters.
#[derive(Debug)]
pub struct HostFileLock {
    path: PathBuf,
    file: File,
}

impl HostFileLock {
    /// Returns the filesystem path of the lockfile.
    #[must_use]
    pub fn lock_path(&self) -> &Path {
        &self.path
    }

    /// Explicitly unlocks and closes the lockfile, surfacing any OS unlock error.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Storage`] if releasing the OS file lock fails.
    pub fn unlock(self) -> Result<(), OsError> {
        let res = self.file.unlock().map_err(storage);
        std::mem::forget(self);
        res
    }
}

impl Drop for HostFileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(unix)]
fn locked_file_matches_path(file: &File, lock_path: &Path) -> Result<bool, OsError> {
    use std::os::unix::fs::MetadataExt;
    let fd_meta = file.metadata().map_err(storage)?;
    match fs::symlink_metadata(lock_path) {
        Ok(path_meta) => {
            if is_reparse_or_symlink(&path_meta) || !path_meta.is_file() {
                return Err(OsError::InvalidArgument(format!(
                    "lock file target is not a regular file: {}",
                    lock_path.display()
                )));
            }
            Ok(fd_meta.dev() == path_meta.dev() && fd_meta.ino() == path_meta.ino())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(storage(err)),
    }
}

#[cfg(not(unix))]
fn locked_file_matches_path(_file: &File, _lock_path: &Path) -> Result<bool, OsError> {
    Ok(true)
}

/// Acquires an exclusive cross-process OS file lock at `lock_path`, blocking until available.
///
/// # Errors
///
/// Returns [`OsError::InvalidArgument`] if `lock_path` is empty or points to a symlink/directory,
/// or [`OsError::Storage`] if opening or locking the file fails.
pub fn acquire_file_lock(lock_path: &Path) -> Result<HostFileLock, OsError> {
    loop {
        let file = open_lock_file(lock_path)?;
        loop {
            match file.lock() {
                Ok(()) => break,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => return Err(storage(err)),
            }
        }
        if locked_file_matches_path(&file, lock_path)? {
            return Ok(HostFileLock {
                path: lock_path.to_path_buf(),
                file,
            });
        }
        let _ = file.unlock();
    }
}

/// Attempts to acquire an exclusive cross-process OS file lock without blocking.
///
/// Returns `Ok(None)` if another process or open handle currently holds the lock.
///
/// # Errors
///
/// Returns [`OsError::InvalidArgument`] if `lock_path` is invalid, or [`OsError::Storage`]
/// if opening or probing the lock fails.
pub fn try_acquire_file_lock(lock_path: &Path) -> Result<Option<HostFileLock>, OsError> {
    loop {
        let file = open_lock_file(lock_path)?;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
                Err(std::fs::TryLockError::Error(err)) if err.kind() == ErrorKind::Interrupted => {
                    continue;
                }
                Err(std::fs::TryLockError::Error(err)) => return Err(storage(err)),
            }
        }
        if locked_file_matches_path(&file, lock_path)? {
            return Ok(Some(HostFileLock {
                path: lock_path.to_path_buf(),
                file,
            }));
        }
        let _ = file.unlock();
    }
}

/// Held cross-process slot guard from [`acquire_gate_slot`] or [`try_acquire_gate_slot`].
#[derive(Debug)]
pub struct GateSlotGuard {
    gate_name: String,
    slot: usize,
    lock: HostFileLock,
}

impl GateSlotGuard {
    /// Returns the zero-based slot index held by this guard.
    #[must_use]
    pub const fn slot(&self) -> usize {
        self.slot
    }

    /// Returns the logical gate name.
    #[must_use]
    pub fn gate_name(&self) -> &str {
        &self.gate_name
    }

    /// Returns the underlying OS lockfile path for this slot.
    #[must_use]
    pub fn lock_path(&self) -> &Path {
        self.lock.lock_path()
    }
}

fn validate_gate_params(gate_name: &str, max_slots: usize) -> Result<(), OsError> {
    let valid_name = !gate_name.is_empty()
        && gate_name.len() <= 64
        && gate_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if !valid_name {
        return Err(OsError::InvalidArgument(format!(
            "invalid gate name `{gate_name}`"
        )));
    }
    if max_slots == 0 {
        return Err(OsError::InvalidArgument(
            "max_slots must be at least 1".into(),
        ));
    }
    Ok(())
}

/// Attempts once to acquire any free slot in `0..max_slots` under `lock_dir`.
///
/// # Errors
///
/// Returns [`OsError`] if parameters are invalid or lockfile operations fail.
pub fn try_acquire_gate_slot(
    lock_dir: &Path,
    gate_name: &str,
    max_slots: usize,
) -> Result<Option<GateSlotGuard>, OsError> {
    validate_gate_params(gate_name, max_slots)?;
    for slot in 0..max_slots {
        let slot_path = lock_dir.join(format!("{gate_name}.slot-{slot}.lock"));
        if let Some(lock) = try_acquire_file_lock(&slot_path)? {
            return Ok(Some(GateSlotGuard {
                gate_name: gate_name.to_string(),
                slot,
                lock,
            }));
        }
    }
    Ok(None)
}

/// Blocks until one slot in `0..max_slots` under `lock_dir` is acquired across processes.
///
/// # Errors
///
/// Returns [`OsError`] if parameters are invalid or lockfile operations fail.
pub fn acquire_gate_slot(
    lock_dir: &Path,
    gate_name: &str,
    max_slots: usize,
) -> Result<GateSlotGuard, OsError> {
    validate_gate_params(gate_name, max_slots)?;
    let mut backoff_ms = 2u64;
    loop {
        if let Some(guard) = try_acquire_gate_slot(lock_dir, gate_name, max_slots)? {
            return Ok(guard);
        }
        std::thread::sleep(Duration::from_millis(backoff_ms));
        backoff_ms = (backoff_ms * 2).min(25);
    }
}

/// Attempts to acquire a gate slot, returning `Ok(None)` if `timeout` elapses first.
///
/// # Errors
///
/// Returns [`OsError`] if parameters are invalid or lockfile operations fail.
pub fn acquire_gate_slot_timeout(
    lock_dir: &Path,
    gate_name: &str,
    max_slots: usize,
    timeout: Duration,
) -> Result<Option<GateSlotGuard>, OsError> {
    validate_gate_params(gate_name, max_slots)?;
    let deadline = Instant::now() + timeout;
    let mut backoff_ms = 2u64;
    loop {
        if let Some(guard) = try_acquire_gate_slot(lock_dir, gate_name, max_slots)? {
            return Ok(Some(guard));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        let sleep_for = Duration::from_millis(backoff_ms).min(deadline - now);
        std::thread::sleep(sleep_for);
        backoff_ms = (backoff_ms * 2).min(25);
    }
}

/// Physical OS directory identity `(volume_serial/dev, file_index/inode)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PhysicalDirId {
    /// Volume serial number on Windows or device ID (`st_dev`) on Unix.
    pub device_id: u64,
    /// NTFS file index on Windows or inode number (`st_ino`) on Unix.
    pub file_id: u64,
}

/// Reads the physical filesystem identity of an existing directory.
///
/// # Errors
///
/// Returns [`OsError::InvalidArgument`] if `dir` is a symlink/reparse point or not a directory,
/// or [`OsError::Storage`] on OS metadata errors.
pub fn physical_dir_id(dir: &Path) -> Result<PhysicalDirId, OsError> {
    let meta = fs::symlink_metadata(dir).map_err(storage)?;
    if is_reparse_or_symlink(&meta) || !meta.is_dir() {
        return Err(OsError::InvalidArgument(format!(
            "expected non-link directory for lock identity: {}",
            dir.display()
        )));
    }

    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            GetFileInformationByHandle,
        };

        let handle_file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir)
            .map_err(storage)?;
        let handle_meta = handle_file.metadata().map_err(storage)?;
        if is_reparse_or_symlink(&handle_meta) || !handle_meta.is_dir() {
            return Err(OsError::InvalidArgument(format!(
                "expected non-link directory for lock identity: {}",
                dir.display()
            )));
        }
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `handle_file` owns a live OS directory handle for the duration of this call,
        // and `&mut info` points to an aligned, stack-allocated `BY_HANDLE_FILE_INFORMATION`.
        if unsafe { GetFileInformationByHandle(handle_file.as_raw_handle(), &mut info) } == 0 {
            return Err(storage(std::io::Error::last_os_error()));
        }
        Ok(PhysicalDirId {
            device_id: u64::from(info.dwVolumeSerialNumber),
            file_id: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        })
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(PhysicalDirId {
            device_id: meta.dev(),
            file_id: meta.ino(),
        })
    }

    #[cfg(not(any(windows, unix)))]
    {
        let canonical = dir.canonicalize().map_err(storage)?;
        let digest = sha256_bytes(canonical.to_string_lossy().as_bytes());
        let device_id = u64::from_le_bytes(digest[..8].try_into().unwrap_or([0; 8]));
        let file_id = u64::from_le_bytes(digest[8..16].try_into().unwrap_or([0; 8]));
        Ok(PhysicalDirId { device_id, file_id })
    }
}

/// Computes a canonical lock key for `target` from `(physical_parent_dir_id, case_folded_leaf_name)`.
///
/// When `target`'s immediate parent directory does not yet exist, uses the deepest existing
/// canonical ancestor's [`PhysicalDirId`] paired with the case-folded relative suffix.
///
/// # Errors
///
/// Returns [`OsError`] if `target` is empty, has no parent, or traverses a symlink/reparse point.
pub fn target_lock_key(target: &Path) -> Result<String, OsError> {
    if target.as_os_str().is_empty() {
        return Err(OsError::InvalidArgument(
            "target path must not be empty".into(),
        ));
    }
    let abs = normalize_lexical(&std::path::absolute(plain_path(target)).map_err(storage)?);
    let parent = abs
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            OsError::InvalidArgument(format!("target has no parent directory: {}", abs.display()))
        })?;
    let leaf = abs.file_name().ok_or_else(|| {
        OsError::InvalidArgument(format!("target has no file name: {}", abs.display()))
    })?;

    let mut existing_dir = parent;
    let mut suffix_parts: Vec<String> = vec![leaf.to_string_lossy().to_lowercase()];
    while fs::symlink_metadata(existing_dir)
        .err()
        .is_some_and(|e| e.kind() == ErrorKind::NotFound)
    {
        if let Some(name) = existing_dir.file_name() {
            suffix_parts.push(name.to_string_lossy().to_lowercase());
        }
        let Some(up) = existing_dir.parent() else {
            break;
        };
        existing_dir = up;
    }
    suffix_parts.reverse();

    let dir_id = physical_dir_id(existing_dir)?;
    let key_input = format!(
        "dir:{:016x}:{:016x}:{}",
        dir_id.device_id,
        dir_id.file_id,
        suffix_parts.join("/")
    );
    Ok(sha256_hex(key_input.as_bytes()))
}

/// Resolves the lockfile path under `locks_dir` for `target`.
///
/// # Errors
///
/// Returns [`OsError`] if `target` cannot be resolved to a valid physical parent identity.
pub fn lock_path_for_target(locks_dir: &Path, target: &Path) -> Result<PathBuf, OsError> {
    let key = target_lock_key(target)?;
    Ok(locks_dir.join("files").join(format!("{key}.lock")))
}

/// Returns the default host lock directory (`$MERIDIAN_DATA_DIR/locks` or `<temp>/meridian-data/locks`).
#[must_use]
pub fn default_locks_dir() -> PathBuf {
    if let Some(raw) = std::env::var_os("MERIDIAN_DATA_DIR") {
        let trimmed = raw.to_string_lossy().trim().to_string();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("locks");
        }
    }
    std::env::temp_dir().join("meridian-data").join("locks")
}

/// Computes lowercase SHA-256 hex digest of `data` without extra platform crate dependencies.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = sha256_bytes(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let delta = [a, b, c, d, e, f, g, hh];
        for (acc, v) in h.iter_mut().zip(delta) {
            *acc = acc.wrapping_add(v);
        }
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn scratch_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "meridian-locks-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cross_process_helper_entry() {
        let Some(mode) = std::env::var_os("MERIDIAN_LOCK_CHILD_MODE") else {
            return;
        };
        let mode = mode.to_string_lossy();
        match mode.as_ref() {
            "hold_file" => {
                let lock_path = PathBuf::from(
                    std::env::var_os("MERIDIAN_LOCK_PATH").expect("MERIDIAN_LOCK_PATH"),
                );
                let _guard = acquire_file_lock(&lock_path).expect("child acquire file lock");
                println!("LOCKED");
                let _ = std::io::stdout().flush();
                let mut buf = Vec::new();
                let _ = std::io::stdin().read_to_end(&mut buf);
            }
            "hold_slot" => {
                let lock_dir = PathBuf::from(
                    std::env::var_os("MERIDIAN_LOCK_DIR").expect("MERIDIAN_LOCK_DIR"),
                );
                let gate_name = std::env::var("MERIDIAN_LOCK_GATE").expect("MERIDIAN_LOCK_GATE");
                let max_slots: usize = std::env::var("MERIDIAN_LOCK_SLOTS")
                    .expect("MERIDIAN_LOCK_SLOTS")
                    .parse()
                    .expect("parse max_slots");
                let guard = acquire_gate_slot(&lock_dir, &gate_name, max_slots)
                    .expect("child acquire gate slot");
                println!("LOCKED:{}", guard.slot());
                let _ = std::io::stdout().flush();
                let mut buf = Vec::new();
                let _ = std::io::stdin().read_to_end(&mut buf);
            }
            "handoff" => {
                let lock_path = PathBuf::from(
                    std::env::var_os("MERIDIAN_LOCK_PATH").expect("MERIDIAN_LOCK_PATH"),
                );
                let state_path = PathBuf::from(
                    std::env::var_os("MERIDIAN_LOCK_STATE").expect("MERIDIAN_LOCK_STATE"),
                );
                let log_path = PathBuf::from(
                    std::env::var_os("MERIDIAN_LOCK_LOG").expect("MERIDIAN_LOCK_LOG"),
                );
                let go_path =
                    PathBuf::from(std::env::var_os("MERIDIAN_LOCK_GO").expect("MERIDIAN_LOCK_GO"));
                let worker_id =
                    std::env::var("MERIDIAN_LOCK_WORKER").expect("MERIDIAN_LOCK_WORKER");
                let rounds: usize = std::env::var("MERIDIAN_LOCK_ROUNDS")
                    .expect("MERIDIAN_LOCK_ROUNDS")
                    .parse()
                    .expect("parse rounds");

                println!("READY:{worker_id}");
                let _ = std::io::stdout().flush();
                let deadline = Instant::now() + Duration::from_secs(15);
                while !go_path.exists() {
                    assert!(Instant::now() < deadline, "timed out waiting for go signal");
                    std::thread::sleep(Duration::from_millis(2));
                }

                for round in 0..rounds {
                    let guard = acquire_file_lock(&lock_path).expect("acquire persistent lock");
                    let prev = fs::read_to_string(&state_path).unwrap_or_default();
                    assert!(
                        prev.trim().is_empty(),
                        "concurrent holder observed in {worker_id} round {round}: `{prev}`"
                    );
                    fs::write(&state_path, &worker_id).expect("write active holder");
                    {
                        let mut log = OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&log_path)
                            .expect("open log");
                        writeln!(log, "ENTER {worker_id} {round}").expect("write enter");
                    }
                    std::thread::sleep(Duration::from_millis(8));
                    let observed = fs::read_to_string(&state_path).expect("read active holder");
                    assert_eq!(
                        observed.trim(),
                        worker_id,
                        "active holder overwritten mid-critical-section"
                    );
                    fs::write(&state_path, "").expect("clear active holder");
                    {
                        let mut log = OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&log_path)
                            .expect("open log");
                        writeln!(log, "EXIT {worker_id} {round}").expect("write exit");
                    }
                    guard.unlock().expect("unlock persistent lock");
                    std::thread::yield_now();
                }
            }
            other => panic!("unexpected MERIDIAN_LOCK_CHILD_MODE: {other}"),
        }
    }

    #[test]
    fn host_file_lock_blocks_and_releases_across_processes() {
        let dir = scratch_dir("xproc-file");
        let lock_path = dir.join("locks").join("shared.lock");
        let exe = std::env::current_exe().unwrap();

        let mut child = Command::new(exe)
            .args([
                "--exact",
                "locks::tests::cross_process_helper_entry",
                "--nocapture",
            ])
            .env("MERIDIAN_LOCK_CHILD_MODE", "hold_file")
            .env("MERIDIAN_LOCK_PATH", &lock_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();

        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            assert!(n > 0, "child exited before signalling LOCKED");
            if line.trim() == "LOCKED" {
                break;
            }
        }

        assert!(
            try_acquire_file_lock(&lock_path).unwrap().is_none(),
            "parent must observe cross-process lock conflict while child holds lock"
        );

        drop(child.stdin.take());
        let status = child.wait().unwrap();
        drop(reader);
        assert!(status.success());

        let acquired = try_acquire_file_lock(&lock_path)
            .unwrap()
            .expect("parent should acquire lock immediately after child exits");
        acquired.unlock().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gate_slot_guard_enforces_max_slots_across_processes() {
        let dir = scratch_dir("xproc-gate");
        let lock_dir = dir.join("locks");
        let exe = std::env::current_exe().unwrap();

        let spawn_holder = || {
            let mut child = Command::new(&exe)
                .args([
                    "--exact",
                    "locks::tests::cross_process_helper_entry",
                    "--nocapture",
                ])
                .env("MERIDIAN_LOCK_CHILD_MODE", "hold_slot")
                .env("MERIDIAN_LOCK_DIR", &lock_dir)
                .env("MERIDIAN_LOCK_GATE", "render_gate")
                .env("MERIDIAN_LOCK_SLOTS", "2")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut reader = BufReader::new(child.stdout.take().unwrap());
            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).unwrap();
                assert!(n > 0, "child exited before signalling LOCKED");
                if line.trim().starts_with("LOCKED:") {
                    break;
                }
            }
            (child, reader)
        };

        let (mut c1, r1) = spawn_holder();
        let (mut c2, r2) = spawn_holder();

        assert!(
            try_acquire_gate_slot(&lock_dir, "render_gate", 2)
                .unwrap()
                .is_none(),
            "all 2 slots must be occupied across processes"
        );

        drop(c1.stdin.take());
        assert!(c1.wait().unwrap().success());
        drop(r1);

        let slot_guard = try_acquire_gate_slot(&lock_dir, "render_gate", 2)
            .unwrap()
            .expect("one slot must become free after first child releases");
        drop(slot_guard);

        drop(c2.stdin.take());
        assert!(c2.wait().unwrap().success());
        drop(r2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn three_process_lock_handoff_preserves_mutual_exclusion() {
        let dir = scratch_dir("xproc-handoff-3");
        let lock_path = dir.join("locks").join("persistent.lock");
        let state_path = dir.join("state.txt");
        let log_path = dir.join("handoff.log");
        let go_path = dir.join("go");
        fs::write(&state_path, "").unwrap();
        let exe = std::env::current_exe().unwrap();

        let rounds = 5usize;
        let mut children = Vec::new();
        for idx in 0..3 {
            let worker = format!("w{idx}");
            let mut child = Command::new(&exe)
                .args([
                    "--exact",
                    "locks::tests::cross_process_helper_entry",
                    "--nocapture",
                ])
                .env("MERIDIAN_LOCK_CHILD_MODE", "handoff")
                .env("MERIDIAN_LOCK_PATH", &lock_path)
                .env("MERIDIAN_LOCK_STATE", &state_path)
                .env("MERIDIAN_LOCK_LOG", &log_path)
                .env("MERIDIAN_LOCK_GO", &go_path)
                .env("MERIDIAN_LOCK_WORKER", &worker)
                .env("MERIDIAN_LOCK_ROUNDS", rounds.to_string())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();

            let mut reader = BufReader::new(child.stdout.take().unwrap());
            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).unwrap();
                assert!(n > 0, "worker {worker} exited before READY");
                if line.trim() == format!("READY:{worker}") {
                    break;
                }
            }
            children.push((worker, child, reader));
        }

        fs::write(&go_path, b"go").unwrap();
        for (worker, mut child, reader) in children {
            let status = child.wait().unwrap();
            drop(reader);
            assert!(status.success(), "worker {worker} failed: {status}");
        }

        assert!(
            lock_path.is_file(),
            "persistent lockfile must remain on disk across handoffs"
        );
        let log = fs::read_to_string(&log_path).unwrap();
        let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 3 * rounds * 2);
        let mut active: Option<String> = None;
        for line in lines {
            let parts: Vec<&str> = line.split_whitespace().collect();
            assert_eq!(parts.len(), 3, "unexpected log line: {line}");
            match parts[0] {
                "ENTER" => {
                    assert!(
                        active.is_none(),
                        "mutual exclusion violated: {:?} entered while {:?} held lock",
                        parts[1],
                        active
                    );
                    active = Some(format!("{}:{}", parts[1], parts[2]));
                }
                "EXIT" => {
                    assert_eq!(
                        active.as_deref(),
                        Some(format!("{}:{}", parts[1], parts[2]).as_str()),
                        "mismatched exit for {line}"
                    );
                    active = None;
                }
                other => panic!("unexpected event {other}"),
            }
        }
        assert!(active.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn target_lock_key_folds_leaf_case_and_uses_physical_parent_id() {
        let dir = scratch_dir("key");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let k1 = target_lock_key(&sub.join("Voice.JSON")).unwrap();
        let k2 = target_lock_key(&dir.join("sub").join(".").join("voice.json")).unwrap();
        let k3 = target_lock_key(&sub.join("other.json")).unwrap();
        assert_eq!(k1, k2);
        assert_ne!(k1, k3);
        let _ = fs::remove_dir_all(&dir);
    }
}

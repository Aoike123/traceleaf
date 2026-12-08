use crate::OsError;
use std::borrow::Cow;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

fn invalid() -> OsError {
    OsError::InvalidArgument("path is unsafe or outside the configured root".into())
}

/// Strips Windows `\\?\` / `\\?\UNC\` verbatim prefixes into ordinary spellings
/// for consistent path comparisons and external tool invocations.
pub fn plain_path(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::path::Prefix;

        let mut parts = path.components();
        if let Some(Component::Prefix(prefix)) = parts.next() {
            let mut plain = match prefix.kind() {
                Prefix::VerbatimDisk(drive) if parts.as_path().has_root() => {
                    OsString::from(format!("{}:", char::from(drive)))
                }
                Prefix::VerbatimUNC(server, share) => {
                    let mut unc = OsString::from(r"\\");
                    unc.push(server);
                    unc.push(r"\");
                    unc.push(share);
                    unc
                }
                _ => return Cow::Borrowed(path),
            };
            plain.push(parts.as_path());
            return Cow::Owned(PathBuf::from(plain));
        }
    }
    Cow::Borrowed(path)
}

/// Normalizes a path lexically without touching the filesystem.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in plain_path(path).components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = out
                    .components()
                    .next_back()
                    .is_some_and(|c| matches!(c, Component::Normal(_)));
                if can_pop {
                    out.pop();
                } else {
                    out.push(Component::ParentDir.as_os_str());
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// Returns true when the raw path begins with an unexpanded tilde (`~`) segment.
pub fn has_tilde_prefix(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_start();
    trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\")
}

/// Resolves `path` to its canonical existing ancestor plus normalized non-existent suffix,
/// rejecting traversal, UNC paths, control characters, and symlinks/reparse points.
pub fn resolve_canonical_or_ancestor(path: &Path) -> Result<PathBuf, OsError> {
    if has_tilde_prefix(path) {
        return Err(OsError::InvalidArgument(format!(
            "unexpanded `~` path is not allowed: {}",
            path.display()
        )));
    }
    let abs = absolute_workspace_root(path)?;
    for p in abs.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match p.symlink_metadata() {
            Ok(m) if is_reparse_or_symlink(&m) => return Err(invalid()),
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(storage(e)),
        }
    }
    let mut existing = abs.as_path();
    let mut tail_parts: Vec<&std::ffi::OsStr> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail_parts.push(name);
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut resolved = if existing.exists() {
        plain_path(&existing.canonicalize().map_err(storage)?).into_owned()
    } else {
        normalize_lexical(&abs)
    };
    for part in tail_parts.into_iter().rev() {
        resolved.push(part);
    }
    Ok(normalize_lexical(&resolved))
}

/// Returns true when `a` and `b` are equal or one contains the other.
pub fn paths_overlap(a: &Path, b: &Path) -> Result<bool, OsError> {
    let ra = resolve_canonical_or_ancestor(a)?;
    let rb = resolve_canonical_or_ancestor(b)?;
    #[cfg(windows)]
    let (ra, rb) = (
        PathBuf::from(ra.to_string_lossy().to_ascii_lowercase()),
        PathBuf::from(rb.to_string_lossy().to_ascii_lowercase()),
    );
    Ok(is_within(&ra, &rb) || is_within(&rb, &ra))
}

/// Returns true when `candidate` is lexically contained within `root`.
pub fn is_within(root: &Path, candidate: &Path) -> bool {
    let candidate = plain_path(candidate);
    let root = plain_path(root);
    match candidate.strip_prefix(root) {
        Ok(rel) => {
            rel.as_os_str().is_empty()
                || (!rel.components().any(|c| matches!(c, Component::ParentDir))
                    && !rel.is_absolute())
        }
        Err(_) => false,
    }
}

fn normalize_for_compare(path: &Path) -> PathBuf {
    let plain = normalize_lexical(path);
    #[cfg(windows)]
    {
        PathBuf::from(plain.to_string_lossy().to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        plain
    }
}

fn sqlite_sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartupLeafKind {
    File,
    Directory,
}

fn validate_absolute_no_reparse(path: &Path, leaf_kind: StartupLeafKind) -> Result<(), OsError> {
    let plain = plain_path(path);
    if plain.to_string_lossy().trim().is_empty() || has_tilde_prefix(&plain) {
        return Err(invalid());
    }
    check_spelling(&plain)?;
    if !plain.is_absolute() {
        return Err(invalid());
    }
    let abs = normalize_lexical(&plain);
    check_spelling(&abs)?;

    let mut ancestors: Vec<&Path> = abs
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    ancestors.reverse();
    let last_idx = ancestors.len().saturating_sub(1);
    for (idx, ancestor) in ancestors.into_iter().enumerate() {
        match ancestor.symlink_metadata() {
            Ok(meta) => {
                if is_reparse_or_symlink(&meta) {
                    return Err(invalid());
                }
                if idx < last_idx {
                    if !meta.is_dir() {
                        return Err(invalid());
                    }
                } else {
                    match leaf_kind {
                        StartupLeafKind::File => {
                            if meta.is_dir() || !meta.is_file() {
                                return Err(invalid());
                            }
                        }
                        StartupLeafKind::Directory => {
                            if !meta.is_dir() {
                                return Err(invalid());
                            }
                        }
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(storage(err)),
        }
    }
    Ok(())
}

/// Validates a SQLite database path and its `-wal`/`-shm` sidecars before directory creation or open.
///
/// Rejects empty, `~`-prefixed, relative, NUL, UNC, or `..` paths, and rejects symlinks or Windows
/// reparse points on the target paths, sidecars, or any existing ancestor.
///
/// # Errors
/// Returns [`OsError::InvalidArgument`] when the path or any ancestor/sidecar violates safety rules,
/// or [`OsError::Storage`] when filesystem metadata inspection fails unexpectedly.
pub fn validate_db_path(db_path: &Path) -> Result<(), OsError> {
    validate_absolute_no_reparse(db_path, StartupLeafKind::File)?;
    let wal_path = sqlite_sidecar_path(db_path, "-wal");
    let shm_path = sqlite_sidecar_path(db_path, "-shm");
    validate_absolute_no_reparse(&wal_path, StartupLeafKind::File)?;
    validate_absolute_no_reparse(&shm_path, StartupLeafKind::File)?;
    Ok(())
}

/// Validates startup `db_path`, `data_dir`, and `worktree_root` before directory creation or DB open.
///
/// Rejects invalid path spellings, symlinks/junctions/reparse points across all targets, `-wal`/`-shm`
/// sidecars, and existing ancestors, as well as unsafe mutual containment between `data_dir`,
/// `worktree_root`, and `db_path` (only `data_dir.join("worktrees")` is allowed inside `data_dir`).
///
/// # Errors
/// Returns [`OsError::InvalidArgument`] when any path or containment rule fails, or
/// [`OsError::Storage`] if filesystem metadata inspection fails unexpectedly.
pub fn validate_startup_paths(
    db_path: &Path,
    data_dir: &Path,
    worktree_root: &Path,
) -> Result<(), OsError> {
    validate_db_path(db_path)?;
    validate_absolute_no_reparse(data_dir, StartupLeafKind::Directory)?;
    validate_absolute_no_reparse(worktree_root, StartupLeafKind::Directory)?;

    let canon_data = normalize_for_compare(&resolve_canonical_or_ancestor(data_dir)?);
    let canon_wt = normalize_for_compare(&resolve_canonical_or_ancestor(worktree_root)?);
    let canon_db = normalize_for_compare(&resolve_canonical_or_ancestor(db_path)?);

    let expected_default_wt = canon_data.join("worktrees");
    if canon_wt == canon_data || is_within(&canon_wt, &canon_data) {
        return Err(invalid());
    }
    if is_within(&canon_data, &canon_wt) && canon_wt != expected_default_wt {
        return Err(invalid());
    }

    if canon_db == canon_data
        || is_within(&canon_db, &canon_data)
        || is_within(&canon_wt, &canon_db)
        || is_within(&canon_db, &canon_wt)
    {
        return Err(invalid());
    }
    Ok(())
}

fn absolute_workspace_root(root: &Path) -> Result<PathBuf, OsError> {
    let plain = plain_path(root);
    if plain.to_string_lossy().trim().is_empty() {
        return Err(invalid());
    }
    check_spelling(&plain)?;
    let abs = std::path::absolute(&plain).map_err(storage)?;
    check_spelling(&abs)?;
    Ok(abs)
}

/// Resolves an existing directory root cleanly, rejecting UNC paths, control chars,
/// and symlink/reparse-point segments.
pub fn resolve_real_root(root: &Path) -> Result<PathBuf, OsError> {
    let abs = absolute_workspace_root(root)?;
    if !abs.exists() {
        return Err(OsError::NotFound(format!(
            "workspace base does not exist: {}",
            abs.display()
        )));
    }
    for p in abs.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match p.symlink_metadata() {
            Ok(m) if is_reparse_or_symlink(&m) => return Err(invalid()),
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(storage(e)),
        }
    }
    let real = plain_path(&abs.canonicalize().map_err(storage)?).into_owned();
    if !real.is_dir() {
        return Err(invalid());
    }
    Ok(real)
}

pub fn is_reparse_or_symlink(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

/// Policy knobs for workspace path validation.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PathPolicy {
    pub(crate) reject_reserved_dirs: bool,
    pub(crate) reject_windows_illegal_chars: bool,
}

fn check_spelling(path: &Path) -> Result<(), OsError> {
    check_spelling_with_policy(path, PathPolicy::default())
}

fn check_spelling_with_policy(path: &Path, policy: PathPolicy) -> Result<(), OsError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    let separator = |b: u8| matches!(b, b'/' | b'\\');
    if bytes.contains(&0)
        || (bytes.len() >= 2 && separator(bytes[0]) && separator(bytes[1]))
        || bytes.split(|b| separator(*b)).any(|part| part == b"..")
    {
        return Err(invalid());
    }
    for c in path.components() {
        if let Component::Normal(name) = c {
            let name = name.to_string_lossy();
            if name.chars().any(char::is_control) {
                return Err(invalid());
            }
            if policy.reject_reserved_dirs
                && (name.eq_ignore_ascii_case(".meridian")
                    || name.eq_ignore_ascii_case(".vw")
                    || name.eq_ignore_ascii_case(".git"))
            {
                return Err(invalid());
            }
            if policy.reject_windows_illegal_chars
                && name.contains([':', '*', '?', '<', '>', '|', '"'])
            {
                return Err(invalid());
            }
            #[cfg(windows)]
            {
                // Win32 aliases trailing dots/spaces, device names and alternate streams.
                let stem = name
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .trim_end()
                    .to_ascii_uppercase();
                let device_number = |s: &str| {
                    matches!(
                        s,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                };
                if name.ends_with([' ', '.'])
                    || name.contains(':')
                    || matches!(
                        stem.as_str(),
                        "NUL" | "AUX" | "PRN" | "CON" | "CONIN$" | "CONOUT$"
                    )
                    || stem.strip_prefix("COM").is_some_and(device_number)
                    || stem.strip_prefix("LPT").is_some_and(device_number)
                {
                    return Err(invalid());
                }
            }
        }
    }
    Ok(())
}

fn storage(err: std::io::Error) -> OsError {
    OsError::Storage(err.to_string())
}

/// Resolve existing components under an existing directory, allowing a new suffix.
/// The result describes the filesystem at validation time.
pub fn normalize_and_validate_path(root: &Path, candidate: &Path) -> Result<PathBuf, OsError> {
    normalize_and_validate_with_policy(root, candidate, PathPolicy::default())
}

pub(crate) fn normalize_and_validate_with_policy(
    root: &Path,
    candidate: &Path,
    policy: PathPolicy,
) -> Result<PathBuf, OsError> {
    check_spelling(root)?;
    check_spelling_with_policy(candidate, policy)?;
    let base = root.canonicalize().map_err(storage)?;
    if !base.is_dir() {
        return Err(invalid());
    }
    let relative = if candidate.is_absolute() {
        let absolute_root = std::path::absolute(root).map_err(storage)?;
        candidate
            .strip_prefix(absolute_root)
            .or_else(|_| candidate.strip_prefix(&base))
            .map_err(|_| invalid())?
    } else {
        candidate
    };
    let mut result = base.clone();
    for component in relative.components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(part) => result.push(part),
            _ => return Err(invalid()),
        }
        match result.symlink_metadata() {
            Ok(_) => {
                // A dangling link is an error, even when its target does not exist yet.
                result = result.canonicalize().map_err(storage)?;
                if !result.starts_with(&base) {
                    return Err(invalid());
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(storage(err)),
        }
    }
    Ok(result)
}

/// Validates and resolves `target` (relative or in-root absolute) under `root`,
/// rejecting traversals, UNC/device paths, and symlink/reparse-point escapes.
pub fn assert_within_root(root: &Path, target: &str) -> Result<PathBuf, OsError> {
    if target.trim().is_empty() {
        return Err(invalid());
    }
    let root = resolve_real_root(root)?;
    let resolved = normalize_and_validate_path(&root, Path::new(target))?;
    let plain = plain_path(&resolved).into_owned();
    if !is_within(&root, &plain) {
        return Err(invalid());
    }
    Ok(plain)
}

/// Opens an existing regular non-link file under `root`.
pub fn open_workspace_file(root: &Path, target: &str) -> Result<File, OsError> {
    workspace_file(root, target, false)
}

/// Exclusively creates a file in an existing non-link workspace directory.
/// Writes to reserved workspace directories are rejected.
pub fn create_workspace_file(root: &Path, target: &str) -> Result<File, OsError> {
    workspace_file(root, target, true)
}

fn file_error(err: std::io::Error) -> OsError {
    if err.kind() == ErrorKind::NotFound {
        return OsError::NotFound(err.to_string());
    }
    #[cfg(unix)]
    if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
        return invalid();
    }
    storage(err)
}

fn workspace_file(root: &Path, target: &str, create_new: bool) -> Result<File, OsError> {
    if target.trim().is_empty() {
        return Err(invalid());
    }
    let root = absolute_workspace_root(root)?;
    let target = plain_path(Path::new(target));
    check_spelling(&target)?;
    let relative = if target.is_absolute() {
        match target.strip_prefix(&root) {
            Ok(relative) => relative,
            Err(_) => target
                .strip_prefix(resolve_real_root(&root)?)
                .map_err(|_| invalid())?,
        }
    } else {
        &target
    };
    if relative.file_name().is_none()
        || !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(invalid());
    }
    check_spelling_with_policy(
        relative,
        PathPolicy {
            reject_reserved_dirs: create_new,
            ..PathPolicy::default()
        },
    )?;
    // Walk the supplied spelling. Canonicalizing the target here would follow links.
    let file = open_pinned_file(&root, relative, create_new)?;
    let meta = file.metadata().map_err(file_error)?;
    if !meta.is_file() || is_reparse_or_symlink(&meta) {
        return Err(invalid());
    }
    Ok(file)
}

#[cfg(windows)]
fn open_pinned_file(root: &Path, relative: &Path, create_new: bool) -> Result<File, OsError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_TRAVERSE,
    };

    let path = root.join(relative);
    let parent = path.parent().ok_or_else(invalid)?;
    let ancestors: Vec<_> = parent.ancestors().collect();
    let mut pins = Vec::with_capacity(ancestors.len());
    for dir in ancestors.into_iter().rev() {
        // FILE_TRAVERSE participates in share-access checks. Hold the read
        // share through the leaf open to deny directory writes and renames.
        let pin = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | FILE_TRAVERSE)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir)
            .map_err(file_error)?;
        let meta = pin.metadata().map_err(file_error)?;
        if !meta.is_dir() || is_reparse_or_symlink(&meta) {
            return Err(invalid());
        }
        pins.push(pin);
    }
    if create_new {
        // A DOS short name can also refer to a reserved directory.
        let long_parent = parent.canonicalize().map_err(file_error)?;
        let long_root = root.canonicalize().map_err(file_error)?;
        check_spelling_with_policy(
            long_parent.strip_prefix(long_root).map_err(|_| invalid())?,
            PathPolicy {
                reject_reserved_dirs: true,
                ..PathPolicy::default()
            },
        )?;
    }
    fs::OpenOptions::new()
        .read(!create_new)
        .write(create_new)
        .create_new(create_new)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(file_error)
}

#[cfg(unix)]
fn open_pinned_file(root: &Path, relative: &Path, create_new: bool) -> Result<File, OsError> {
    use std::ffi::{CString, OsStr};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};

    fn open_at(dir: &File, name: &OsStr, flags: libc::c_int) -> Result<File, OsError> {
        let name = CString::new(name.as_bytes()).map_err(|_| invalid())?;
        // The directory descriptor and C string live through the syscall. The
        // successful openat returns a new descriptor owned by the returned File.
        let fd =
            unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o666 as libc::c_uint) };
        if fd < 0 {
            return Err(file_error(std::io::Error::last_os_error()));
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    let flags = libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let dir_flags = flags | libc::O_DIRECTORY | libc::O_RDONLY;
    let mut dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(dir_flags)
        .open("/")
        .map_err(file_error)?;
    let path = root.join(relative);
    for part in path.parent().ok_or_else(invalid)?.components() {
        if let Component::Normal(name) = part {
            dir = open_at(&dir, name, dir_flags)?;
        }
    }
    let access = if create_new {
        libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY
    } else {
        libc::O_RDONLY
    };
    open_at(
        &dir,
        path.file_name().ok_or_else(invalid)?,
        flags | libc::O_NONBLOCK | access,
    )
}

#[cfg(not(any(windows, unix)))]
fn open_pinned_file(_root: &Path, _relative: &Path, _create_new: bool) -> Result<File, OsError> {
    Err(OsError::Storage(
        "guarded workspace files are unsupported on this platform".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let dir = std::env::temp_dir().join(format!(
                    "meridian-pg-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("create temp dir: {e}"),
                }
            }
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(windows)]
    fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        matches!(status, Ok(s) if s.success())
    }

    #[cfg(unix)]
    fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[test]
    fn validate_startup_paths_allows_canonical_default_and_separate_roots() {
        let base = TempDir::new();
        let data_dir = base.0.join("data");
        let db_path = data_dir.join("meridian.db");
        let default_wt = data_dir.join("worktrees");
        let separate_wt = base.0.join("worktrees");

        assert!(validate_startup_paths(&db_path, &data_dir, &default_wt).is_ok());
        assert!(validate_startup_paths(&db_path, &data_dir, &separate_wt).is_ok());
    }

    #[test]
    fn validate_startup_paths_rejects_bad_spellings_and_mutual_containment() {
        let base = TempDir::new();
        let data_dir = base.0.join("data");
        let db_path = data_dir.join("meridian.db");
        let valid_wt = data_dir.join("worktrees");

        for bad in [
            Path::new(""),
            Path::new("   "),
            Path::new("relative/path"),
            Path::new("~/meridian"),
            Path::new(r"\\server\share\meridian"),
        ] {
            assert!(validate_startup_paths(bad, &data_dir, &valid_wt).is_err());
            assert!(validate_startup_paths(&db_path, bad, &valid_wt).is_err());
            assert!(validate_startup_paths(&db_path, &data_dir, bad).is_err());
        }

        // Parent traversal in spelling
        let dotdot = data_dir.join("..").join("escaped");
        assert!(validate_startup_paths(&db_path, &dotdot, &valid_wt).is_err());

        // Overlapping data_dir and worktree_root (other than data_dir/worktrees)
        assert!(validate_startup_paths(&db_path, &data_dir, &data_dir).is_err());
        assert!(validate_startup_paths(&db_path, &data_dir, &data_dir.join("vault")).is_err());
        assert!(validate_startup_paths(&db_path, &data_dir.join("sub"), &data_dir).is_err());
        assert!(
            validate_startup_paths(&valid_wt.join("meridian.db"), &data_dir, &valid_wt).is_err()
        );
        assert!(validate_startup_paths(&data_dir, &data_dir, &valid_wt).is_err());
    }

    #[test]
    fn validate_startup_paths_rejects_reparse_points_on_targets_ancestors_and_sidecars() {
        let base = TempDir::new();
        let real_target = base.0.join("real_target");
        fs::create_dir_all(&real_target).unwrap();

        let junction = base.0.join("junction_root");
        if !create_junction_or_dir_link(&real_target, &junction) {
            return;
        }

        let safe_data = base.0.join("safe_data");
        let safe_wt = base.0.join("safe_wt");
        let safe_db = safe_data.join("meridian.db");

        // Reparse point on data_dir target & ancestor
        assert!(
            validate_startup_paths(&junction.join("meridian.db"), &junction, &safe_wt).is_err()
        );
        assert!(
            validate_startup_paths(
                &junction.join("nested/meridian.db"),
                &junction.join("nested"),
                &safe_wt
            )
            .is_err()
        );

        // Reparse point on worktree_root target & ancestor
        assert!(validate_startup_paths(&safe_db, &safe_data, &junction).is_err());
        assert!(validate_startup_paths(&safe_db, &safe_data, &junction.join("nested_wt")).is_err());

        // Reparse point on db_path or -wal/-shm sidecars (using directory junction at sidecar path)
        fs::create_dir_all(&safe_data).unwrap();
        let wal_link = base.0.join("safe_data").join("meridian.db-wal");
        if create_junction_or_dir_link(&real_target, &wal_link) {
            assert!(validate_startup_paths(&safe_db, &safe_data, &safe_wt).is_err());
            let _ = fs::remove_dir(&wal_link);
        }
        let shm_link = base.0.join("safe_data").join("meridian.db-shm");
        if create_junction_or_dir_link(&real_target, &shm_link) {
            assert!(validate_startup_paths(&safe_db, &safe_data, &safe_wt).is_err());
            let _ = fs::remove_dir(&shm_link);
        }
    }
}

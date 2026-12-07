use crate::OsError;
use std::borrow::Cow;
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

/// Resolves an existing directory root cleanly, rejecting UNC paths, control chars,
/// and symlink/reparse-point segments.
pub fn resolve_real_root(root: &Path) -> Result<PathBuf, OsError> {
    let plain = plain_path(root);
    if plain.to_string_lossy().trim().is_empty() {
        return Err(invalid());
    }
    check_spelling(&plain)?;
    if !plain.exists() {
        return Err(OsError::NotFound(format!(
            "workspace base does not exist: {}",
            plain.display()
        )));
    }
    let abs = std::path::absolute(&plain).map_err(storage)?;
    for p in abs.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match p.symlink_metadata() {
            Ok(m) if is_reparse_or_symlink(&m) => return Err(invalid()),
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(storage(e)),
        }
    }
    let real = plain_path(&plain.canonicalize().map_err(storage)?).into_owned();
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
pub struct PathPolicy {
    pub reject_reserved_dirs: bool,
    pub reject_windows_illegal_chars: bool,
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

pub fn normalize_and_validate_with_policy(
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
pub fn open_workspace_file(root: &Path, target: &str) -> Result<std::fs::File, OsError> {
    let path = assert_within_root(root, target)?;
    let meta = std::fs::symlink_metadata(&path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            OsError::NotFound(format!("file not found: {}", path.display()))
        } else {
            storage(e)
        }
    })?;
    if !meta.is_file() || is_reparse_or_symlink(&meta) {
        return Err(invalid());
    }
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .map_err(storage)?
    };
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .map_err(storage)?
    };
    #[cfg(not(any(windows, unix)))]
    let file = std::fs::OpenOptions::new()
        .read(true)
        .open(&path)
        .map_err(storage)?;
    let opened_meta = file.metadata().map_err(storage)?;
    if !opened_meta.is_file() || is_reparse_or_symlink(&opened_meta) {
        return Err(invalid());
    }
    Ok(file)
}

/// Atomically creates a new regular file under `root`, rejecting reserved dirs and links.
pub fn create_workspace_file(root: &Path, target: &str) -> Result<std::fs::File, OsError> {
    if target.trim().is_empty() {
        return Err(invalid());
    }
    let root = resolve_real_root(root)?;
    let resolved = normalize_and_validate_with_policy(
        &root,
        Path::new(target),
        PathPolicy {
            reject_reserved_dirs: true,
            reject_windows_illegal_chars: false,
        },
    )?;
    let path = plain_path(&resolved).into_owned();
    if !is_within(&root, &path) {
        return Err(invalid());
    }
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .map_err(storage)?
    };
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .map_err(storage)?
    };
    #[cfg(not(any(windows, unix)))]
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(storage)?;
    Ok(file)
}

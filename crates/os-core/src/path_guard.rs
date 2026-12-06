use crate::OsError;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

fn invalid() -> OsError {
    OsError::InvalidArgument("path is unsafe or outside the configured root".into())
}

fn check_spelling(path: &Path) -> Result<(), OsError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    let separator = |b: u8| matches!(b, b'/' | b'\\');
    if bytes.contains(&0)
        || (bytes.len() >= 2 && separator(bytes[0]) && separator(bytes[1]))
        || bytes.split(|b| separator(*b)).any(|part| part == b"..")
    {
        return Err(invalid());
    }
    #[cfg(windows)]
    for c in path.components() {
        if let Component::Normal(name) = c {
            // Win32 aliases trailing dots/spaces, device names and alternate streams.
            let name = name.to_string_lossy();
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
    Ok(())
}

fn storage(err: std::io::Error) -> OsError {
    OsError::Storage(err.to_string())
}

/// Resolve existing components under an existing directory, allowing a new suffix.
/// The result describes the filesystem at validation time.
pub fn normalize_and_validate_path(root: &Path, candidate: &Path) -> Result<PathBuf, OsError> {
    check_spelling(root)?;
    check_spelling(candidate)?;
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

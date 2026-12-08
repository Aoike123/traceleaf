//! Durable render publication and its cancellation boundary.

use super::*;

pub(super) fn validate_staging(path: &Path, rel: &str) -> Result<(), String> {
    let metadata =
        fs::symlink_metadata(path).map_err(|e| format!("staging output missing for {rel}: {e}"))?;
    if os_core::path_guard::is_reparse_or_symlink(&metadata) || !metadata.is_file() {
        return Err(format!(
            "staging output is not a regular file: {}",
            path.display()
        ));
    }
    if metadata.len() == 0 {
        return Err(format!("staging output is empty: {}", path.display()));
    }
    Ok(())
}

pub(crate) fn artifact_digest(path: &Path) -> io::Result<String> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing artifact parent"))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| io::Error::other("invalid artifact name"))?;
    let file = os_core::path_guard::open_workspace_file(parent, name).map_err(io::Error::other)?;
    studio_video_drivers::media_sha256(file)
}

fn is_crosses_devices(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(17)
    }
    #[cfg(not(windows))]
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PublishState {
    Staging,
    Replacing,
    Synced,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PublishIntent {
    pub(crate) version: u32,
    pub(crate) state: PublishState,
    pub(crate) root_path: String,
    pub(crate) output_rel_path: String,
    pub(crate) staging_path: String,
    pub(crate) temp_path: Option<String>,
    pub(crate) target_path: String,
    #[serde(default)]
    pub(crate) artifact_sha256: Option<String>,
    pub(crate) updated_at_ms: i64,
}

pub(crate) fn publish_journal_path(staging: &Path) -> PathBuf {
    let mut os = staging.as_os_str().to_os_string();
    os.push(".publish-journal.json");
    PathBuf::from(os)
}

pub(crate) fn write_publish_intent_durable(
    journal_path: &Path,
    intent: &PublishIntent,
    sync_dir: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let payload = serde_json::to_vec(intent).map_err(|err| io::Error::other(err.to_string()))?;
    let parent = journal_path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "publish journal path has no parent",
        )
    })?;
    fs::create_dir_all(parent)?;
    let name = journal_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid journal file name"))?;
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    file.write_all(&payload)?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    atomic_rename_with_retry(&tmp, journal_path)?;
    sync_dir(parent)
}

pub(crate) fn sync_parent_dir(parent: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(parent)?.sync_all()
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        fs::OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(parent)?
            .sync_all()
    }
}

pub(crate) fn create_exclusive_temp_file(
    parent: &Path,
    target_name: &str,
) -> io::Result<(PathBuf, File)> {
    static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);
    loop {
        let seq = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!(".{target_name}.{}.{seq}.tmp", std::process::id());
        let temp = parent.join(&temp_name);
        match os_core::path_guard::create_workspace_file(parent, &temp_name) {
            Ok(file) => return Ok((temp, file)),
            Err(os_core::OsError::Conflict(_)) => continue,
            Err(err) => return Err(io::Error::other(err.to_string())),
        }
    }
}

pub(crate) fn atomic_rename_with_retry(temp: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        for delay in [10, 20, 40] {
            match fs::rename(temp, target) {
                Err(err) if matches!(err.raw_os_error(), Some(5 | 32 | 33 | 170)) => {
                    std::thread::sleep(Duration::from_millis(delay));
                }
                result => return result,
            }
        }
    }
    fs::rename(temp, target)
}

fn check_publish_cancelled(
    cancel: Option<&CancellationToken>,
    commit_gate: Option<&RenderCommitGate>,
) -> bool {
    cancel.is_some_and(CancellationToken::is_cancelled)
        || commit_gate.is_some_and(|g| g.state() == RenderCommitOutcome::Cancelled)
}

pub(crate) fn copy_verified_staging_cancellable(
    staging: &Path,
    temp_file: &mut impl Write,
    cancel: Option<&CancellationToken>,
    commit_gate: Option<&RenderCommitGate>,
) -> io::Result<()> {
    let staging_parent = staging
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "staging path has no parent"))?;
    let staging_name = staging
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "staging path has invalid or missing file name",
            )
        })?;
    let mut src = os_core::path_guard::open_workspace_file(staging_parent, staging_name)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
    let meta = src.metadata()?;
    if !meta.is_file() || os_core::path_guard::is_reparse_or_symlink(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "staging source is not a regular file",
        ));
    }
    let mut buf = [0u8; 64 * 1024];
    loop {
        if check_publish_cancelled(cancel, commit_gate) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "render cancelled",
            ));
        }
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if check_publish_cancelled(cancel, commit_gate) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "render cancelled",
            ));
        }
        temp_file.write_all(&buf[..n])?;
    }
    Ok(())
}

/// Prepares a sibling of the target by hard link or cross-volume copy. The staging
/// file survives the atomic replacement until the output directory has been synced.
pub(crate) fn publish_staging_with_hooks(
    root: &Path,
    staging: &Path,
    rel: &str,
    cancel: Option<&CancellationToken>,
    commit_gate: Option<&RenderCommitGate>,
    force_cross_volume: bool,
    copy_fn: impl FnOnce(&Path, &mut File) -> io::Result<()>,
) -> Result<String, String> {
    publish_staging_with_all_hooks(
        root,
        staging,
        rel,
        cancel,
        commit_gate,
        force_cross_volume,
        |src, dst| fs::hard_link(src, dst),
        copy_fn,
        sync_parent_dir,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal fault-injection seam for same-volume, cross-volume, and fsync hooks"
)]
pub(crate) fn publish_staging_with_all_hooks(
    root: &Path,
    staging: &Path,
    rel: &str,
    cancel: Option<&CancellationToken>,
    commit_gate: Option<&RenderCommitGate>,
    force_cross_volume: bool,
    link_fn: impl FnOnce(&Path, &Path) -> io::Result<()>,
    copy_fn: impl FnOnce(&Path, &mut File) -> io::Result<()>,
    mut sync_fn: impl FnMut(&Path) -> io::Result<()>,
) -> Result<String, String> {
    validate_staging(staging, rel)?;
    let fresh = resolve_safe_workspace_path(root, rel).map_err(|e| e.to_string())?;
    let target = fresh.abs_path;
    let parent = target
        .parent()
        .ok_or_else(|| format!("render output has no parent: {}", target.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("cannot create render output directory: {e}"))?;
    let target = os_core::path_guard::assert_within_root(root, rel)
        .map_err(|e| format!("render output escaped workspace root: {e}"))?;
    let journal_path = publish_journal_path(staging);

    if check_publish_cancelled(cancel, commit_gate) {
        return Err("render cancelled".into());
    }

    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid output filename")?;
    let temp_name = format!(".{name}.{}.tmp", os_core::id::next_id("publish"));
    let temp = parent.join(&temp_name);
    let mut intent = PublishIntent {
        version: 2,
        state: PublishState::Staging,
        root_path: fresh.real_root.to_string_lossy().into_owned(),
        output_rel_path: fresh.rel_path,
        staging_path: staging.to_string_lossy().into_owned(),
        temp_path: Some(temp.to_string_lossy().into_owned()),
        artifact_sha256: None,
        target_path: target.to_string_lossy().into_owned(),
        updated_at_ms: os_core::time::now_ms(),
    };

    write_publish_intent_durable(&journal_path, &intent, &mut sync_parent_dir)
        .map_err(|err| format!("cannot persist publish temp path: {err}"))?;

    // Leave the staging name in place across replacement and directory sync.
    let mut owns_temp = false;
    let prepare = || -> io::Result<String> {
        let copy = if force_cross_volume {
            true
        } else {
            match link_fn(staging, &temp) {
                Ok(()) => {
                    owns_temp = true;
                    false
                }
                Err(err)
                    if is_crosses_devices(&err) || err.kind() == io::ErrorKind::Unsupported =>
                {
                    true
                }
                Err(err) => return Err(err),
            }
        };
        if copy {
            let mut file = os_core::path_guard::create_workspace_file(parent, &temp_name)
                .map_err(io::Error::other)?;
            owns_temp = true;
            copy_fn(staging, &mut file)?;
            file.sync_all()?;
        } else {
            fs::OpenOptions::new().write(true).open(&temp)?.sync_all()?;
        }
        artifact_digest(&temp)
    };
    match prepare() {
        Ok(digest) => intent.artifact_sha256 = Some(digest),
        Err(error) => {
            if owns_temp {
                let _ = fs::remove_file(&temp);
            }
            let _ = fs::remove_file(&journal_path);
            return Err(format!("cannot publish render output: {error}"));
        }
    }
    intent.state = PublishState::Replacing;
    intent.updated_at_ms = os_core::time::now_ms();
    if let Err(err) = write_publish_intent_durable(&journal_path, &intent, &mut sync_parent_dir) {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "cannot persist export publish replacing intent: {err}"
        ));
    }

    let replaced = if let Some(gate) = commit_gate {
        let token = cancel.cloned().unwrap_or_default();
        gate.try_commit(&token, || atomic_rename_with_retry(&temp, &target))
    } else if check_publish_cancelled(cancel, commit_gate) {
        Err("render cancelled".into())
    } else {
        atomic_rename_with_retry(&temp, &target).map_err(|e| e.to_string())
    };

    if let Err(error) = replaced {
        let _ = fs::remove_file(&temp);
        let _ = fs::remove_file(&journal_path);
        if check_publish_cancelled(cancel, commit_gate) {
            return Err("render cancelled".into());
        }
        return Err(format!("cannot publish render output: {error}"));
    }

    sync_fn(parent).map_err(|err| format!("cannot sync render output directory: {err}"))?;
    intent.state = PublishState::Synced;
    intent.updated_at_ms = os_core::time::now_ms();
    write_publish_intent_durable(&journal_path, &intent, &mut sync_parent_dir)
        .map_err(|err| format!("cannot persist export publish synced intent: {err}"))?;
    let _ = fs::remove_file(&journal_path);
    let _ = fs::remove_file(staging);
    Ok(target.to_string_lossy().into_owned())
}

pub(super) fn publish_staging(
    root: &Path,
    staging: &Path,
    rel: &str,
    cancel: &CancellationToken,
    commit_gate: Option<&RenderCommitGate>,
) -> Result<String, String> {
    publish_staging_with_hooks(
        root,
        staging,
        rel,
        Some(cancel),
        commit_gate,
        false,
        |src, dst| copy_verified_staging_cancellable(src, dst, Some(cancel), commit_gate),
    )
}

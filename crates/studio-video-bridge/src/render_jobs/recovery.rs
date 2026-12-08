//! Recovery of abandoned exports under the publisher's job and output locks.

use super::*;
use runner::{PublishIntent, PublishState};
use std::{fs, io};

fn error(err: impl std::fmt::Display) -> StudioError {
    StudioError::Message(err.to_string())
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>, StudioError> {
    let Some(meta) = metadata(dir)? else {
        return Ok(Vec::new());
    };
    if !meta.is_dir() || os_core::path_guard::is_reparse_or_symlink(&meta) {
        return Err(StudioError::Validation(format!(
            "unsafe render directory {}",
            dir.display()
        )));
    }
    match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result.map_err(error)?,
    }
    .map(|e| e.map(|e| e.path()).map_err(error))
    .collect()
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>, StudioError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(error(e)),
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, StudioError> {
    let Some(meta) = metadata(path)? else {
        return Ok(None);
    };
    if !meta.is_file() || os_core::path_guard::is_reparse_or_symlink(&meta) {
        return Err(StudioError::Validation(format!(
            "unsafe render metadata {}",
            path.display()
        )));
    }
    serde_json::from_slice(&fs::read(path).map_err(error)?)
        .map(Some)
        .map_err(|e| {
            StudioError::Message(format!("invalid render metadata {}: {e}", path.display()))
        })
}

fn remove_file(path: &Path) -> Result<(), StudioError> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        res => res.map_err(error),
    }
}

fn journal_job(path: &Path) -> Option<&str> {
    path.file_name()?
        .to_str()?
        .strip_suffix(".publish-journal.json")?
        .rsplit_once(".tmp.")
        .map(|(id, _)| id)
}

fn target_for(intent: &PublishIntent) -> Result<PathBuf, StudioError> {
    let target = studio_video::tools::resolve_safe_workspace_path(
        &intent.root_path,
        &intent.output_rel_path,
    )
    .map_err(error)?
    .abs_path;
    if target != Path::new(&intent.target_path) {
        return Err(StudioError::Validation(
            "render journal target changed".into(),
        ));
    }
    Ok(target)
}

impl RenderJobs {
    pub fn reconcile_startup(&self, data_dir: &Path) -> Result<usize, StudioError> {
        self.reconcile_startup_with_sync(data_dir, runner::sync_parent_dir)
    }

    pub(crate) fn reconcile_startup_with_sync(
        &self,
        data_dir: &Path,
        mut sync: impl FnMut(&Path) -> io::Result<()>,
    ) -> Result<usize, StudioError> {
        let data = resolve_canonical_path(resolve_data_dir(data_dir)).map_err(error)?;
        let reservations = data.join("render-reservations");
        let staging = data.join("render-staging");
        let directories = entries(&staging)?;
        let mut count = 0;
        // An output index supplies the output lock key even for legacy reservations.
        for index in ["outputs", "jobs"] {
            for path in entries(&reservations.join(index))? {
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Some(_first) =
                    try_acquire_file_lock(&path.with_extension("lock")).map_err(error)?
                else {
                    continue;
                };
                let Some(meta) = read_json::<PersistedReservation>(&path)? else {
                    continue;
                };
                let dir = Path::new(&meta.staging_dir);
                if dir.parent() != Some(staging.as_path()) || !is_within_normalized(&staging, dir) {
                    return Err(StudioError::Validation(
                        "invalid render reservation staging path".into(),
                    ));
                }
                let job_hash = sha256_hex(meta.job_id.as_bytes());
                let legacy_hash;
                let hash = if index == "outputs" {
                    path.file_stem().and_then(|s| s.to_str())
                } else if let Some(hash) = &meta.output_hash {
                    Some(hash.as_str())
                } else {
                    let journal = entries(dir)?
                        .into_iter()
                        .find(|p| journal_job(p) == Some(meta.job_id.as_str()));
                    legacy_hash = journal
                        .map(|p| read_json::<PublishIntent>(&p))
                        .transpose()?
                        .flatten()
                        .map(|hint| target_for(&hint).map(|target| output_lock_hash(&target)))
                        .transpose()?;
                    legacy_hash.as_deref()
                }
                .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                .ok_or_else(|| {
                    StudioError::Message(format!(
                        "missing output lock identity for {}",
                        path.display()
                    ))
                })?;
                let jobs = reservations.join("jobs").join(format!("{job_hash}.json"));
                let outputs = reservations.join("outputs").join(format!("{hash}.json"));
                let (first, second) = if index == "outputs" {
                    (&outputs, &jobs)
                } else {
                    (&jobs, &outputs)
                };
                if first != &path || meta.output_hash.as_deref().is_some_and(|v| v != hash) {
                    return Err(StudioError::Validation(
                        "render reservation identity mismatch".into(),
                    ));
                }
                let Some(_second) =
                    try_acquire_file_lock(&second.with_extension("lock")).map_err(error)?
                else {
                    continue;
                };
                if let Some(other) = read_json::<PersistedReservation>(second)?
                    && (meta.staging_dir != other.staging_dir
                        || meta.job_id != other.job_id
                        || meta.output_rel_path != other.output_rel_path)
                {
                    return Err(StudioError::Validation(
                        "render reservation indexes disagree".into(),
                    ));
                }
                for journal in entries(dir)? {
                    if is_journal(&journal) {
                        if journal_job(&journal) != Some(&meta.job_id) {
                            return Err(StudioError::Validation(
                                "render journal job reservation mismatch".into(),
                            ));
                        }
                        recover(&journal, hash, &mut sync)?;
                    }
                }
                cleanup_stale_staging_dir(dir)?;
                remove_file(&outputs)?;
                remove_file(&jobs)?;
                count += 1;
            }
        }
        for dir in directories {
            if !metadata(&dir)?
                .is_some_and(|m| m.is_dir() && !os_core::path_guard::is_reparse_or_symlink(&m))
            {
                continue;
            }
            for path in entries(&dir)? {
                if !is_journal(&path) {
                    continue;
                }
                let job = journal_job(&path).ok_or_else(|| {
                    StudioError::Validation("cannot identify orphan render job".into())
                })?;
                let job_lock = reservations
                    .join("jobs")
                    .join(format!("{}.lock", sha256_hex(job.as_bytes())));
                let Some(_job) = try_acquire_file_lock(&job_lock).map_err(error)? else {
                    continue;
                };
                let Some(hint) = read_json::<PublishIntent>(&path)? else {
                    continue;
                };
                let hash = output_lock_hash(&target_for(&hint)?);
                let output = reservations.join("outputs").join(format!("{hash}.lock"));
                let Some(_output) = try_acquire_file_lock(&output).map_err(error)? else {
                    continue;
                };
                // The discovery read only selected the lock. Re-read the intent under both.
                recover(&path, &hash, &mut sync)?;
                let _ = fs::remove_dir(&dir);
                count += 1;
            }
        }
        Ok(count)
    }
}

fn is_journal(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.ends_with(".publish-journal.json"))
}

fn recover(
    path: &Path,
    output_hash: &str,
    sync: &mut impl FnMut(&Path) -> io::Result<()>,
) -> Result<(), StudioError> {
    let Some(mut intent) = read_json::<PublishIntent>(path)? else {
        return Ok(());
    };
    if !matches!(intent.version, 1 | 2) {
        return Err(StudioError::Validation(format!(
            "unknown render journal version {}",
            intent.version
        )));
    }
    let target = target_for(&intent)?;
    let parent = target
        .parent()
        .ok_or_else(|| StudioError::Validation("missing output directory".into()))?;
    let stage = PathBuf::from(&intent.staging_path);
    if runner::publish_journal_path(&stage) != path || output_lock_hash(&target) != output_hash {
        return Err(StudioError::Validation(
            "render publish journal lock identity mismatch".into(),
        ));
    }
    let temp = intent.temp_path.as_ref().map(PathBuf::from);
    if let Some(t) = &temp
        && (t.parent() != Some(parent)
            || t == &target
            || !t
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with('.') && s.ends_with(".tmp")))
    {
        return Err(StudioError::Validation(
            "invalid render publish temp path".into(),
        ));
    }
    if intent.state == PublishState::Replacing {
        // Legacy journals can be upgraded only from a surviving prepared artifact.
        if intent.artifact_sha256.is_none() && intent.version == 1 {
            let source = temp.as_deref().filter(|p| p.is_file()).unwrap_or(&stage);
            intent.artifact_sha256 = Some(runner::artifact_digest(source).map_err(error)?);
            runner::write_publish_intent_durable(path, &intent, &mut runner::sync_parent_dir)
                .map_err(error)?;
        }
        let digest = intent
            .artifact_sha256
            .as_deref()
            .ok_or_else(|| StudioError::Message("missing render artifact digest".into()))?;
        let matches = |p: &Path| -> Result<bool, StudioError> {
            if metadata(p)?.is_none() {
                return Ok(false);
            }
            Ok(runner::artifact_digest(p).map_err(error)? == digest)
        };
        if !matches(&target)? {
            let source = if let Some(tmp) = &temp
                && matches(tmp)?
            {
                tmp
            } else if matches(&stage)? {
                &stage
            } else {
                return Err(StudioError::Message(format!(
                    "cannot recover verified render artifact for {}",
                    target.display()
                )));
            };
            fs::create_dir_all(parent).map_err(error)?;
            let (tmp, mut file) =
                runner::create_exclusive_temp_file(parent, "recover").map_err(error)?;
            let replaced = (|| {
                runner::copy_verified_staging_cancellable(source, &mut file, None, None)?;
                file.sync_all()?;
                drop(file);
                if runner::artifact_digest(&tmp)? != digest {
                    return Err(io::Error::other("render recovery source changed"));
                }
                runner::atomic_rename_with_retry(&tmp, &target)
            })();
            let _ = fs::remove_file(&tmp);
            replaced.map_err(error)?;
        }
        if !matches(&target)? {
            return Err(StudioError::Message(
                "recovered render digest mismatch".into(),
            ));
        }
        sync(parent).map_err(error)?;
        intent.state = PublishState::Synced;
        intent.updated_at_ms = now_ms();
        runner::write_publish_intent_durable(path, &intent, &mut runner::sync_parent_dir)
            .map_err(error)?;
    }
    if let Some(tmp) = temp {
        remove_file(&tmp)?;
    }
    remove_file(&stage)?;
    remove_file(path)
}

fn cleanup_stale_staging_dir(dir: &Path) -> Result<(), StudioError> {
    for path in entries(dir)? {
        if metadata(&path)?
            .is_some_and(|m| m.is_file() && !os_core::path_guard::is_reparse_or_symlink(&m))
        {
            remove_file(&path)?;
        }
    }
    match fs::remove_dir(dir) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        result => result.map_err(error),
    }
}

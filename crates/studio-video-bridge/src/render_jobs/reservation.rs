//! Cross-process job and output reservations.

use super::*;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct PersistedReservation {
    pub(super) job_id: String,
    #[serde(default)]
    pub(super) output_hash: Option<String>,
    pub(super) output_rel_path: String,
    pub(super) staging_dir: String,
    pub(super) created_at_ms: u64,
}

pub(super) struct ReservationGuard {
    armed: bool,
    job_staging_dir: PathBuf,
    output_lock: Option<HostFileLock>,
    job_lock: Option<HostFileLock>,
    output_meta_path: PathBuf,
    job_meta_path: PathBuf,
}

impl ReservationGuard {
    pub(super) fn acquire(
        canonical_data_dir: &Path,
        job_id: &str,
        output_key: &Path,
        output_rel_path: &str,
        job_staging_dir: &Path,
    ) -> Result<Self, StudioError> {
        let reservations_root = canonical_data_dir.join("render-reservations");
        let jobs_dir = reservations_root.join("jobs");
        let outputs_dir = reservations_root.join("outputs");
        for dir in [&reservations_root, &jobs_dir, &outputs_dir] {
            std::fs::create_dir_all(dir).map_err(|err| {
                StudioError::Message(format!(
                    "cannot create render reservations dir {}: {err}",
                    dir.display()
                ))
            })?;
            let meta = std::fs::symlink_metadata(dir).map_err(|err| {
                StudioError::Message(format!(
                    "stat render reservations dir {}: {err}",
                    dir.display()
                ))
            })?;
            if os_core::path_guard::is_reparse_or_symlink(&meta) || !meta.is_dir() {
                return Err(StudioError::Validation(format!(
                    "render reservations directory is unsafe: {}",
                    dir.display()
                )));
            }
        }

        let output_hash = output_lock_hash(output_key);
        let output_lock_path = outputs_dir.join(format!("{output_hash}.lock"));
        let output_meta_path = outputs_dir.join(format!("{output_hash}.json"));
        let output_lock = try_acquire_file_lock(&output_lock_path)
            .map_err(|err| {
                StudioError::Message(format!(
                    "failed acquiring output reservation lock {}: {err}",
                    output_lock_path.display()
                ))
            })?
            .ok_or_else(|| {
                StudioError::Validation(format!(
                    "concurrent render already queued or running for output path {output_rel_path}"
                ))
            })?;

        let job_hash = sha256_hex(job_id.as_bytes());
        let job_lock_path = jobs_dir.join(format!("{job_hash}.lock"));
        let job_meta_path = jobs_dir.join(format!("{job_hash}.json"));
        let job_lock = try_acquire_file_lock(&job_lock_path)
            .map_err(|err| {
                StudioError::Message(format!(
                    "failed acquiring job reservation lock {}: {err}",
                    job_lock_path.display()
                ))
            })?
            .ok_or_else(|| StudioError::Validation(format!("duplicate render job_id: {job_id}")))?;

        if output_meta_path
            .try_exists()
            .map_err(|e| StudioError::Message(e.to_string()))?
            || job_meta_path
                .try_exists()
                .map_err(|e| StudioError::Message(e.to_string()))?
        {
            return Err(StudioError::Message(
                "pending render reservation requires reconciliation".into(),
            ));
        }
        let mut guard = Self {
            armed: true,
            job_staging_dir: job_staging_dir.to_path_buf(),
            output_lock: Some(output_lock),
            job_lock: Some(job_lock),
            output_meta_path,
            job_meta_path,
        };

        let meta = PersistedReservation {
            job_id: job_id.to_owned(),
            output_hash: Some(output_hash),
            output_rel_path: output_rel_path.to_owned(),
            staging_dir: job_staging_dir.to_string_lossy().into_owned(),
            created_at_ms: u64::try_from(now_ms()).unwrap_or_default(),
        };
        let bytes = serde_json::to_vec(&meta)
            .map_err(|err| StudioError::Message(format!("serialize reservation: {err}")))?;
        std::fs::write(&guard.output_meta_path, &bytes).map_err(|err| {
            StudioError::Message(format!(
                "write output reservation {}: {err}",
                guard.output_meta_path.display()
            ))
        })?;
        std::fs::write(&guard.job_meta_path, &bytes).map_err(|err| {
            StudioError::Message(format!(
                "write job reservation {}: {err}",
                guard.job_meta_path.display()
            ))
        })?;
        guard.armed = true;
        Ok(guard)
    }

    pub(super) fn disarm_into_task(
        mut self,
        staging_output_path: Option<PathBuf>,
    ) -> TaskReservation {
        self.armed = false;
        TaskReservation {
            output_lock: self.output_lock.take(),
            job_lock: self.job_lock.take(),
            output_meta_path: std::mem::take(&mut self.output_meta_path),
            job_meta_path: std::mem::take(&mut self.job_meta_path),
            staging_output_path,
        }
    }
}

impl Drop for ReservationGuard {
    fn drop(&mut self) {
        if self.armed {
            // Mutate/clear reservation metadata strictly while holding the advisory OS locks,
            // and keep `.lock` files persistent on disk for Unix inode continuity.
            let _ = std::fs::remove_file(&self.output_meta_path);
            let _ = std::fs::remove_file(&self.job_meta_path);
            let _ = self.output_lock.take();
            let _ = self.job_lock.take();
            let _ = std::fs::remove_dir(&self.job_staging_dir);
        }
    }
}

#[derive(Debug)]
pub(crate) struct TaskReservation {
    output_lock: Option<HostFileLock>,
    job_lock: Option<HostFileLock>,
    output_meta_path: PathBuf,
    job_meta_path: PathBuf,
    staging_output_path: Option<PathBuf>,
}

impl Drop for TaskReservation {
    fn drop(&mut self) {
        // Clear reservation metadata strictly while holding the advisory OS locks, and
        // only after any publish state transitions have completed or been safely aborted.
        let pending_publish = self
            .staging_output_path
            .as_deref()
            .is_some_and(has_incomplete_publish_journal);
        if !pending_publish {
            if let Some(parent) = self.staging_output_path.as_deref().and_then(Path::parent) {
                let _ = std::fs::remove_dir(parent);
            }
            let _ = std::fs::remove_file(&self.output_meta_path);
            let _ = std::fs::remove_file(&self.job_meta_path);
        }
        let _ = self.output_lock.take();
        let _ = self.job_lock.take();
    }
}

pub(super) fn has_incomplete_publish_journal(staging: &Path) -> bool {
    let journal_path = runner::publish_journal_path(staging);
    let bytes = match std::fs::read(&journal_path) {
        Ok(bytes) => bytes,
        Err(err) => return err.kind() != std::io::ErrorKind::NotFound,
    };
    let Ok(intent) = serde_json::from_slice::<runner::PublishIntent>(&bytes) else {
        return true;
    };
    intent.state != runner::PublishState::Synced
}

pub(super) fn ensure_private_staging_dir(
    render_staging_root: &Path,
    job_staging_dir: &Path,
) -> Result<(), StudioError> {
    std::fs::create_dir_all(render_staging_root).map_err(|err| {
        StudioError::Message(format!(
            "cannot create render staging root {}: {err}",
            render_staging_root.display()
        ))
    })?;
    let root_meta = std::fs::symlink_metadata(render_staging_root).map_err(|err| {
        StudioError::Message(format!(
            "stat render staging root {}: {err}",
            render_staging_root.display()
        ))
    })?;
    if os_core::path_guard::is_reparse_or_symlink(&root_meta) || !root_meta.is_dir() {
        return Err(StudioError::Validation(format!(
            "render staging root is unsafe or not a directory: {}",
            render_staging_root.display()
        )));
    }
    std::fs::create_dir(job_staging_dir).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            StudioError::Validation(format!(
                "per-job render staging directory already exists: {}",
                job_staging_dir.display()
            ))
        } else {
            StudioError::Message(format!(
                "cannot create per-job render staging directory {}: {err}",
                job_staging_dir.display()
            ))
        }
    })
}

pub(super) fn output_lock_hash(path: &Path) -> String {
    let key = path.to_string_lossy();
    #[cfg(any(windows, target_os = "macos"))]
    let key = key.to_lowercase();
    sha256_hex(key.as_bytes())
}

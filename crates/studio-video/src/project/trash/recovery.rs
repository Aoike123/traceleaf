//! Reconcile the payload and both indexes under the workspace and index locks.

use super::*;
use TrashJournalState::*;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Destination {
    Absent,
    Existing(u64, u64),
    Link(PathBuf),
}

impl Destination {
    pub(super) fn at(path: &Path) -> Result<Self, TrashError> {
        if fs::symlink_metadata(path).is_ok_and(|m| is_link(&m)) {
            return Ok(Self::Link(fs::read_link(path)?));
        }
        Ok(match file_identity(path)? {
            Some((vol, id)) => Self::Existing(vol, id),
            None => Self::Absent,
        })
    }
}

impl ManagedTrashStore {
    pub(super) fn require_intact(
        &self,
        path: &Path,
        journal: &TrashJournal,
    ) -> Result<(), TrashError> {
        if !Self::verify_candidate_copy(path, journal)? {
            return Err(TrashError::CorruptLedger(format!(
                "payload verification failed: {}",
                path.display()
            )));
        }
        Ok(())
    }

    pub(super) fn record_move(
        &self,
        journal: &mut DiskJournal,
        outcome: Result<(CrossVolumeOutcome, Option<TrashError>), TrashError>,
    ) -> Result<(), TrashError> {
        let (outcome, cause) = outcome?;
        let published = match outcome {
            CrossVolumeOutcome::Published => return Ok(()),
            CrossVolumeOutcome::PublishedPendingSync => true,
            CrossVolumeOutcome::PrePublishFailed | CrossVolumeOutcome::OriginalStaged { .. } => {
                false
            }
        };
        journal.intent.state = match (journal.intent.state == PendingRestore, published) {
            (true, true) => RestorePublishedPendingSync,
            (true, false) => RestorePrePublishFailed,
            (false, true) => PublishedPendingSync,
            (false, false) => PrePublishFailed,
        };
        self.write_journal_unlocked(journal)?;
        Err(cause.unwrap_or_else(|| TrashError::Conflict("payload move requires recovery".into())))
    }

    pub(super) fn recover_journal_locked(&self) -> Result<(), TrashError> {
        self.check_storage()?;
        let disk: DiskJournal = match read_json(&self.journal_path()) {
            Err(StoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        let j = &disk.intent;
        if j.version != 1
            || j.workspace_id != self.workspace_id
            || j.entry.workspace_id != self.workspace_id
            || !is_valid_trash_id(&j.entry.id)
        {
            return Err(TrashError::CorruptLedger(
                "invalid trash journal identity".into(),
            ));
        }
        let rel = normalize_rel_posix(&j.entry.relative_path)?;
        let (parent, source) = self.resolve_restore_destination(&rel)?;
        let payload = self.payload_dir().join(&j.entry.id);
        let restore = matches!(
            j.state,
            PendingRestore | Restored | RestorePublishedPendingSync | RestorePrePublishFailed
        );
        let stage = if restore {
            self.state_dir
                .join(format!(".trash-restore-stage-{}.tmp", j.entry.id))
        } else {
            parent.join(format!(".trash-stage-{}.tmp", j.entry.id))
        }
        .join("original");
        let same = crate::tools::path_guard::same;
        if j.target_payload_path
            .as_ref()
            .is_some_and(|p| !same(p, &payload))
            || j.source_staging_path
                .as_ref()
                .is_some_and(|p| !same(p, &stage))
        {
            return Err(TrashError::CorruptLedger(
                "unexpected journal payload or staging path".into(),
            ));
        }
        no_symlinks(&payload)?;
        no_symlinks(&stage)?;
        let stage_exists = exists(&stage)?;
        let before = disk.previous_cursor.as_ref();
        let cursor = self.read_deletion_cursor_unlocked()?;
        // A restore never advances the deletion history.
        if restore && before.is_some_and(|prev| prev != &cursor) {
            return Err(TrashError::CorruptLedger("restore cursor changed".into()));
        }
        // Older Moved journals can describe an index install whose payload rollback
        // already succeeded. Finish rolling back only while the cursor is still uncommitted.
        let state = if j.state == Moved
            && !exists(&payload)?
            && cursor.transaction.as_deref() != Some(&j.entry.id)
            && before.is_none_or(|prev| prev == &cursor)
            && (Self::verify_candidate_copy(&source, j)? || Self::verify_candidate_copy(&stage, j)?)
        {
            self.remove_ledger_entry_if_present(&j.entry.id)?;
            PendingTrash
        } else {
            j.state
        };
        match state {
            PendingTrash | PrePublishFailed => {
                if before.is_some_and(|prev| prev != &cursor)
                    || cursor.transaction.as_deref() == Some(&j.entry.id)
                {
                    return Err(TrashError::CorruptLedger("rollback cursor mismatch".into()));
                }
                self.verify_entry(j, false)?;
                if stage_exists {
                    self.require_intact(&stage, j)?;
                    restore_exclusive(&stage, &source)?;
                } else if !exists(&source)? {
                    self.require_intact(&payload, j)?;
                    restore_exclusive(&payload, &source)?;
                }
                self.require_intact(&source, j)?;
                if exists(&payload)? {
                    if before.is_some() {
                        self.require_intact(&payload, j)?;
                    }
                    remove_payload(&payload, j.entry.is_dir)?;
                }
                self.verify_entry(j, false)?;
                if exists(&payload)? || self.read_deletion_cursor_unlocked()? != cursor {
                    return Err(TrashError::Conflict("incomplete trash rollback".into()));
                }
            }
            PublishedPendingSync | Moved | Committed => {
                self.require_intact(&payload, j)?;
                if exists(&source)? {
                    return Err(TrashError::Conflict(format!(
                        "source occupied during trash commit: {rel}"
                    )));
                }
                sync_parent(&payload)?;
                if parent.try_exists()? {
                    sync_dir(&parent)?;
                }
                let expected = match before {
                    Some(prev) => {
                        Self::advance_cursor(prev.clone(), &j.entry.id, std::slice::from_ref(&rel))?
                    }
                    None => self.next_deletion_cursor(&j.entry.id, std::slice::from_ref(&rel))?,
                };
                if cursor != expected && before.is_some_and(|prev| prev != &cursor) {
                    return Err(TrashError::CorruptLedger(
                        "unexpected deletion cursor".into(),
                    ));
                }
                let mut ledger = self.read_ledger_unlocked()?;
                if !ledger.items.iter().any(|e| e.id == j.entry.id) {
                    ledger.items.push(j.entry.clone());
                    self.write_ledger_unlocked(&ledger)?;
                }
                self.verify_entry(j, true)?;
                if cursor != expected {
                    atomic_write_json(&self.deletion_cursor_path(), &expected)?;
                }
                if self.read_deletion_cursor_unlocked()? != expected
                    || expected.deleted_paths != [rel]
                {
                    return Err(TrashError::CorruptLedger(
                        "unverified deletion cursor".into(),
                    ));
                }
                sync_dir(&self.state_dir)?;
            }
            PendingRestore | RestorePrePublishFailed | RestorePublishedPendingSync | Restored => {
                // PendingRestore also covers older journals written before the move was attempted.
                let rollback = j.state == RestorePrePublishFailed
                    || (j.state == PendingRestore
                        && (exists(&payload)?
                            || (exists(&source)? && !Self::verify_candidate_copy(&source, j)?)));
                if rollback {
                    if let Some(expected) = &disk.restore_destination
                        && &Destination::at(&source)? != expected
                    {
                        return Err(TrashError::Conflict(
                            "restore destination changed during rollback".into(),
                        ));
                    }
                    self.verify_entry(j, true)?;
                    if stage_exists {
                        self.require_intact(&stage, j)?;
                        restore_exclusive(&stage, &payload)?;
                    }
                    self.require_intact(&payload, j)?;
                } else {
                    if !exists(&source)? && stage_exists && j.state == PendingRestore {
                        self.require_intact(&stage, j)?;
                        restore_exclusive(&stage, &source)?;
                    }
                    self.require_intact(&source, j)?;
                    Self::sync_restored_payload(&source, &parent, j.entry.is_dir)?;
                    self.remove_ledger_entry_if_present(&j.entry.id)?;
                    self.verify_entry(j, false)?;
                    if exists(&payload)? {
                        self.require_intact(&payload, j)?;
                        remove_payload(&payload, j.entry.is_dir)?;
                    }
                    if exists(&payload)? {
                        return Err(TrashError::Conflict("restore payload remains".into()));
                    }
                }
                if self.read_deletion_cursor_unlocked()? != cursor {
                    return Err(TrashError::CorruptLedger(
                        "unverified restore cursor".into(),
                    ));
                }
            }
        }
        if exists(&stage)? {
            let final_path = if restore { &source } else { &payload };
            self.require_intact(&stage, j)?;
            // Older directory journals only recorded size. Verify both trees before discarding either.
            if Self::payload_digest(&stage)? != Self::payload_digest(final_path)? {
                return Err(TrashError::CorruptLedger(
                    "staged original differs from final payload".into(),
                ));
            }
            let retired = stage.with_file_name("committed");
            rename_exclusive(&stage, &retired)?;
            sync_parent(&retired)?;
        }
        let retired = stage.with_file_name("committed");
        if exists(&retired)? {
            // A prior cleanup may have removed only part of this tree. The rename above
            // records the verified commit boundary, so recursive deletion can be retried.
            let original_id = j
                .source_identity
                .as_ref()
                .and_then(|i| i.volume_serial.zip(i.file_index));
            let final_path = if restore { &source } else { &payload };
            if j.source_staging_path.is_none()
                || !matches!(
                    j.state,
                    Moved
                        | PublishedPendingSync
                        | Committed
                        | Restored
                        | RestorePublishedPendingSync
                        | PendingRestore
                )
                || match original_id {
                    Some(id) => file_identity(&retired)? != Some(id),
                    None => Self::payload_digest(&retired)? != Self::payload_digest(final_path)?,
                }
            {
                return Err(TrashError::Conflict(
                    "unexpected retired trash payload".into(),
                ));
            }
            no_symlinks(&retired)?;
            remove_payload(&retired, j.entry.is_dir)?;
        }
        let staging_dir = stage.parent().expect("original in staging");
        if staging_dir.try_exists()? {
            fs::remove_dir(staging_dir)?;
            sync_parent(staging_dir)?;
        }
        if parent.try_exists()? {
            sync_dir(&parent)?;
        }
        if self.payload_dir().try_exists()? {
            sync_dir(&self.payload_dir())?;
        }
        sync_dir(&self.state_dir)?;
        self.remove_journal_unlocked()?;
        self.cleanup_stale_staging_dirs_unlocked();
        Ok(())
    }

    fn verify_entry(&self, j: &TrashJournal, indexed: bool) -> Result<(), TrashError> {
        let ledger = self.read_ledger_unlocked()?;
        let mut matches = ledger.items.iter().filter(|e| e.id == j.entry.id);
        if matches.next() != indexed.then_some(&j.entry) || matches.next().is_some() {
            return Err(TrashError::CorruptLedger(
                "unverified trash index entry".into(),
            ));
        }
        Ok(())
    }
}

fn exists(path: &Path) -> Result<bool, TrashError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

fn sync_parent(path: &Path) -> Result<(), TrashError> {
    let parent = path
        .parent()
        .ok_or_else(|| TrashError::UnsafePath(path.display().to_string()))?;
    Ok(sync_dir(parent)?)
}

fn restore_exclusive(from: &Path, dest: &Path) -> Result<(), TrashError> {
    check_destination(dest, false)?;
    let parent = dest
        .parent()
        .ok_or_else(|| TrashError::UnsafePath(dest.display().to_string()))?;
    no_symlinks(parent)?;
    fs::create_dir_all(parent)?;
    recover_move(from, dest)
}

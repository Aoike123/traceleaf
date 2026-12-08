use super::*;

impl ManagedTrashStore {
    /// Restores a soft-deleted entry back into `project_root` if the destination is unoccupied.
    pub fn restore(&self, id: &str) -> Result<TrashEntry, TrashError> {
        self.restore_with_overwrite(id, false)
    }

    /// With explicit overwrite, replace the destination directory entry by rename.
    pub fn restore_with_overwrite(
        &self,
        id: &str,
        overwrite: bool,
    ) -> Result<TrashEntry, TrashError> {
        self.restore_with_overwrite_using(id, overwrite, |_| Ok(()))
    }

    pub(in crate::project) fn restore_with_overwrite_using(
        &self,
        id: &str,
        overwrite: bool,
        after_payload_move: impl FnOnce(&Path) -> Result<(), TrashError>,
    ) -> Result<TrashEntry, TrashError> {
        let _roots = self.external_storage()?;
        if !is_valid_trash_id(id) {
            return Err(TrashError::InvalidTrashId(id.to_string()));
        }
        let _workspace = crate::project::workspace_write_lock(&self.project_root)?;
        let _ledger_guard = self.locks.lock(&self.trash_meta_path())?;
        let _cursor_guard = self.locks.lock(&self.deletion_cursor_path())?;
        if self.journal_path().try_exists()? {
            self.recover_journal_locked()?;
        }
        let ledger = self.read_ledger_unlocked()?;
        let pos = ledger
            .items
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| TrashError::NotFound(id.to_string()))?;
        let entry = ledger.items[pos].clone();

        let rel = normalize_rel_posix(&entry.relative_path)?;
        let (parent, dest) = self.resolve_restore_destination(&rel)?;
        check_destination(&dest, overwrite)?;

        let payload_src = self.payload_dir().join(&entry.id);
        no_symlinks(&payload_src).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
        let payload_meta = match fs::symlink_metadata(&payload_src) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(TrashError::NotFound(format!(
                    "missing trash payload for `{id}`"
                )));
            }
            Err(e) => return Err(TrashError::Io(e)),
        };
        if is_link(&payload_meta) {
            return Err(TrashError::UnsafePath(format!(
                "refusing to restore symlink payload `{id}`"
            )));
        }
        no_symlinks(&parent)?;
        fs::create_dir_all(&parent)?;

        let payload_size = compute_size(&payload_src, &payload_meta)?;
        let payload_identity =
            Self::capture_source_identity(&payload_src, payload_meta.is_dir(), payload_size)?;
        let restore_staging_path = self
            .state_dir
            .join(format!(".trash-restore-stage-{id}.tmp"))
            .join("original");

        // Phase 1: persist pending_restore intent before moving payload.
        let intent = TrashJournal {
            version: 1,
            workspace_id: self.workspace_id.clone(),
            state: TrashJournalState::PendingRestore,
            entry: entry.clone(),
            source_staging_path: Some(restore_staging_path.clone()),
            target_payload_path: Some(payload_src.clone()),
            source_identity: Some(payload_identity),
        };
        let cursor = self.read_deletion_cursor_unlocked()?;
        let mut journal = DiskJournal {
            intent,
            previous_cursor: Some(cursor),
            restore_destination: Some(recovery::Destination::at(&dest)?),
        };
        self.write_journal_unlocked(&journal)?;

        let outcome = move_with_fallback_staged_outcome(
            &payload_src,
            &dest,
            overwrite,
            Some(&restore_staging_path),
        );
        self.record_move(&mut journal, outcome)?;
        self.require_intact(&dest, &journal.intent)?;
        Self::sync_restored_payload(&dest, &parent, entry.is_dir)?;
        journal.intent.state = TrashJournalState::Restored;
        self.write_journal_unlocked(&journal)?;
        after_payload_move(&dest)?;
        self.recover_journal_locked()?;
        Ok(entry)
    }
}

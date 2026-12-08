use super::*;

impl ManagedTrashStore {
    /// Soft-deletes a project file or directory by moving (or copying + unlinking
    /// across volumes) into external `data_dir`, recording it in `trash-meta.json`,
    /// and advancing `deletions.json`.
    pub fn soft_delete(&self, rel_path: &str, actor: &str) -> Result<TrashEntry, TrashError> {
        self.soft_delete_using(rel_path, actor, |staged, target| fs::rename(staged, target))
    }

    pub(super) fn soft_delete_using(
        &self,
        rel_path: &str,
        actor: &str,
        install: impl Fn(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<TrashEntry, TrashError> {
        self.soft_delete_with_move_hook(rel_path, actor, install, |src, dst, stg| {
            move_with_fallback_staged_outcome(src, dst, false, Some(stg))
        })
    }

    #[cfg(test)]
    pub(super) fn soft_delete_cross_volume_with_publish_hook<F>(
        &self,
        rel_path: &str,
        actor: &str,
        publish_fn: F,
    ) -> Result<TrashEntry, TrashError>
    where
        F: FnOnce(&Path, &Path, bool) -> Result<(), TrashError>,
    {
        self.soft_delete_with_move_hook(
            rel_path,
            actor,
            |staged, target| fs::rename(staged, target),
            |src, dst, stg| {
                payload::copy_across_volumes_with_publish_hook(
                    src,
                    dst,
                    false,
                    Some(stg),
                    publish_fn,
                )
            },
        )
    }

    pub(super) fn soft_delete_with_move_hook<M>(
        &self,
        rel_path: &str,
        actor: &str,
        install: impl Fn(&Path, &Path) -> std::io::Result<()>,
        move_fn: M,
    ) -> Result<TrashEntry, TrashError>
    where
        M: FnOnce(
            &Path,
            &Path,
            &Path,
        ) -> Result<(CrossVolumeOutcome, Option<TrashError>), TrashError>,
    {
        let _roots = self.external_storage()?;
        let _workspace = crate::project::workspace_write_lock(&self.project_root)?;
        let _ledger_guard = self.locks.lock(&self.trash_meta_path())?;
        let _cursor_guard = self.locks.lock(&self.deletion_cursor_path())?;
        if self.journal_path().try_exists()? {
            self.recover_journal_locked()?;
        }

        let rel = normalize_rel_posix(rel_path)?;
        let source = resolve_safe_workspace_path(&self.project_root, &rel)
            .map_err(|e| Self::map_workspace_path_err(&rel, e))?
            .abs_path;
        let meta = match source.symlink_metadata() {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(TrashError::NotFound(rel));
            }
            Err(err) => return Err(TrashError::Io(err)),
        };
        if is_link(&meta) {
            return Err(TrashError::UnsafePath(format!(
                "refusing to trash symlink `{rel}`"
            )));
        }

        let is_dir = meta.is_dir();
        let size_bytes = compute_size(&source, &meta)?;
        let source_identity = Self::capture_source_identity(&source, is_dir, size_bytes)?;
        let name = Path::new(&rel)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| rel.clone());
        let id = next_trash_id();

        let ledger = self.read_ledger_unlocked()?;
        let before = self.read_deletion_cursor_unlocked()?;
        let cursor = Self::advance_cursor(before.clone(), &id, std::slice::from_ref(&rel))?;
        let payload_root = self.payload_dir();
        fs::create_dir_all(&payload_root)?;
        let payload_dst = payload_root.join(&id);
        let src_parent = source
            .parent()
            .ok_or_else(|| TrashError::UnsafePath(rel.clone()))?;
        let source_staging_path = src_parent
            .join(format!(".trash-stage-{id}.tmp"))
            .join("original");

        let entry = TrashEntry {
            id: id.clone(),
            workspace_id: self.workspace_id.clone(),
            relative_path: rel.clone(),
            name,
            is_dir,
            size_bytes,
            actor: if actor.trim().is_empty() {
                "system".to_string()
            } else {
                actor.trim().to_string()
            },
            deleted_at_ms: now_ms(),
        };

        // Phase 1: pending_trash journal with staging, payload, and source identity before moving.
        let intent = TrashJournal {
            version: 1,
            workspace_id: self.workspace_id.clone(),
            state: TrashJournalState::PendingTrash,
            entry: entry.clone(),
            source_staging_path: Some(source_staging_path.clone()),
            target_payload_path: Some(payload_dst.clone()),
            source_identity: Some(source_identity),
        };
        let mut journal = DiskJournal {
            intent,
            previous_cursor: Some(before.clone()),
            restore_destination: None,
        };
        self.write_journal_unlocked(&journal)?;
        self.record_move(
            &mut journal,
            move_fn(&source, &payload_dst, &source_staging_path),
        )?;
        self.require_intact(&payload_dst, &journal.intent)?;
        journal.intent.state = TrashJournalState::Moved;
        self.write_journal_unlocked(&journal)?;

        let mut next_ledger = ledger.clone();
        next_ledger.items.push(entry.clone());
        let stage = StagingDir::new(&self.state_dir)?;
        atomic_write_json(&stage.path.join(TRASH_META_FILE), &next_ledger)?;
        atomic_write_json(&stage.path.join(DELETION_CURSOR_FILE), &cursor)?;
        self.check_storage()?;
        let install_res = install_index(&stage, &self.trash_meta_path(), &install, || {
            install_index(&stage, &self.deletion_cursor_path(), &install, || Ok(()))
        });
        if let Err(err) = install_res {
            // Roll back the payload only after observing both previous indexes.
            // An ambiguous index install leaves Moved for idempotent roll-forward.
            if self.read_ledger_unlocked()? == ledger
                && self.read_deletion_cursor_unlocked()? == before
            {
                journal.intent.state = TrashJournalState::PendingTrash;
                self.write_journal_unlocked(&journal)?;
                self.recover_journal_locked()?;
            }
            return Err(err);
        }
        sync_dir(&self.state_dir)?;
        journal.intent.state = TrashJournalState::Committed;
        self.write_journal_unlocked(&journal)?;
        self.recover_journal_locked()?;
        Ok(entry)
    }
}

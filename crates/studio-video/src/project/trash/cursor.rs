//! Bounded, monotonic deletion history stored alongside the external trash ledger.

use super::{
    DELETION_HISTORY_LIMIT, DeletionCursor, DeletionCursorSince, DeletionRecord, ManagedTrashStore,
    TrashError,
};
use crate::project::store::read_json_or_default;
use std::collections::HashSet;

impl ManagedTrashStore {
    /// Reads the current monotonic deletion cursor (`deletions.json`).
    pub fn read_deletion_cursor(&self) -> Result<DeletionCursor, TrashError> {
        if self.journal_path().try_exists()? {
            self.recover_pending_journal()?;
        }
        let guard = self.locks.lock_shared(&self.deletion_cursor_path())?;
        if self.journal_path().try_exists()? {
            drop(guard);
            self.recover_pending_journal()?;
            let _guard = self.locks.lock_shared(&self.deletion_cursor_path())?;
            return self.read_deletion_cursor_unlocked();
        }
        self.read_deletion_cursor_unlocked()
    }

    pub(super) fn read_deletion_cursor_unlocked(&self) -> Result<DeletionCursor, TrashError> {
        self.check_storage()?;
        let path = self.deletion_cursor_path();
        let cursor: DeletionCursor = read_json_or_default(&path)?;
        if cursor.deletion_epoch == 0 && !cursor.deleted_paths.is_empty() {
            return Err(TrashError::CorruptLedger(
                "deletion cursor has paths with epoch 0".to_string(),
            ));
        }
        Ok(cursor)
    }

    /// Returns paths deleted after `before_epoch`, marking `history_incomplete`
    /// if the bounded history window (`64` epochs) has been exceeded.
    pub fn read_deletion_cursor_since(
        &self,
        before_epoch: u64,
    ) -> Result<DeletionCursorSince, TrashError> {
        let cursor = self.read_deletion_cursor()?;
        if before_epoch >= cursor.deletion_epoch {
            return Ok(DeletionCursorSince {
                deletion_epoch: cursor.deletion_epoch,
                deleted_paths: Vec::new(),
                transaction: cursor.transaction,
                history_incomplete: false,
            });
        }
        let rows: Vec<DeletionRecord> = if cursor.history.is_empty() {
            vec![DeletionRecord {
                deletion_epoch: cursor.deletion_epoch,
                deleted_paths: cursor.deleted_paths.clone(),
            }]
        } else {
            cursor.history.clone()
        };
        let mut seen = HashSet::new();
        let mut deleted_paths = Vec::new();
        for row in rows.iter().filter(|r| r.deletion_epoch > before_epoch) {
            for p in &row.deleted_paths {
                if seen.insert(p.clone()) {
                    deleted_paths.push(p.clone());
                }
            }
        }
        let oldest_epoch = rows.first().map(|r| r.deletion_epoch).unwrap_or(0);
        let history_incomplete = before_epoch + 1 < oldest_epoch;
        Ok(DeletionCursorSince {
            deletion_epoch: cursor.deletion_epoch,
            deleted_paths,
            transaction: cursor.transaction,
            history_incomplete,
        })
    }

    pub(super) fn next_deletion_cursor(
        &self,
        transaction: &str,
        deleted_paths: &[String],
    ) -> Result<DeletionCursor, TrashError> {
        Self::advance_cursor(
            self.read_deletion_cursor_unlocked()?,
            transaction,
            deleted_paths,
        )
    }

    pub(super) fn advance_cursor(
        prev: DeletionCursor,
        transaction: &str,
        deleted_paths: &[String],
    ) -> Result<DeletionCursor, TrashError> {
        if deleted_paths.is_empty() {
            return Ok(prev);
        }
        if prev.transaction.as_deref() == Some(transaction) {
            return Ok(prev);
        }
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for p in deleted_paths {
            if !p.is_empty() && seen.insert(p.clone()) {
                unique.push(p.clone());
            }
        }
        let next_epoch = prev
            .deletion_epoch
            .checked_add(1)
            .ok_or_else(|| TrashError::CorruptLedger("deletion epoch overflow".into()))?;
        let next_record = DeletionRecord {
            deletion_epoch: next_epoch,
            deleted_paths: unique.clone(),
        };
        let mut history = if !prev.history.is_empty() {
            prev.history
        } else if prev.deletion_epoch > 0 {
            vec![DeletionRecord {
                deletion_epoch: prev.deletion_epoch,
                deleted_paths: prev.deleted_paths,
            }]
        } else {
            Vec::new()
        };
        history.push(next_record);
        if history.len() > DELETION_HISTORY_LIMIT {
            let drain_count = history.len() - DELETION_HISTORY_LIMIT;
            history.drain(0..drain_count);
        }
        Ok(DeletionCursor {
            deletion_epoch: next_epoch,
            deleted_paths: unique,
            transaction: Some(transaction.to_string()),
            history,
        })
    }
}

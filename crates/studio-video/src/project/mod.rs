//! Host-owned project storage and managed trash.

pub mod store;
pub mod trash;

pub use store::{
    StoreError, TargetLockGuard, TargetLockMap, VersionedDoc, atomic_write_bytes,
    atomic_write_json, atomic_write_str, locked_read_json, locked_update_json, locked_write_bytes,
    locked_write_json, read_json, read_json_or_default, read_versioned_json, write_versioned_json,
};
pub use trash::{
    CrossVolumeOutcome, DELETION_CURSOR_FILE, DeletionCursor, DeletionCursorSince, DeletionRecord,
    ManagedTrashStore, TRASH_JOURNAL_FILE, TRASH_META_FILE, TRASH_PAYLOAD_DIR, TrashEntry,
    TrashError, TrashJournal, TrashJournalState, TrashLedger, is_valid_trash_id,
};

#[cfg(test)]
mod tests;

pub(crate) fn workspace_write_lock(
    root: &std::path::Path,
) -> Result<os_core::locks::HostFileLock, os_core::OsError> {
    use os_core::locks::{acquire_file_lock, default_locks_dir, physical_dir_id};
    let id = physical_dir_id(
        &root
            .canonicalize()
            .map_err(|e| os_core::OsError::Storage(e.to_string()))?,
    )?;
    let path = default_locks_dir().join(format!(
        "video-workspace-{:x}-{:x}.lock",
        id.device_id, id.file_id
    ));
    acquire_file_lock(&path)
}

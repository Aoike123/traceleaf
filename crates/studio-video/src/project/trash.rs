//! Managed external trash store (`ManagedTrashStore`), `trash-meta.json`,
//! and monotonic deletion cursor (`deletions.json`).
//!
//! Gate #4: trash payloads and metadata MUST live under an explicit Meridian
//! external `data_dir`, never inside `project_root` or any `.meridian`/`.vw`
//! path segment inside `project_root`.

#[cfg(test)]
mod cross_volume_tests;
mod cursor;
mod delete;
mod identity;
mod payload;
mod recovery;
mod restore;
#[cfg(test)]
mod tests;

pub use payload::CrossVolumeOutcome;
pub(crate) use payload::rename_exclusive;
use payload::{
    StagingDir, check_destination, compute_size, move_with_fallback_staged_outcome, recover_move,
    remove_payload,
};

use crate::project::store::{StoreError, TargetLockMap, atomic_write_json, read_json, sync_dir};
use crate::tools::hash::Sha256;
use crate::tools::path_guard::{
    RegisteredProjectRoots, checked_spelling, file_identity, is_link, is_reserved_segment,
    no_symlinks, open_regular, open_regular_for_sync, resolve_canonical_path,
    resolve_safe_workspace_path, resolve_workspace_parent,
};
use os_core::OsError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

pub const TRASH_META_FILE: &str = "trash-meta.json";
pub const DELETION_CURSOR_FILE: &str = "deletions.json";
pub const TRASH_JOURNAL_FILE: &str = "trash-journal.json";
pub const TRASH_PAYLOAD_DIR: &str = "trash-payload";
const DELETION_HISTORY_LIMIT: usize = 64;

static TRASH_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Error)]
pub enum TrashError {
    #[error("external data_dir is required outside project_root: {0}")]
    ExternalDataDirRequired(String),
    #[error("forbidden project metadata path segment (`.git`/`.meridian`/`.vw`): {0}")]
    ForbiddenSegment(String),
    #[error("invalid workspace_id `{0}`")]
    InvalidWorkspaceId(String),
    #[error("invalid trash id `{0}`")]
    InvalidTrashId(String),
    #[error("unsafe project path: {0}")]
    UnsafePath(String),
    #[error("trash target or entry not found: {0}")]
    NotFound(String),
    #[error("trash restore conflict: {0}")]
    Conflict(String),
    #[error("corrupt trash ledger: {0}")]
    CorruptLedger(String),
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<OsError> for TrashError {
    fn from(value: OsError) -> Self {
        Self::UnsafePath(value.to_string())
    }
}

impl From<crate::tools::ToolError> for TrashError {
    fn from(error: crate::tools::ToolError) -> Self {
        match error {
            crate::tools::ToolError::Io(e) => Self::Io(e),
            other => Self::UnsafePath(other.to_string()),
        }
    }
}

/// Under both index locks, keep the old bytes available for a rename-only rollback.
fn install_index<T>(
    stage: &StagingDir,
    target: &Path,
    install: &impl Fn(&Path, &Path) -> std::io::Result<()>,
    next: impl FnOnce() -> Result<T, TrashError>,
) -> Result<T, TrashError> {
    let file_name = target
        .file_name()
        .ok_or_else(|| TrashError::UnsafePath(target.display().to_string()))?;
    let staged = stage.path.join(file_name);
    let backup = staged.with_extension("previous");
    let existed = match fs::copy(target, &backup) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    install(&staged, target)?;
    let result = next();
    if let Err(cause) = &result {
        let rollback = if existed {
            fs::rename(&backup, target)
        } else {
            fs::remove_file(target)
        };
        if let Err(error) = rollback {
            stage.keep.set(true);
            return Err(TrashError::CorruptLedger(format!(
                "{cause}; could not restore {}: {error}; saved indexes at {}",
                target.display(),
                stage.path.display()
            )));
        }
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashEntry {
    pub id: String,
    pub workspace_id: String,
    pub relative_path: String,
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub actor: String,
    pub deleted_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashLedger {
    pub version: u32,
    pub workspace_id: String,
    pub items: Vec<TrashEntry>,
}

impl TrashLedger {
    fn empty(workspace_id: &str) -> Self {
        Self {
            version: 1,
            workspace_id: workspace_id.to_string(),
            items: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletionRecord {
    pub deletion_epoch: u64,
    pub deleted_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(Default)]
pub struct DeletionCursor {
    pub deletion_epoch: u64,
    pub deleted_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction: Option<String>,
    #[serde(default)]
    pub history: Vec<DeletionRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletionCursorSince {
    pub deletion_epoch: u64,
    pub deleted_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction: Option<String>,
    pub history_incomplete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrashJournalState {
    PendingTrash,
    PrePublishFailed,
    PublishedPendingSync,
    RestorePrePublishFailed,
    RestorePublishedPendingSync,
    Moved,
    Committed,
    PendingRestore,
    Restored,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashSourceIdentity {
    pub is_dir: bool,
    pub size_bytes: u64,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub volume_serial: Option<u64>,
    #[serde(default)]
    pub file_index: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashJournal {
    pub version: u32,
    pub workspace_id: String,
    pub state: TrashJournalState,
    pub entry: TrashEntry,
    #[serde(default)]
    pub source_staging_path: Option<PathBuf>,
    #[serde(default)]
    pub target_payload_path: Option<PathBuf>,
    #[serde(default)]
    pub source_identity: Option<TrashSourceIdentity>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskJournal {
    #[serde(flatten)]
    intent: TrashJournal,
    #[serde(default)]
    previous_cursor: Option<DeletionCursor>,
    #[serde(default)]
    restore_destination: Option<recovery::Destination>,
}

#[derive(Debug, Clone)]
pub struct ManagedTrashStore {
    data_dir: PathBuf,
    workspace_id: String,
    project_root: PathBuf,
    state_dir: PathBuf,
    locks: TargetLockMap,
    registered: RegisteredProjectRoots,
}

fn now_ms() -> u64 {
    os_core::time::now_ms_u64()
}

fn next_trash_id() -> String {
    let seq = TRASH_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = now_ms();
    let pid = std::process::id() as u64;
    format!("t_{ts:012x}{pid:08x}{seq:012x}")
}

pub fn is_valid_trash_id(id: &str) -> bool {
    let Some(hex) = id.strip_prefix("t_") else {
        return false;
    };
    hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_workspace_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn has_forbidden_project_segment(path: &Path) -> bool {
    path.components().any(|comp| {
        if let Component::Normal(seg) = comp {
            is_reserved_segment(&seg.to_string_lossy())
        } else {
            false
        }
    })
}

fn normalize_for_overlap(path: &Path) -> PathBuf {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        path.to_path_buf()
    }
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    let na = normalize_for_overlap(a);
    let nb = normalize_for_overlap(b);
    na.starts_with(&nb) || nb.starts_with(&na)
}

fn normalize_rel_posix(rel: &str) -> Result<String, TrashError> {
    let trimmed = rel.trim().replace('\\', "/");
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(TrashError::UnsafePath(
            "empty or NUL relative path".to_string(),
        ));
    }
    let candidate = Path::new(&trimmed);
    if candidate.is_absolute() {
        return Err(TrashError::UnsafePath(format!(
            "expected workspace-relative path, got `{rel}`"
        )));
    }
    let mut parts = Vec::new();
    for comp in candidate.components() {
        match comp {
            Component::CurDir => continue,
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if is_reserved_segment(&s) {
                    return Err(TrashError::ForbiddenSegment(trimmed));
                }
                parts.push(s.into_owned());
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(TrashError::UnsafePath(format!(
                    "path traversal is forbidden: `{rel}`"
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(TrashError::UnsafePath(
            "cannot operate on project root itself".to_string(),
        ));
    }
    Ok(parts.join("/"))
}

impl ManagedTrashStore {
    /// Creates a `ManagedTrashStore` strictly separating external `data_dir`
    /// from `project_root` (Gate #4).
    pub fn new(
        data_dir: impl AsRef<Path>,
        workspace_id: impl Into<String>,
        project_root: impl AsRef<Path>,
    ) -> Result<Self, TrashError> {
        let data_dir_ref = data_dir.as_ref();
        let project_root_ref = project_root.as_ref();
        let workspace_id = workspace_id.into();

        if !data_dir_ref.is_absolute() {
            return Err(TrashError::ExternalDataDirRequired(
                "data_dir must be absolute".to_string(),
            ));
        }
        if project_root_ref.as_os_str().is_empty() {
            return Err(TrashError::UnsafePath(
                "project_root must not be empty".to_string(),
            ));
        }
        if !is_valid_workspace_id(&workspace_id) {
            return Err(TrashError::InvalidWorkspaceId(workspace_id));
        }
        if has_forbidden_project_segment(project_root_ref) {
            return Err(TrashError::ForbiddenSegment(
                project_root_ref.display().to_string(),
            ));
        }

        let abs_data = std::path::absolute(data_dir_ref)?;
        let abs_project = std::path::absolute(project_root_ref)?;
        if paths_overlap(&abs_data, &abs_project) {
            return Err(TrashError::ExternalDataDirRequired(format!(
                "data_dir `{}` overlaps project_root `{}`",
                abs_data.display(),
                abs_project.display()
            )));
        }

        let physical =
            |p: &Path| resolve_canonical_path(p).map_err(|e| TrashError::UnsafePath(e.to_string()));
        let phys_data = physical(&abs_data)?;
        let phys_project = physical(&abs_project)?;
        if has_forbidden_project_segment(&phys_project) {
            return Err(TrashError::ForbiddenSegment(
                phys_project.display().to_string(),
            ));
        }
        if paths_overlap(&phys_data, &phys_project) {
            return Err(TrashError::ExternalDataDirRequired(format!(
                "resolved data_dir `{}` overlaps resolved project_root `{}`",
                phys_data.display(),
                phys_project.display()
            )));
        }

        let state_dir = phys_data.join("workspaces").join(&workspace_id);
        static LOCKS: OnceLock<TargetLockMap> = OnceLock::new();
        let store = Self {
            data_dir: phys_data,
            workspace_id,
            project_root: phys_project,
            state_dir,
            locks: LOCKS.get_or_init(TargetLockMap::new).clone(),
            registered: RegisteredProjectRoots::default(),
        };
        store.check_storage()?;
        store.recover_pending_journal()?;
        Ok(store)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Protects every project registered with the host, including later sessions.
    pub fn with_registered_roots(
        mut self,
        roots: RegisteredProjectRoots,
    ) -> Result<Self, TrashError> {
        self.registered = roots;
        drop(self.external_storage()?);
        Ok(self)
    }

    fn external_storage(
        &self,
    ) -> Result<std::sync::RwLockReadGuard<'_, HashSet<PathBuf>>, TrashError> {
        let roots = self.registered.read();
        if roots
            .iter()
            .any(|root| paths_overlap(root, &self.state_dir))
        {
            return Err(TrashError::ExternalDataDirRequired(
                "trash storage overlaps a registered project".into(),
            ));
        }
        Ok(roots)
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn trash_meta_path(&self) -> PathBuf {
        self.state_dir.join(TRASH_META_FILE)
    }

    pub fn deletion_cursor_path(&self) -> PathBuf {
        self.state_dir.join(DELETION_CURSOR_FILE)
    }

    pub fn journal_path(&self) -> PathBuf {
        self.state_dir.join(TRASH_JOURNAL_FILE)
    }

    pub fn payload_dir(&self) -> PathBuf {
        self.state_dir.join(TRASH_PAYLOAD_DIR)
    }

    /// Recheck external paths on each operation, including existing junctions
    /// below the host data directory that could redirect the ledger or payload.
    fn check_storage(&self) -> Result<(), TrashError> {
        for path in [
            self.payload_dir(),
            self.trash_meta_path(),
            self.deletion_cursor_path(),
            self.journal_path(),
        ] {
            no_symlinks(&path).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
        }
        Ok(())
    }

    fn read_ledger_unlocked(&self) -> Result<TrashLedger, TrashError> {
        self.check_storage()?;
        let path = self.trash_meta_path();
        let ledger: TrashLedger = match read_json(&path) {
            Err(StoreError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(TrashLedger::empty(&self.workspace_id));
            }
            result => result?,
        };
        if ledger.version != 1 || ledger.workspace_id != self.workspace_id {
            return Err(TrashError::CorruptLedger(format!(
                "trash-meta workspace mismatch: expected `{}`",
                self.workspace_id
            )));
        }
        if ledger
            .items
            .iter()
            .any(|e| !is_valid_trash_id(&e.id) || e.workspace_id != self.workspace_id)
        {
            return Err(TrashError::CorruptLedger(
                "invalid trash entry identity".into(),
            ));
        }
        Ok(ledger)
    }

    fn write_ledger_unlocked(&self, ledger: &TrashLedger) -> Result<(), TrashError> {
        self.check_storage()?;
        fs::create_dir_all(&self.state_dir)?;
        atomic_write_json(&self.trash_meta_path(), ledger)?;
        Ok(())
    }

    fn write_journal_unlocked(&self, journal: &DiskJournal) -> Result<(), TrashError> {
        self.check_storage()?;
        fs::create_dir_all(&self.state_dir)?;
        atomic_write_json(&self.journal_path(), journal)?;
        Ok(())
    }

    fn remove_journal_unlocked(&self) -> Result<(), TrashError> {
        match fs::remove_file(self.journal_path()) {
            Ok(()) => Ok(sync_dir(&self.state_dir)?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(TrashError::Io(err)),
        }
    }

    fn cleanup_stale_staging_dirs_unlocked(&self) {
        let Ok(entries) = fs::read_dir(&self.state_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else {
                continue;
            };
            if s.starts_with(".meridian-restore-")
                && s.ends_with(".tmp")
                && entry.file_type().is_ok_and(|ft| ft.is_dir())
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    pub(super) fn recover_pending_journal(&self) -> Result<(), TrashError> {
        if !self.journal_path().try_exists()? {
            return Ok(());
        }
        let _workspace = crate::project::workspace_write_lock(&self.project_root)?;
        let _ledger_guard = self.locks.lock(&self.trash_meta_path())?;
        let _cursor_guard = self.locks.lock(&self.deletion_cursor_path())?;
        self.recover_journal_locked()
    }

    fn map_workspace_path_err(rel: &str, err: crate::tools::ToolError) -> TrashError {
        let msg = err.to_string();
        if msg.contains("hidden metadata directory forbidden") {
            TrashError::ForbiddenSegment(rel.to_string())
        } else {
            TrashError::UnsafePath(msg)
        }
    }

    fn resolve_restore_destination(&self, rel: &str) -> Result<(PathBuf, PathBuf), TrashError> {
        let relative = checked_spelling(Path::new(rel))?;
        let rel_parent = relative
            .parent()
            .ok_or_else(|| TrashError::UnsafePath(rel.to_string()))?;
        let file_name = relative
            .file_name()
            .ok_or_else(|| TrashError::UnsafePath(rel.to_string()))?;
        if is_reserved_segment(&file_name.to_string_lossy()) {
            return Err(TrashError::ForbiddenSegment(rel.to_string()));
        }
        let parent = resolve_workspace_parent(&self.project_root, rel_parent)
            .map_err(|e| Self::map_workspace_path_err(rel, e))?;
        let dest = parent.join(file_name);
        if fs::symlink_metadata(&dest).is_ok_and(|meta| !is_link(&meta)) {
            resolve_safe_workspace_path(&self.project_root, rel)
                .map_err(|e| Self::map_workspace_path_err(rel, e))?;
        }
        Ok((parent, dest))
    }

    fn sync_restored_payload(dest: &Path, parent: &Path, is_dir: bool) -> Result<(), TrashError> {
        if !is_dir {
            match open_regular_for_sync(dest) {
                Ok(file) => {
                    if let Err(err) = file.sync_all()
                        && err.kind() != std::io::ErrorKind::PermissionDenied
                    {
                        return Err(TrashError::Io(err));
                    }
                }
                Err(crate::tools::ToolError::Io(err))
                    if err.kind() == std::io::ErrorKind::PermissionDenied =>
                {
                    let _ =
                        open_regular(dest).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
                }
                Err(err) => return Err(err.into()),
            }
        }
        sync_dir(parent)?;
        Ok(())
    }

    fn remove_ledger_entry_if_present(&self, id: &str) -> Result<(), TrashError> {
        let mut ledger = self.read_ledger_unlocked()?;
        let before = ledger.items.len();
        ledger.items.retain(|e| e.id != id);
        if ledger.items.len() != before {
            self.write_ledger_unlocked(&ledger)?;
        }
        Ok(())
    }

    /// Lists all soft-deleted entries in `trash-meta.json` (newest first).
    pub fn list(&self) -> Result<Vec<TrashEntry>, TrashError> {
        if self.journal_path().try_exists()? {
            self.recover_pending_journal()?;
        }
        let guard = self.locks.lock_shared(&self.trash_meta_path())?;
        if self.journal_path().try_exists()? {
            drop(guard);
            self.recover_pending_journal()?;
            let _guard = self.locks.lock_shared(&self.trash_meta_path())?;
            return self.list_unlocked();
        }
        self.list_unlocked()
    }

    fn list_unlocked(&self) -> Result<Vec<TrashEntry>, TrashError> {
        let mut items = self.read_ledger_unlocked()?.items;
        items.sort_by(|a, b| {
            b.deleted_at_ms
                .cmp(&a.deleted_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(items)
    }

    /// Permanently purges a specific trash entry (`Some(id)`), or all entries (`None`).
    pub fn purge(&self, id: Option<&str>) -> Result<usize, TrashError> {
        let _roots = self.external_storage()?;
        if let Some(target_id) = id
            && !is_valid_trash_id(target_id)
        {
            return Err(TrashError::InvalidTrashId(target_id.to_string()));
        }
        let _workspace = crate::project::workspace_write_lock(&self.project_root)?;
        let _ledger_guard = self.locks.lock(&self.trash_meta_path())?;
        let _cursor_guard = self.locks.lock(&self.deletion_cursor_path())?;
        if self.journal_path().try_exists()? {
            self.recover_journal_locked()?;
        }
        let mut ledger = self.read_ledger_unlocked()?;
        let mut purged = 0usize;

        match id {
            Some(target_id) => {
                let before = ledger.items.len();
                let mut removed_is_dir = None;
                ledger.items.retain(|e| {
                    if e.id == target_id {
                        removed_is_dir = Some(e.is_dir);
                        false
                    } else {
                        true
                    }
                });
                if ledger.items.len() < before {
                    let payload = self.payload_dir().join(target_id);
                    remove_payload(&payload, removed_is_dir.unwrap_or(false))?;
                    self.write_ledger_unlocked(&ledger)?;
                    purged = before - ledger.items.len();
                }
            }
            None => {
                let items = std::mem::take(&mut ledger.items);
                for item in &items {
                    let payload = self.payload_dir().join(&item.id);
                    remove_payload(&payload, item.is_dir)?;
                    purged += 1;
                }
                self.write_ledger_unlocked(&ledger)?;
            }
        }
        Ok(purged)
    }
}

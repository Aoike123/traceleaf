//! Managed external trash store (`ManagedTrashStore`), `trash-meta.json`,
//! and monotonic deletion cursor (`deletions.json`).
//!
//! Gate #4: trash payloads and metadata MUST live under an explicit Meridian
//! external `data_dir`, never inside `project_root` or any `.meridian`/`.vw`
//! path segment inside `project_root`.

mod cursor;
mod payload;
#[cfg(test)]
mod tests;

pub use payload::CrossVolumeOutcome;
pub(crate) use payload::rename_exclusive;
use payload::{
    StagingDir, check_destination, compute_size, move_with_fallback,
    move_with_fallback_staged_outcome, remove_payload,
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

    fn write_journal_unlocked(&self, journal: &TrashJournal) -> Result<(), TrashError> {
        self.check_storage()?;
        fs::create_dir_all(&self.state_dir)?;
        atomic_write_json(&self.journal_path(), journal)?;
        Ok(())
    }

    fn remove_journal_unlocked(&self) -> Result<(), TrashError> {
        match fs::remove_file(self.journal_path()) {
            Ok(()) => Ok(()),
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
        if !self.journal_path().exists() {
            return Ok(());
        }
        let _ledger_guard = self.locks.lock(&self.trash_meta_path())?;
        let _cursor_guard = self.locks.lock(&self.deletion_cursor_path())?;
        self.recover_journal_locked()
    }

    fn stream_sha256(path: &Path) -> Result<String, TrashError> {
        let file = open_regular(path).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let mut hasher = Sha256::new();
        let mut chunk = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            hasher.update(&chunk[..n]);
        }
        Ok(hasher.finish())
    }

    fn capture_source_identity(
        path: &Path,
        is_dir: bool,
        size_bytes: u64,
    ) -> Result<TrashSourceIdentity, TrashError> {
        let id_pair = file_identity(path).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
        let sha256 = if !is_dir {
            Some(Self::stream_sha256(path)?)
        } else {
            None
        };
        Ok(TrashSourceIdentity {
            is_dir,
            size_bytes,
            sha256,
            volume_serial: id_pair.map(|(vol, _)| vol),
            file_index: id_pair.map(|(_, idx)| idx),
        })
    }

    fn verify_candidate_copy(path: &Path, journal: &TrashJournal) -> Result<bool, TrashError> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(TrashError::Io(err)),
        };
        if is_link(&meta) {
            return Ok(false);
        }
        let expected_is_dir = journal
            .source_identity
            .as_ref()
            .map_or(journal.entry.is_dir, |i| i.is_dir);
        if meta.is_dir() != expected_is_dir {
            return Ok(false);
        }
        let expected_size = journal
            .source_identity
            .as_ref()
            .map_or(journal.entry.size_bytes, |i| i.size_bytes);
        let actual_size = compute_size(path, &meta)?;
        if actual_size != expected_size {
            return Ok(false);
        }
        if let Some(expected_sha) = journal
            .source_identity
            .as_ref()
            .and_then(|i| i.sha256.as_deref())
        {
            if meta.is_dir() {
                return Ok(false);
            }
            let Ok(actual_sha) = Self::stream_sha256(path) else {
                return Ok(false);
            };
            if !actual_sha.eq_ignore_ascii_case(expected_sha) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn cleanup_source_staging_path(staging_path: Option<&Path>, is_dir_hint: bool) {
        let Some(path) = staging_path else {
            return;
        };
        let _ = remove_payload(path, is_dir_hint);
        if let Some(parent) = path.parent()
            && parent
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| {
                    (n.starts_with(".trash-stage-") || n.starts_with(".trash-restore-stage-"))
                        && n.ends_with(".tmp")
                })
        {
            let _ = fs::remove_dir(parent);
        }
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

    fn recover_journal_locked(&self) -> Result<(), TrashError> {
        self.check_storage()?;
        let journal: TrashJournal = match read_json(&self.journal_path()) {
            Ok(j) => j,
            Err(StoreError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(());
            }
            Err(err) => return Err(TrashError::Store(err)),
        };
        if journal.version != 1
            || journal.workspace_id != self.workspace_id
            || journal.entry.workspace_id != self.workspace_id
            || !is_valid_trash_id(&journal.entry.id)
        {
            return Err(TrashError::CorruptLedger(
                "invalid trash journal identity".to_string(),
            ));
        }

        let rel = normalize_rel_posix(&journal.entry.relative_path)?;
        let (restore_parent, source) = match journal.state {
            TrashJournalState::PendingRestore | TrashJournalState::Restored => {
                self.resolve_restore_destination(&rel)?
            }
            TrashJournalState::PendingTrash
            | TrashJournalState::Moved
            | TrashJournalState::Committed => {
                let abs = resolve_safe_workspace_path(&self.project_root, &rel)
                    .map_err(|e| Self::map_workspace_path_err(&rel, e))?
                    .abs_path;
                let parent = abs
                    .parent()
                    .ok_or_else(|| TrashError::UnsafePath(rel.clone()))?
                    .to_path_buf();
                (parent, abs)
            }
        };
        let payload_dst = journal
            .target_payload_path
            .clone()
            .unwrap_or_else(|| self.payload_dir().join(&journal.entry.id));
        if let Some(parent) = payload_dst.parent() {
            no_symlinks(parent).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
        }
        if payload_dst.symlink_metadata().is_ok() {
            no_symlinks(&payload_dst).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
        }

        let source_staging = journal.source_staging_path.as_deref();
        let source_intact = Self::verify_candidate_copy(&source, &journal)?;
        let staging_intact = match source_staging {
            Some(path) => Self::verify_candidate_copy(path, &journal)?,
            None => false,
        };
        let payload_intact = Self::verify_candidate_copy(&payload_dst, &journal)?;

        match journal.state {
            TrashJournalState::PendingTrash => {
                if staging_intact {
                    let staging_path = source_staging.ok_or_else(|| {
                        TrashError::CorruptLedger("missing source staging path".into())
                    })?;
                    if source.symlink_metadata().is_ok() {
                        // A newly created occupant appeared at `source` while the original
                        // remains intact in staging. Never delete either or clear the journal.
                        return Err(TrashError::Conflict(format!(
                            "cannot recover `{rel}` from `{}` because target path is occupied; preserving original and journal",
                            staging_path.display()
                        )));
                    }
                    let parent = source
                        .parent()
                        .ok_or_else(|| TrashError::UnsafePath(rel.clone()))?;
                    no_symlinks(parent)?;
                    fs::create_dir_all(parent)?;
                    move_with_fallback(staging_path, &source, false)?;
                    if !Self::verify_candidate_copy(&source, &journal)? {
                        return Err(TrashError::CorruptLedger(
                            "restored source copy failed verification; preserving journal".into(),
                        ));
                    }
                    if payload_dst.symlink_metadata().is_ok() {
                        remove_payload(&payload_dst, journal.entry.is_dir)?;
                    }
                    Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                } else if source_intact {
                    if payload_dst.symlink_metadata().is_ok() {
                        remove_payload(&payload_dst, journal.entry.is_dir)?;
                    }
                    Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                } else if payload_intact {
                    if source.symlink_metadata().is_ok() {
                        return Err(TrashError::Conflict(format!(
                            "cannot recover `{rel}` from payload `{}` because target path is occupied; preserving original and journal",
                            payload_dst.display()
                        )));
                    }
                    let parent = source
                        .parent()
                        .ok_or_else(|| TrashError::UnsafePath(rel.clone()))?;
                    no_symlinks(parent)?;
                    fs::create_dir_all(parent)?;
                    move_with_fallback(&payload_dst, &source, false)?;
                    if !Self::verify_candidate_copy(&source, &journal)? {
                        return Err(TrashError::CorruptLedger(
                            "restored payload copy failed verification; preserving journal".into(),
                        ));
                    }
                    Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                } else {
                    return Err(TrashError::CorruptLedger(format!(
                        "pending trash recovery for `{rel}` found no intact copy; preserving journal"
                    )));
                }
                self.remove_journal_unlocked()?;
            }
            TrashJournalState::Moved => {
                if payload_intact {
                    let mut ledger = self.read_ledger_unlocked()?;
                    if !ledger.items.iter().any(|e| e.id == journal.entry.id) {
                        ledger.items.push(journal.entry.clone());
                        self.write_ledger_unlocked(&ledger)?;
                    }
                    let current_cursor = self.read_deletion_cursor_unlocked()?;
                    if current_cursor.transaction.as_deref() != Some(journal.entry.id.as_str()) {
                        let next_cursor = self
                            .next_deletion_cursor(&journal.entry.id, std::slice::from_ref(&rel))?;
                        fs::create_dir_all(&self.state_dir)?;
                        atomic_write_json(&self.deletion_cursor_path(), &next_cursor)?;
                    }
                    Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                    let mut committed = journal;
                    committed.state = TrashJournalState::Committed;
                    self.write_journal_unlocked(&committed)?;
                    self.remove_journal_unlocked()?;
                } else if staging_intact || source_intact {
                    if !source_intact && let Some(staging_path) = source_staging {
                        if source.symlink_metadata().is_ok() {
                            return Err(TrashError::Conflict(format!(
                                "cannot roll back `{rel}` from `{}` because target path is occupied; preserving original and journal",
                                staging_path.display()
                            )));
                        }
                        let parent = source
                            .parent()
                            .ok_or_else(|| TrashError::UnsafePath(rel.clone()))?;
                        no_symlinks(parent)?;
                        fs::create_dir_all(parent)?;
                        move_with_fallback(staging_path, &source, false)?;
                    }
                    if !Self::verify_candidate_copy(&source, &journal)? {
                        return Err(TrashError::CorruptLedger(
                            "rolled-back source failed verification; preserving journal".into(),
                        ));
                    }
                    self.remove_ledger_entry_if_present(&journal.entry.id)?;
                    Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                    self.remove_journal_unlocked()?;
                } else {
                    return Err(TrashError::CorruptLedger(format!(
                        "moved trash recovery for `{rel}` found no intact copy; preserving journal"
                    )));
                }
            }
            TrashJournalState::Committed => {
                if payload_intact {
                    let mut ledger = self.read_ledger_unlocked()?;
                    if !ledger.items.iter().any(|e| e.id == journal.entry.id) {
                        ledger.items.push(journal.entry.clone());
                        self.write_ledger_unlocked(&ledger)?;
                    }
                    let current_cursor = self.read_deletion_cursor_unlocked()?;
                    if current_cursor.deletion_epoch == 0 {
                        let next_cursor = self
                            .next_deletion_cursor(&journal.entry.id, std::slice::from_ref(&rel))?;
                        fs::create_dir_all(&self.state_dir)?;
                        atomic_write_json(&self.deletion_cursor_path(), &next_cursor)?;
                    }
                    Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                    self.remove_journal_unlocked()?;
                } else {
                    let ledger = self.read_ledger_unlocked()?;
                    if !ledger.items.iter().any(|e| e.id == journal.entry.id) {
                        Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                        self.remove_journal_unlocked()?;
                    } else {
                        return Err(TrashError::CorruptLedger(format!(
                            "committed trash recovery for `{rel}` missing payload while still indexed; preserving journal"
                        )));
                    }
                }
            }
            TrashJournalState::PendingRestore => {
                if source_intact {
                    Self::sync_restored_payload(&source, &restore_parent, journal.entry.is_dir)?;
                    if payload_dst.symlink_metadata().is_ok() {
                        remove_payload(&payload_dst, journal.entry.is_dir)?;
                    }
                    Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                    self.remove_ledger_entry_if_present(&journal.entry.id)?;
                    self.remove_journal_unlocked()?;
                } else if staging_intact {
                    let staging_path = source_staging.ok_or_else(|| {
                        TrashError::CorruptLedger("missing restore staging path".into())
                    })?;
                    if source.symlink_metadata().is_err() {
                        no_symlinks(&restore_parent)?;
                        fs::create_dir_all(&restore_parent)?;
                        move_with_fallback(staging_path, &source, false)?;
                        if !Self::verify_candidate_copy(&source, &journal)? {
                            return Err(TrashError::CorruptLedger(
                                "restored destination copy failed verification; preserving journal"
                                    .into(),
                            ));
                        }
                        Self::sync_restored_payload(
                            &source,
                            &restore_parent,
                            journal.entry.is_dir,
                        )?;
                        if payload_dst.symlink_metadata().is_ok() {
                            remove_payload(&payload_dst, journal.entry.is_dir)?;
                        }
                        Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                        self.remove_ledger_entry_if_present(&journal.entry.id)?;
                        self.remove_journal_unlocked()?;
                    } else if payload_dst.symlink_metadata().is_err() {
                        if let Some(p) = payload_dst.parent() {
                            no_symlinks(p)?;
                            fs::create_dir_all(p)?;
                        }
                        move_with_fallback(staging_path, &payload_dst, false)?;
                        if !Self::verify_candidate_copy(&payload_dst, &journal)? {
                            return Err(TrashError::CorruptLedger(
                                "rolled-back trash payload failed verification; preserving journal"
                                    .into(),
                            ));
                        }
                        Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                        self.remove_journal_unlocked()?;
                    } else {
                        return Err(TrashError::Conflict(format!(
                            "pending restore for `{rel}` has occupied destination and payload; preserving staged copy at `{}`",
                            staging_path.display()
                        )));
                    }
                } else if payload_intact {
                    Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                    self.remove_journal_unlocked()?;
                } else {
                    return Err(TrashError::CorruptLedger(format!(
                        "pending restore recovery for `{rel}` found no intact copy; preserving journal"
                    )));
                }
            }
            TrashJournalState::Restored => {
                if source_intact {
                    Self::sync_restored_payload(&source, &restore_parent, journal.entry.is_dir)?;
                    if payload_dst.symlink_metadata().is_ok() {
                        remove_payload(&payload_dst, journal.entry.is_dir)?;
                    }
                    Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                    self.remove_ledger_entry_if_present(&journal.entry.id)?;
                    self.remove_journal_unlocked()?;
                } else {
                    let ledger = self.read_ledger_unlocked()?;
                    if !ledger.items.iter().any(|e| e.id == journal.entry.id) {
                        Self::cleanup_source_staging_path(source_staging, journal.entry.is_dir);
                        self.remove_journal_unlocked()?;
                    } else {
                        return Err(TrashError::CorruptLedger(format!(
                            "restored trash recovery for `{rel}` missing destination while still indexed; preserving journal"
                        )));
                    }
                }
            }
        }
        self.cleanup_stale_staging_dirs_unlocked();
        Ok(())
    }

    /// Soft-deletes a project file or directory by moving (or copying + unlinking
    /// across volumes) into external `data_dir`, recording it in `trash-meta.json`,
    /// and advancing `deletions.json`.
    pub fn soft_delete(&self, rel_path: &str, actor: &str) -> Result<TrashEntry, TrashError> {
        self.soft_delete_using(rel_path, actor, |staged, target| fs::rename(staged, target))
    }

    fn soft_delete_using(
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

    fn soft_delete_with_move_hook<M>(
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

        let _ledger_guard = self.locks.lock(&self.trash_meta_path())?;
        let _cursor_guard = self.locks.lock(&self.deletion_cursor_path())?;
        if self.journal_path().exists() {
            self.recover_journal_locked()?;
        }

        let mut ledger = self.read_ledger_unlocked()?;
        let cursor = self.next_deletion_cursor(&id, std::slice::from_ref(&rel))?;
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
        let mut journal = TrashJournal {
            version: 1,
            workspace_id: self.workspace_id.clone(),
            state: TrashJournalState::PendingTrash,
            entry: entry.clone(),
            source_staging_path: Some(source_staging_path.clone()),
            target_payload_path: Some(payload_dst.clone()),
            source_identity: Some(source_identity),
        };
        self.write_journal_unlocked(&journal)?;

        match move_fn(&source, &payload_dst, &source_staging_path) {
            Ok((CrossVolumeOutcome::Published, _)) => {}
            Ok((CrossVolumeOutcome::RolledBack, cause)) => {
                let staging_intact =
                    Self::verify_candidate_copy(&source_staging_path, &journal).unwrap_or(false);
                if !staging_intact {
                    Self::cleanup_source_staging_path(Some(&source_staging_path), is_dir);
                    if Self::verify_candidate_copy(&source, &journal).unwrap_or(false) {
                        let _ = self.remove_journal_unlocked();
                    }
                }
                return Err(cause.unwrap_or_else(|| {
                    TrashError::Conflict("cross-volume soft-delete rolled back".into())
                }));
            }
            Ok((CrossVolumeOutcome::OriginalStaged { staged_path }, cause)) => {
                // NEVER delete staged original or clear recovery journal when rollback
                // encounters a newly created occupant at the target path.
                if journal.source_staging_path.as_deref() != Some(staged_path.as_path()) {
                    journal.source_staging_path = Some(staged_path);
                    let _ = self.write_journal_unlocked(&journal);
                }
                return Err(cause.unwrap_or_else(|| {
                    TrashError::Conflict(
                        "original preserved in staging after cross-volume rollback conflict".into(),
                    )
                }));
            }
            Err(err) => {
                let staging_intact =
                    Self::verify_candidate_copy(&source_staging_path, &journal).unwrap_or(false);
                let source_intact = Self::verify_candidate_copy(&source, &journal).unwrap_or(false);
                if !staging_intact {
                    Self::cleanup_source_staging_path(Some(&source_staging_path), is_dir);
                    if source_intact {
                        let _ = self.remove_journal_unlocked();
                    }
                }
                return Err(err);
            }
        }

        // Phase 2: moved journal once payload resides in external data_dir.
        journal.state = TrashJournalState::Moved;
        if let Err(err) = self.write_journal_unlocked(&journal) {
            if move_with_fallback(&payload_dst, &source, false).is_ok()
                && Self::verify_candidate_copy(&source, &journal).unwrap_or(false)
            {
                let _ = self.remove_journal_unlocked();
            }
            return Err(err);
        }

        ledger.items.push(entry.clone());
        let stage = StagingDir::new(&self.state_dir)?;
        atomic_write_json(&stage.path.join(TRASH_META_FILE), &ledger)?;
        atomic_write_json(&stage.path.join(DELETION_CURSOR_FILE), &cursor)?;
        self.check_storage()?;

        let install_res = install_index(&stage, &self.trash_meta_path(), &install, || {
            install_index(&stage, &self.deletion_cursor_path(), &install, || Ok(()))
        });
        if let Err(err) = install_res {
            if move_with_fallback(&payload_dst, &source, false).is_ok()
                && Self::verify_candidate_copy(&source, &journal).unwrap_or(false)
            {
                let _ = self.remove_journal_unlocked();
            }
            return Err(err);
        }

        // Phase 3: committed journal before removing journal file.
        journal.state = TrashJournalState::Committed;
        self.write_journal_unlocked(&journal)?;
        self.remove_journal_unlocked()?;

        Ok(entry)
    }

    /// Lists all soft-deleted entries in `trash-meta.json` (newest first).
    pub fn list(&self) -> Result<Vec<TrashEntry>, TrashError> {
        if self.journal_path().exists() {
            self.recover_pending_journal()?;
        }
        let guard = self.locks.lock_shared(&self.trash_meta_path())?;
        if self.journal_path().exists() {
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

    pub(super) fn restore_with_overwrite_using(
        &self,
        id: &str,
        overwrite: bool,
        after_payload_move: impl FnOnce(&Path) -> Result<(), TrashError>,
    ) -> Result<TrashEntry, TrashError> {
        let _roots = self.external_storage()?;
        if !is_valid_trash_id(id) {
            return Err(TrashError::InvalidTrashId(id.to_string()));
        }
        let _ledger_guard = self.locks.lock(&self.trash_meta_path())?;
        let _cursor_guard = self.locks.lock(&self.deletion_cursor_path())?;
        if self.journal_path().exists() {
            self.recover_journal_locked()?;
        }
        let mut ledger = self.read_ledger_unlocked()?;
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
        let mut journal = TrashJournal {
            version: 1,
            workspace_id: self.workspace_id.clone(),
            state: TrashJournalState::PendingRestore,
            entry: entry.clone(),
            source_staging_path: Some(restore_staging_path.clone()),
            target_payload_path: Some(payload_src.clone()),
            source_identity: Some(payload_identity),
        };
        self.write_journal_unlocked(&journal)?;

        // Phase 2: move and fsync payload BEFORE removing entry from trash-meta.json.
        match move_with_fallback_staged_outcome(
            &payload_src,
            &dest,
            overwrite,
            Some(&restore_staging_path),
        ) {
            Ok((CrossVolumeOutcome::Published, _)) => {}
            Ok((CrossVolumeOutcome::RolledBack, cause)) => {
                let staging_intact =
                    Self::verify_candidate_copy(&restore_staging_path, &journal).unwrap_or(false);
                if !staging_intact {
                    Self::cleanup_source_staging_path(Some(&restore_staging_path), entry.is_dir);
                    if Self::verify_candidate_copy(&payload_src, &journal).unwrap_or(false) {
                        let _ = self.remove_journal_unlocked();
                    }
                }
                return Err(cause.unwrap_or_else(|| {
                    TrashError::Conflict("cross-volume restore rolled back".into())
                }));
            }
            Ok((CrossVolumeOutcome::OriginalStaged { staged_path }, cause)) => {
                if journal.source_staging_path.as_deref() != Some(staged_path.as_path()) {
                    journal.source_staging_path = Some(staged_path);
                    let _ = self.write_journal_unlocked(&journal);
                }
                return Err(cause.unwrap_or_else(|| {
                    TrashError::Conflict(
                        "trash payload preserved in staging after cross-volume restore rollback conflict"
                            .into(),
                    )
                }));
            }
            Err(err) => {
                let staging_intact =
                    Self::verify_candidate_copy(&restore_staging_path, &journal).unwrap_or(false);
                let payload_intact =
                    Self::verify_candidate_copy(&payload_src, &journal).unwrap_or(false);
                if !staging_intact {
                    Self::cleanup_source_staging_path(Some(&restore_staging_path), entry.is_dir);
                    if payload_intact {
                        let _ = self.remove_journal_unlocked();
                    }
                }
                return Err(err);
            }
        }

        Self::sync_restored_payload(&dest, &parent, entry.is_dir)?;
        journal.state = TrashJournalState::Restored;
        self.write_journal_unlocked(&journal)?;

        after_payload_move(&dest)?;

        // Phase 3: payload is durable at `dest`; now remove entry from trash index.
        ledger.items.remove(pos);
        self.write_ledger_unlocked(&ledger)?;
        Self::cleanup_source_staging_path(Some(&restore_staging_path), entry.is_dir);
        self.remove_journal_unlocked()?;
        Ok(entry)
    }

    /// Permanently purges a specific trash entry (`Some(id)`), or all entries (`None`).
    pub fn purge(&self, id: Option<&str>) -> Result<usize, TrashError> {
        let _roots = self.external_storage()?;
        if let Some(target_id) = id
            && !is_valid_trash_id(target_id)
        {
            return Err(TrashError::InvalidTrashId(target_id.to_string()));
        }
        let _ledger_guard = self.locks.lock(&self.trash_meta_path())?;
        let _cursor_guard = self.locks.lock(&self.deletion_cursor_path())?;
        if self.journal_path().exists() {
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

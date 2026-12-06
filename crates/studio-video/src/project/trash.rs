//! Managed external trash store (`ManagedTrashStore`), `trash-meta.json`,
//! and monotonic deletion cursor (`deletions.json`).
//!
//! Gate #4: trash payloads and metadata MUST live under an explicit Meridian
//! external `data_dir`, never inside `project_root` or any `.meridian`/`.vw`
//! path segment inside `project_root`.

use crate::project::store::{
    StoreError, TargetLockMap, atomic_write_json, read_json, read_json_or_default,
};
use crate::tools::path_guard::{
    RegisteredProjectRoots, is_link, no_symlinks, resolve_canonical_path,
    resolve_safe_workspace_path,
};
use os_core::OsError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

pub const TRASH_META_FILE: &str = "trash-meta.json";
pub const DELETION_CURSOR_FILE: &str = "deletions.json";
pub const TRASH_PAYLOAD_DIR: &str = "trash-payload";
const DELETION_HISTORY_LIMIT: usize = 64;

static TRASH_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Error)]
pub enum TrashError {
    #[error("external data_dir is required outside project_root: {0}")]
    ExternalDataDirRequired(String),
    #[error("forbidden project metadata path segment (`.meridian`/`.vw`): {0}")]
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
pub struct DeletionCursor {
    pub deletion_epoch: u64,
    pub deleted_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction: Option<String>,
    #[serde(default)]
    pub history: Vec<DeletionRecord>,
}

impl Default for DeletionCursor {
    fn default() -> Self {
        Self {
            deletion_epoch: 0,
            deleted_paths: Vec::new(),
            transaction: None,
            history: Vec::new(),
        }
    }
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
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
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
            let s = seg.to_string_lossy();
            s.eq_ignore_ascii_case(".meridian") || s.eq_ignore_ascii_case(".vw")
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
                if s.eq_ignore_ascii_case(".meridian") || s.eq_ignore_ascii_case(".vw") {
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

    /// Reads the current monotonic deletion cursor (`deletions.json`).
    pub fn read_deletion_cursor(&self) -> Result<DeletionCursor, TrashError> {
        let _guard = self.locks.lock(&self.deletion_cursor_path())?;
        self.read_deletion_cursor_unlocked()
    }

    fn read_deletion_cursor_unlocked(&self) -> Result<DeletionCursor, TrashError> {
        self.check_storage()?;
        let path = self.deletion_cursor_path();
        if !path.exists() {
            return Ok(DeletionCursor::default());
        }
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

    fn advance_deletion_cursor_unlocked(
        &self,
        transaction: &str,
        deleted_paths: &[String],
    ) -> Result<DeletionCursor, TrashError> {
        if deleted_paths.is_empty() {
            return self.read_deletion_cursor_unlocked();
        }
        let prev = self.read_deletion_cursor_unlocked()?;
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
        let next_epoch = prev.deletion_epoch + 1;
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
        let next = DeletionCursor {
            deletion_epoch: next_epoch,
            deleted_paths: unique,
            transaction: Some(transaction.to_string()),
            history,
        };
        fs::create_dir_all(&self.state_dir)?;
        atomic_write_json(&self.deletion_cursor_path(), &next)?;
        Ok(next)
    }

    /// Soft-deletes a project file or directory by moving (or copying + unlinking
    /// across volumes) into external `data_dir`, recording it in `trash-meta.json`,
    /// and advancing `deletions.json`.
    pub fn soft_delete(&self, rel_path: &str, actor: &str) -> Result<TrashEntry, TrashError> {
        let _roots = self.external_storage()?;
        let rel = normalize_rel_posix(rel_path)?;
        let source = resolve_safe_workspace_path(&self.project_root, &rel)
            .map_err(|e| TrashError::UnsafePath(e.to_string()))?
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
        let name = Path::new(&rel)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| rel.clone());
        let id = next_trash_id();

        let _ledger_guard = self.locks.lock(&self.trash_meta_path())?;
        let _cursor_guard = self.locks.lock(&self.deletion_cursor_path())?;

        let mut ledger = self.read_ledger_unlocked()?;
        self.read_deletion_cursor_unlocked()?;
        let payload_root = self.payload_dir();
        fs::create_dir_all(&payload_root)?;
        let payload_dst = payload_root.join(&id);
        move_with_fallback(&source, &payload_dst, is_dir)?;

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

        ledger.items.push(entry.clone());
        self.write_ledger_unlocked(&ledger)?;
        self.advance_deletion_cursor_unlocked(&id, &[rel])?;

        Ok(entry)
    }

    /// Lists all soft-deleted entries in `trash-meta.json` (newest first).
    pub fn list(&self) -> Result<Vec<TrashEntry>, TrashError> {
        let _guard = self.locks.lock(&self.trash_meta_path())?;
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
        let _roots = self.external_storage()?;
        if !is_valid_trash_id(id) {
            return Err(TrashError::InvalidTrashId(id.to_string()));
        }
        let _guard = self.locks.lock(&self.trash_meta_path())?;
        let mut ledger = self.read_ledger_unlocked()?;
        let pos = ledger
            .items
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| TrashError::NotFound(id.to_string()))?;
        let entry = ledger.items[pos].clone();

        let rel = normalize_rel_posix(&entry.relative_path)?;
        let dest = resolve_safe_workspace_path(&self.project_root, &rel)
            .map_err(|e| TrashError::UnsafePath(e.to_string()))?
            .abs_path;
        if dest.symlink_metadata().is_ok() {
            return Err(TrashError::Conflict(format!(
                "restore target already exists: `{rel}`"
            )));
        }

        let payload_src = self.payload_dir().join(&entry.id);
        no_symlinks(&payload_src).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
        if !payload_src.exists() {
            return Err(TrashError::NotFound(format!(
                "missing trash payload for `{id}`"
            )));
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        move_with_fallback(&payload_src, &dest, entry.is_dir)?;

        ledger.items.remove(pos);
        self.write_ledger_unlocked(&ledger)?;
        Ok(entry)
    }

    /// Permanently purges a specific trash entry (`Some(id)`), or all entries (`None`).
    pub fn purge(&self, id: Option<&str>) -> Result<usize, TrashError> {
        let _roots = self.external_storage()?;
        if let Some(target_id) = id {
            if !is_valid_trash_id(target_id) {
                return Err(TrashError::InvalidTrashId(target_id.to_string()));
            }
        }
        let _guard = self.locks.lock(&self.trash_meta_path())?;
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

fn remove_payload(path: &Path, is_dir_hint: bool) -> Result<(), TrashError> {
    match path.symlink_metadata() {
        Ok(meta) => {
            if meta.is_dir() || is_dir_hint {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(TrashError::Io(err)),
    }
    Ok(())
}

fn compute_size(path: &Path, meta: &Metadata) -> Result<u64, TrashError> {
    if meta.is_file() {
        return Ok(meta.len());
    }
    if !meta.is_dir() {
        return Ok(0);
    }
    let mut total = 0u64;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let child_meta = entry.metadata()?;
        total = total.saturating_add(compute_size(&entry.path(), &child_meta)?);
    }
    Ok(total)
}

fn move_with_fallback(src: &Path, dst: &Path, is_dir: bool) -> Result<(), TrashError> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_rename_err) => {
            let tmp_dst = dst.with_extension("staging");
            if tmp_dst.exists() {
                if tmp_dst.is_dir() {
                    fs::remove_dir_all(&tmp_dst)?;
                } else {
                    fs::remove_file(&tmp_dst)?;
                }
            }
            if is_dir {
                copy_dir_recursive(src, &tmp_dst)?;
                fs::rename(&tmp_dst, dst)?;
                fs::remove_dir_all(src)?;
            } else {
                fs::copy(src, &tmp_dst)?;
                fs::rename(&tmp_dst, dst)?;
                fs::remove_file(src)?;
            }
            Ok(())
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), TrashError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            return Err(TrashError::UnsafePath(format!(
                "refusing to copy symlink `{}`",
                entry.path().display()
            )));
        }
        let child_src = entry.path();
        let child_dst = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_recursive(&child_src, &child_dst)?;
        } else {
            fs::copy(&child_src, &child_dst)?;
        }
    }
    Ok(())
}

use super::super::types::{ISOLATION_PREFIX, handle_from_record, now_ms, slugify};
use super::*;
use crate::path_guard::{FileParent, ReplaceTarget, open_workspace_file};
use crate::path_guard::{is_within, local_path};
use os_studio_sdk::{PrepareWorkspaceReq, WorkspaceHandle};
use std::hash::{BuildHasher, RandomState};
use std::io::Write;

#[derive(Clone, Debug)]
struct PersistedWorktreeMeta {
    handle_id: String,
    thread_id: String,
    workspace_id: String,
    repo_root: PathBuf,
    common_dir: PathBuf,
    worktree_path: PathBuf,
    git_worktree: bool,
    branch: String,
    identities: Option<[PhysicalDirId; 2]>,
    owner_marker: Option<u64>,
}

pub(super) fn has_git_entry(path: &Path) -> CodeResult<bool> {
    match path.join(".git").symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

// An unlinked directory's inode can be reused. Pair the stored directory IDs
// with a marker created exclusively inside the original plain worktree.
fn unborn_owner_marker(path: &Path, binding: Option<&PersistedWorktreeMeta>) -> CodeResult<u64> {
    if let Some(meta) = binding.filter(|m| m.identities.is_some()) {
        let nonce = meta.owner_marker.ok_or_else(|| {
            CodeError::Conflict("missing unborn worktree ownership marker in metadata".into())
        })?;
        let name = format!(".studio-code-owner-{nonce:016x}");
        open_workspace_file(path, &name).map_err(|err| {
            CodeError::Conflict(format!(
                "cannot verify unborn worktree ownership marker: {err}"
            ))
        })?;
        return Ok(nonce);
    }
    let nonce = RandomState::new().hash_one(path);
    let marker = path.join(format!(".studio-code-owner-{nonce:016x}"));
    FileParent::new(path, &marker, false)?.atomic_write_with(
        ReplaceTarget::CreateNew,
        |_| Ok(()),
        || {},
    )?;
    Ok(nonce)
}

impl WorktreeSupervisor {
    fn read_worktree_meta(meta_path: &Path) -> CodeResult<Option<PersistedWorktreeMeta>> {
        let raw = match std::fs::read_to_string(meta_path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let value: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|e| CodeError::Io(format!("corrupt worktree lock metadata: {e}")))?;
        let str_field = |key: &str| -> CodeResult<String> {
            value
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| CodeError::Io(format!("missing `{key}` in worktree lock metadata")))
        };
        Ok(Some(PersistedWorktreeMeta {
            handle_id: str_field("handle_id")?,
            thread_id: str_field("thread_id")?,
            workspace_id: str_field("workspace_id")?,
            repo_root: PathBuf::from(str_field("repo_root")?),
            common_dir: PathBuf::from(str_field("common_dir")?),
            worktree_path: PathBuf::from(str_field("worktree_path")?),
            git_worktree: value
                .get("git_worktree")
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(|| CodeError::Io("missing git_worktree in worktree metadata".into()))?,
            branch: str_field("branch")?,
            owner_marker: value["owner_marker"].as_u64(),
            identities: match value["version"].as_u64() {
                Some(1) => None,
                Some(2) => {
                    let read_id = |key: &str| -> CodeResult<PhysicalDirId> {
                        let [device_id, file_id]: [u64; 2] =
                            serde_json::from_value(value[key].clone()).map_err(|e| {
                                CodeError::Io(format!("invalid {key} in worktree metadata: {e}"))
                            })?;
                        Ok(PhysicalDirId { device_id, file_id })
                    };
                    Some([read_id("repo_id")?, read_id("worktree_id")?])
                }
                _ => {
                    return Err(CodeError::Io(
                        "unsupported worktree metadata version".into(),
                    ));
                }
            },
        }))
    }

    fn write_worktree_meta(
        meta_path: &Path,
        common_dir: &Path,
        record: &WorktreeRecord,
        [repo, worktree]: [PhysicalDirId; 2],
        owner_marker: Option<u64>,
    ) -> CodeResult<()> {
        if let Some(parent) = meta_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let payload = serde_json::json!({
            "version": 2,
            "owner_marker": owner_marker,
            "repo_id": [repo.device_id, repo.file_id],
            "worktree_id": [worktree.device_id, worktree.file_id],
            "handle_id": record.handle_id,
            "thread_id": record.thread_id,
            "workspace_id": record.workspace_id,
            "role_id": record.role_id,
            "repo_root": crate::path_guard::to_posix(&record.repo_root),
            "common_dir": crate::path_guard::to_posix(common_dir),
            "worktree_path": crate::path_guard::to_posix(&record.worktree_path),
            "git_worktree": record.git_worktree,
            "branch": record.branch,
            "base_ref": record.base_ref,
            "owner_pid": std::process::id(),
            "created_at_ms": record.created_at_ms,
        });
        let encoded = serde_json::to_vec_pretty(&payload)
            .map_err(|e| CodeError::Io(format!("serialize worktree metadata: {e}")))?;
        let tmp = meta_path.with_extension(format!("json.{}.tmp", std::process::id()));
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(&encoded)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, meta_path)?;
        #[cfg(unix)]
        if let Some(parent) = meta_path.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    }

    /// Creates (or re-uses) an isolated worktree for the request.
    pub fn prepare(&self, req: &PrepareWorkspaceReq) -> CodeResult<WorkspaceHandle> {
        self.prepare_bound(req, None)
    }

    /// Migrates a version-one unborn worktree after its owner independently verifies
    /// both physical directory IDs. Ordinary prepare cannot establish legacy ownership.
    pub fn rebind_legacy_unborn(
        &self,
        req: &PrepareWorkspaceReq,
        repo: PhysicalDirId,
        worktree: PhysicalDirId,
    ) -> CodeResult<WorkspaceHandle> {
        self.prepare_bound(req, Some([repo, worktree]))
    }

    fn prepare_bound(
        &self,
        req: &PrepareWorkspaceReq,
        legacy_ids: Option<[PhysicalDirId; 2]>,
    ) -> CodeResult<WorkspaceHandle> {
        if req.thread_id.trim().is_empty() {
            return Err(CodeError::InvalidArgument(
                "thread_id must not be empty".into(),
            ));
        }
        if req.root_path.as_os_str().is_empty() {
            return Err(CodeError::InvalidArgument(
                "root_path must not be empty".into(),
            ));
        }
        let repo_root = resolve_real_root(&self.git.repo_root(&req.root_path)?)?;
        let common_dir = self.canonical_common_dir(&repo_root)?;
        let key = handle_id(&req.thread_id);
        let op_mutex = self.op_lock(&key);
        let _op_guard = op_mutex.lock().unwrap_or_else(PoisonError::into_inner);
        let existing = self.lock().get(&key).cloned();
        if let Some(record) = existing {
            if legacy_ids.is_some() {
                return Err(CodeError::Conflict("worktree already bound".into()));
            }
            if !paths_same_identity(&record.repo_root, &repo_root)
                || record.workspace_id != req.workspace_id
            {
                return Err(CodeError::Conflict(
                    "thread is bound to another workspace".into(),
                ));
            }
            drop(_op_guard);
            self.verify_dispatch_worktree(&key)?;
            return Ok(handle_from_record(&record));
        }

        let root = std::path::absolute(local_path(&self.config.root)?)?;
        reject_links(&root)?;
        if root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(CodeError::PathViolation(
                "parent traversal in worktree root".into(),
            ));
        }
        let ancestor = root.ancestors().find(|p| p.exists()).ok_or_else(|| {
            CodeError::PathViolation("worktree root has no existing ancestor".into())
        })?;
        let suffix = root.strip_prefix(ancestor).map_err(|_| {
            CodeError::PathViolation("worktree root does not share prefix with ancestor".into())
        })?;
        let root = resolve_real_root(ancestor)?.join(suffix);
        if is_within(&repo_root, &root) {
            return Err(CodeError::PathViolation(
                "worktree root is inside the user repository".into(),
            ));
        }
        std::fs::create_dir_all(&root)?;
        let root_real = resolve_real_root(&root)?;

        let slug = slugify(&req.thread_id);
        let isolation_ref = format!("{ISOLATION_PREFIX}-{}", req.thread_id);
        let worktree_path = root_real.join(format!("{DIR_PREFIX}{slug}"));
        let branch = format!("{}/{}", self.config.branch_prefix, slug);
        let base_ref = self.base_ref_for(&repo_root);

        reject_links(&worktree_path)?;
        if is_within(&repo_root, &worktree_path) || is_within(&worktree_path, &repo_root) {
            return Err(CodeError::PathViolation(
                "worktree overlaps the user repository".into(),
            ));
        }

        let (wt_lock_path, wt_meta_path) =
            self.worktree_lock_and_meta_paths(&common_dir, &worktree_path);
        let wt_host_lock = try_acquire_file_lock(&wt_lock_path)
            .map_err(|e| CodeError::Io(e.to_string()))?
            .ok_or_else(|| {
                CodeError::Conflict("worktree is actively owned by another host process".into())
            })?;

        let persisted_meta = Self::read_worktree_meta(&wt_meta_path)?;
        if let Some(meta) = &persisted_meta
            && (meta.handle_id != key
                || meta.thread_id != req.thread_id
                || meta.workspace_id != req.workspace_id
                || !paths_same_identity(&meta.repo_root, &repo_root)
                || !paths_same_identity(&meta.common_dir, &common_dir)
                || !paths_same_identity(&meta.worktree_path, &worktree_path))
            && worktree_path.try_exists()?
        {
            return Err(CodeError::Conflict(
                "worktree lock metadata belongs to another thread or repository".into(),
            ));
        }

        let exists = worktree_path.try_exists()?;
        let unborn_meta = persisted_meta.as_ref().filter(|m| !m.git_worktree);
        if legacy_ids.is_some() && !(exists && unborn_meta.is_some_and(|m| m.identities.is_none()))
        {
            return Err(CodeError::Conflict(
                "rebind requires an existing legacy unborn worktree".into(),
            ));
        }
        let mut expected_ids = None;
        let git_worktree = if exists {
            if let Some(meta) = unborn_meta {
                if meta.branch != branch
                    || !self.git.check_unborn(&repo_root)?
                    || has_git_entry(&worktree_path)?
                {
                    return Err(CodeError::Conflict(
                        "unborn worktree binding changed".into(),
                    ));
                }
                expected_ids = Some(meta.identities.or(legacy_ids).ok_or_else(|| {
                    CodeError::Conflict(
                        "legacy unborn worktree requires explicit physical identity rebind".into(),
                    )
                })?);
                false
            } else if self
                .check_registration_with_branch(&repo_root, &worktree_path, Some(&branch))
                .unwrap_or(false)
            {
                true
            } else {
                return Err(CodeError::Conflict(
                    "existing directory is not this thread's worktree".into(),
                ));
            }
        } else if self.git.check_unborn(&repo_root)? {
            std::fs::create_dir(&worktree_path)?;
            false
        } else {
            let repo_mutex = self.repo_lock(&repo_root)?;
            let _repo_guard = repo_mutex.lock().unwrap_or_else(PoisonError::into_inner);
            let _repo_file_lock = self.acquire_repo_file_lock(&repo_root)?;
            self.add_worktree_branch(&repo_root, &worktree_path, &branch, &base_ref)?;
            true
        };

        let repo_dir_id = physical_dir_id(&repo_root).map_err(|e| CodeError::Io(e.to_string()))?;
        let wt_dir_id =
            physical_dir_id(&worktree_path).map_err(|e| CodeError::Io(e.to_string()))?;
        let ids = [repo_dir_id, wt_dir_id];
        if expected_ids.is_some_and(|expected| expected != ids) {
            return Err(CodeError::Conflict(
                "unborn worktree or repository physical identity changed".into(),
            ));
        }
        let owner_marker = if git_worktree {
            None
        } else {
            Some(unborn_owner_marker(
                &worktree_path,
                unborn_meta.filter(|_| exists),
            )?)
        };
        let record = WorktreeRecord {
            handle_id: key.clone(),
            isolation_ref,
            thread_id: req.thread_id.clone(),
            workspace_id: req.workspace_id.clone(),
            role_id: req.role_id.clone(),
            repo_root,
            worktree_path,
            git_worktree,
            branch,
            base_ref,
            created_at_ms: now_ms(),
        };
        Self::write_worktree_meta(&wt_meta_path, &common_dir, &record, ids, owner_marker)?;
        let handle = handle_from_record(&record);
        self.wt_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), wt_host_lock);
        self.dir_ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), (repo_dir_id, wt_dir_id));
        self.lock().insert(key, record);
        Ok(handle)
    }
}

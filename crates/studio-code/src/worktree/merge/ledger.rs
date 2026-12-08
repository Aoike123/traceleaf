use super::*;
use os_core::locks::sha256_hex;
use std::io::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MergeApplyStage {
    Prepared,
    RefUpdated,
    Committed,
}

impl MergeApplyStage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::RefUpdated => "ref_updated",
            Self::Committed => "committed",
        }
    }

    fn parse(raw: &str) -> CodeResult<Self> {
        match raw {
            "prepared" => Ok(Self::Prepared),
            "ref_updated" => Ok(Self::RefUpdated),
            "committed" => Ok(Self::Committed),
            other => Err(CodeError::Io(format!(
                "invalid merge apply ledger stage `{other}`"
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MergeApplyLedger {
    pub(super) version: u32,
    pub(super) repo_root: PathBuf,
    pub(super) common_dir: PathBuf,
    pub(super) target_branch: String,
    pub(super) target_full_ref: String,
    pub(super) old_oid: String,
    pub(super) new_oid: String,
    pub(super) checked_out_in_repo_root: bool,
    pub(super) stage: MergeApplyStage,
    pub(super) updated_at_ms: i64,
}

impl MergeApplyLedger {
    fn to_json_bytes(&self) -> CodeResult<Vec<u8>> {
        let payload = serde_json::json!({
            "version": self.version,
            "repo_root": crate::path_guard::to_posix(&self.repo_root),
            "common_dir": crate::path_guard::to_posix(&self.common_dir),
            "target_branch": self.target_branch,
            "target_full_ref": self.target_full_ref,
            "old_oid": self.old_oid,
            "new_oid": self.new_oid,
            "checked_out_in_repo_root": self.checked_out_in_repo_root,
            "stage": self.stage.as_str(),
            "updated_at_ms": self.updated_at_ms,
        });
        serde_json::to_vec_pretty(&payload)
            .map_err(|e| CodeError::Io(format!("serialize merge apply ledger: {e}")))
    }

    fn from_json_bytes(bytes: &[u8]) -> CodeResult<Self> {
        let v: serde_json::Value = serde_json::from_slice(bytes)
            .map_err(|e| CodeError::Io(format!("corrupt merge apply ledger: {e}")))?;
        let str_field = |k: &str| -> CodeResult<String> {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| CodeError::Io(format!("missing `{k}` in merge apply ledger")))
        };
        Ok(Self {
            version: u32::try_from(
                v.get("version")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(1),
            )
            .unwrap_or(1),
            repo_root: PathBuf::from(str_field("repo_root")?),
            common_dir: PathBuf::from(str_field("common_dir")?),
            target_branch: str_field("target_branch")?,
            target_full_ref: str_field("target_full_ref")?,
            old_oid: str_field("old_oid")?,
            new_oid: str_field("new_oid")?,
            checked_out_in_repo_root: v
                .get("checked_out_in_repo_root")
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(|| CodeError::Io("missing checkout state in merge ledger".into()))?,
            stage: MergeApplyStage::parse(&str_field("stage")?)?,
            updated_at_ms: v
                .get("updated_at_ms")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0),
        })
    }
}

pub(super) fn write_merge_ledger_durable(path: &Path, ledger: &MergeApplyLedger) -> CodeResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| CodeError::Io("merge apply ledger path has no parent".into()))?;
    std::fs::create_dir_all(parent)?;
    let encoded = ledger.to_json_bytes()?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(&encoded)?;
    f.flush()?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    {
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

impl WorktreeSupervisor {
    fn merge_ledger_dir(&self) -> PathBuf {
        self.locks_dir().join("merge-ledger")
    }

    pub(super) fn merge_ledger_path(&self, common_dir: &Path) -> PathBuf {
        let key = sha256_hex(normalize_path_cmp(common_dir).as_bytes());
        self.merge_ledger_dir().join(format!("{key}.json"))
    }

    fn tree_matches_commit(&self, repo: &Path, oid: &str) -> CodeResult<bool> {
        for args in [
            vec![
                "diff",
                "--cached",
                "--quiet",
                "--ignore-submodules=none",
                oid,
                "--",
            ],
            vec!["diff", "--quiet", "--ignore-submodules=none", "--"],
        ] {
            let out = self.git.run(repo, args)?;
            if out.code == 1 {
                return Ok(false);
            }
            out.into_stdout()?;
        }
        Ok(self
            .git
            .run_ok(repo, ["ls-files", "--others", "--exclude-standard", "-z"])?
            .is_empty())
    }

    fn target_oid(&self, ledger: &MergeApplyLedger) -> CodeResult<String> {
        self.git.run_ok(
            &ledger.repo_root,
            [
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{}^{{commit}}", ledger.target_full_ref),
            ],
        )
    }

    fn verify_checkout(&self, ledger: &MergeApplyLedger) -> CodeResult<()> {
        let path = find_checked_out_worktree_for_branch(
            &self.git,
            &ledger.repo_root,
            &ledger.target_branch,
        )?;
        let expected = ledger
            .checked_out_in_repo_root
            .then(|| normalize_path_cmp(&ledger.repo_root));
        if path.as_deref().map(normalize_path_cmp) != expected {
            return Err(CodeError::Conflict(
                "target branch checkout changed during merge apply".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn verify_applied(&self, ledger: &MergeApplyLedger, oid: &str) -> CodeResult<()> {
        self.verify_checkout(ledger)?;
        if self.target_oid(ledger)? != oid
            || (ledger.checked_out_in_repo_root
                && !self.tree_matches_commit(&ledger.repo_root, oid)?)
        {
            return Err(CodeError::Conflict(format!(
                "unresolved merge divergence on {}: ref, index or working tree differs from {oid}",
                ledger.target_full_ref
            )));
        }
        Ok(())
    }

    pub(super) fn reconcile_merge_ledger_file(&self, ledger_path: &Path) -> CodeResult<bool> {
        let bytes = match std::fs::read(ledger_path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        let ledger = MergeApplyLedger::from_json_bytes(&bytes)?;
        self.verify_checkout(&ledger)?;
        let mut oid = self.target_oid(&ledger)?;
        if oid != ledger.old_oid && oid != ledger.new_oid {
            return Err(CodeError::Conflict(format!(
                "unexpected merge target {} at {oid}",
                ledger.target_full_ref
            )));
        }
        // A crashed update-ref may have advanced the ref while both index and files
        // are still at the old commit. Only this fully observed state permits rollback.
        if oid == ledger.new_oid
            && oid != ledger.old_oid
            && ledger.checked_out_in_repo_root
            && !self.tree_matches_commit(&ledger.repo_root, &oid)?
            && self.tree_matches_commit(&ledger.repo_root, &ledger.old_oid)?
        {
            self.git.run_ok(
                &ledger.repo_root,
                [
                    "update-ref",
                    &ledger.target_full_ref,
                    &ledger.old_oid,
                    &ledger.new_oid,
                ],
            )?;
            oid = ledger.old_oid.clone();
        }
        self.verify_applied(&ledger, &oid)?;
        std::fs::remove_file(ledger_path)?;
        Ok(true)
    }

    /// Reconciles any incomplete Git merge apply ledgers persisted under `data_dir`.
    pub fn reconcile_merge_ledgers(&self) -> CodeResult<usize> {
        let dir = self.merge_ledger_dir();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e.into()),
        };
        let mut reconciled = 0usize;
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let ledger = MergeApplyLedger::from_json_bytes(&bytes)?;
            let repo_mutex = self.repo_lock(&ledger.repo_root)?;
            let _repo_guard = repo_mutex.lock().unwrap_or_else(PoisonError::into_inner);
            let _repo_file_lock = self.acquire_repo_file_lock(&ledger.repo_root)?;
            if self.reconcile_merge_ledger_file(&path)? {
                reconciled += 1;
            }
        }
        Ok(reconciled)
    }
}

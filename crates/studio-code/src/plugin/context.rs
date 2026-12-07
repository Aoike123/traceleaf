use std::path::Path;

use os_studio_sdk::{StudioError, StudioSessionCtx};

use crate::diff::{DiffOptions, DiffScope, MergeState};
use crate::hash::StableHasher;
use crate::path_guard::assert_within_root;

use super::CodeStudio;

impl CodeStudio {
    pub(super) fn resolve_revert_base(&self, cwd: &Path, base_ref: &str) -> String {
        let trimmed = base_ref.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("HEAD") {
            return "HEAD".to_string();
        }
        let git = self.diff_engine().git();
        if let Ok(base_oid) = git.run_ok(
            cwd,
            [
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{trimmed}^{{commit}}"),
            ],
        ) {
            let base_oid = base_oid.trim();
            if let Ok(mb) = git.run_ok(cwd, ["merge-base", "HEAD", base_oid]) {
                let mb = mb.trim();
                if !mb.is_empty() {
                    return mb.to_string();
                }
            }
            return base_oid.to_string();
        }
        "HEAD".to_string()
    }

    pub(super) fn context_state(&self, ctx: &StudioSessionCtx, cwd: &Path) -> (String, String) {
        let record = self.record(ctx);
        let (worktree_id, branch, base_ref) = match &record {
            Some(r) => (
                r.isolation_ref.clone(),
                r.branch.clone(),
                r.base_ref.clone(),
            ),
            None => (
                format!("wt-{}", ctx.thread_id),
                "HEAD".to_string(),
                "HEAD".to_string(),
            ),
        };

        let diff = self
            .diff_engine()
            .collect(
                cwd,
                &worktree_id,
                &branch,
                &base_ref,
                &DiffOptions {
                    scope: DiffScope::Worktree,
                    max_files: 200,
                    max_hunk_bytes: 0,
                },
            )
            .unwrap_or_default();

        let conflicted = self.diff_engine().conflicted_files(cwd);
        let mut hasher = StableHasher::new();
        hasher.update_str(&worktree_id);
        hasher.update_str(&branch);
        for file in &diff.files {
            hasher.update_str(&file.file_path);
            hasher.update_u64(u64::from(file.additions));
            hasher.update_u64(u64::from(file.deletions));
        }
        for path in &conflicted {
            hasher.update_str(path);
        }
        let state_hash = hasher.finish();

        let state = format!(
            "workspace={} cwd={} branch={} base={} changed_files={} +{} -{} conflicts={}",
            ctx.root_path.display(),
            cwd.display(),
            branch,
            base_ref,
            diff.files.len(),
            diff.total_additions(),
            diff.total_deletions(),
            conflicted.len()
        );
        (state, state_hash)
    }

    pub(super) fn verify_edits_sync(
        &self,
        ctx: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError> {
        let cwd = self.effective_cwd(ctx);
        let mut issues: Vec<String> = Vec::new();

        for target in targets {
            if target.trim().is_empty() {
                issues.push("empty write target".to_string());
                continue;
            }
            if let Err(err) = assert_within_root(&cwd, target) {
                issues.push(format!("{target}: {err}"));
            }
        }

        for path in self.diff_engine().conflicted_files(&cwd) {
            issues.push(format!("unresolved merge conflict in {path}"));
        }

        if let Some(record) = self.record(ctx) {
            let target_branch = self
                .supervisor
                .diff()
                .git()
                .default_branch(&record.repo_root);
            let state = self
                .supervisor
                .check_merge(&record.handle_id, &target_branch)?;
            if let MergeState::Conflicted(conflicts) = &state {
                for path in conflicts {
                    issues.push(format!(
                        "merge conflict predicted for {path} ({} → {target_branch})",
                        record.branch
                    ));
                }
            }
        }

        Ok(issues)
    }
}

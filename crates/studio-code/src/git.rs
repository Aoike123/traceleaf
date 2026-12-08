//! Blocking `git` runner built on `std::process::Command`.
//!
//! `studio-code` deliberately has **no** `tokio` dependency: the StudioPlugin surface is
//! `async_trait`, but every git operation here is short, local and bounded by an explicit
//! argument vector, so we run it inline. No shell is ever spawned (`Command::new("git")`
//! with an argv array), which removes quoting/injection as an attack surface.

use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use os_core::process::ProcessTree;

use crate::error::{CodeError, CodeResult};
use crate::path_guard::local_path;

/// Default wall-clock deadline for a single git subprocess invocation (including hooks).
pub const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Default output capture cap per stream for git invocations (32 MiB).
pub const DEFAULT_MAX_GIT_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

/// A completed git invocation.
#[derive(Clone, Debug)]
pub struct GitOutput {
    /// `true` when git exited with status 0.
    pub ok: bool,
    /// Exit code (`-1` when the process was killed by a signal).
    pub code: i32,
    /// Captured stdout (lossy UTF-8).
    pub stdout: String,
    /// Captured stderr (lossy UTF-8).
    pub stderr: String,
}

impl GitOutput {
    /// Returns stdout trimmed, or a `CodeError::Git` carrying stderr + stdout on failure.
    pub fn into_stdout(self) -> CodeResult<String> {
        if self.ok {
            Ok(self.stdout.trim_end().to_string())
        } else {
            Err(CodeError::Git(format!(
                "exit {}: {}",
                self.code,
                first_non_empty(&self.stderr, &self.stdout)
            )))
        }
    }

    /// Returns `true` when stderr/stdout contains the given marker (case-insensitive).
    pub fn mentions(&self, marker: &str) -> bool {
        let needle = marker.to_ascii_lowercase();
        self.stderr.to_ascii_lowercase().contains(&needle)
            || self.stdout.to_ascii_lowercase().contains(&needle)
    }
}

fn first_non_empty<'a>(a: &'a str, b: &'a str) -> &'a str {
    let a = a.trim();
    if a.is_empty() { b.trim() } else { a }
}

/// Which `git` binary to invoke. Injectable so unit tests can stub a fake git.
#[derive(Clone, Debug)]
pub struct GitRunner {
    #[cfg(test)]
    after_success: Option<fn(&Command) -> CodeResult<()>>,
    program: OsString,
    timeout: Duration,
    max_output_bytes: usize,
}

impl Default for GitRunner {
    fn default() -> Self {
        Self::new("git")
    }
}

impl GitRunner {
    /// Creates a runner for the given git executable name or absolute path.
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            #[cfg(test)]
            after_success: None,
            program: program.into(),
            timeout: DEFAULT_GIT_TIMEOUT,
            max_output_bytes: DEFAULT_MAX_GIT_OUTPUT_BYTES,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_completion_hook(mut self, hook: fn(&Command) -> CodeResult<()>) -> Self {
        self.after_success = Some(hook);
        self
    }

    /// Overrides the per-command wall-clock timeout (including Git hooks).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.max(Duration::from_millis(1));
        self
    }

    /// Returns the configured per-command wall-clock timeout.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Runs `git <args>` inside `cwd`, capturing stdout/stderr within a bounded deadline.
    ///
    /// Environment hardening:
    /// - `GIT_OPTIONAL_LOCKS=0` — read-only queries never take index locks;
    /// - `GIT_TERMINAL_PROMPT=0` — never block on a credential prompt;
    /// - `GCM_INTERACTIVE=never` — same, for Git Credential Manager.
    pub fn run<I, S>(&self, cwd: &Path, args: I) -> CodeResult<GitOutput>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = Command::new(&self.program);
        cmd.current_dir(local_path(cwd)?)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never");

        let out = ProcessTree::run_bounded_with_deadline(
            &mut cmd,
            self.timeout,
            self.max_output_bytes,
            None,
        )
        .map_err(|e| match e.kind() {
            ErrorKind::TimedOut => CodeError::Process(format!(
                "`{}` timed out after {:?}: {e}",
                self.program.to_string_lossy(),
                self.timeout
            )),
            ErrorKind::Interrupted => CodeError::Process(format!(
                "`{}` cancelled: {e}",
                self.program.to_string_lossy()
            )),
            _ => CodeError::Process(format!(
                "cannot run `{}`: {e}",
                self.program.to_string_lossy()
            )),
        })?;

        #[cfg(test)]
        if out.status.success()
            && let Some(hook) = self.after_success
        {
            hook(&cmd)?;
        }

        Ok(GitOutput {
            ok: out.status.success(),
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    /// Runs git and maps any non-zero exit into `CodeError::Git`.
    pub fn run_ok<I, S>(&self, cwd: &Path, args: I) -> CodeResult<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run(cwd, args)?.into_stdout()
    }

    /// Returns `Some(rev)` when `rev` resolves to a commit inside `repo`.
    pub fn rev_parse_verify(&self, repo: &Path, rev: &str) -> Option<String> {
        let args = ["rev-parse", "--verify", "--quiet", rev];
        match self.run(repo, args) {
            Ok(out) if out.ok => {
                let trimmed = out.stdout.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            _ => None,
        }
    }

    /// Best-effort default branch name: `origin/HEAD` → `main` → `master` → `HEAD`.
    pub fn default_branch(&self, repo: &Path) -> String {
        if let Ok(out) = self.run(
            repo,
            [
                "symbolic-ref",
                "--quiet",
                "--short",
                "refs/remotes/origin/HEAD",
            ],
        ) && out.ok
        {
            let trimmed = out.stdout.trim();
            if let Some(stripped) = trimmed.strip_prefix("origin/")
                && !stripped.is_empty()
            {
                return stripped.to_string();
            }
        }
        for candidate in ["main", "master"] {
            if self
                .rev_parse_verify(repo, &format!("refs/heads/{candidate}"))
                .is_some()
            {
                return candidate.to_string();
            }
        }
        "HEAD".to_string()
    }

    /// Current branch name, or `None` when the repo is in detached HEAD.
    pub fn current_branch(&self, repo: &Path) -> Option<String> {
        let out = self
            .run(repo, ["symbolic-ref", "--quiet", "--short", "HEAD"])
            .ok()?;
        if !out.ok {
            return None;
        }
        let trimmed = out.stdout.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    /// Verifies that `repo` is inside a git work tree and returns its top-level path.
    pub fn repo_root(&self, repo: &Path) -> CodeResult<std::path::PathBuf> {
        let top = self.run_ok(repo, ["rev-parse", "--show-toplevel"])?;
        if top.trim().is_empty() {
            return Err(CodeError::Git(format!(
                "not a git repository: {}",
                repo.display()
            )));
        }
        Ok(local_path(Path::new(top.trim()))?.into_owned())
    }

    pub(crate) fn check_unborn(&self, repo: &Path) -> CodeResult<bool> {
        let out = self.run(repo, ["rev-parse", "--verify", "--quiet", "HEAD"])?;
        if out.code == 1 {
            return Ok(true);
        }
        out.into_stdout().map(|_| false)
    }

    /// True when the repo has no commits yet (fresh `git init`).
    pub fn is_unborn(&self, repo: &Path) -> bool {
        self.rev_parse_verify(repo, "HEAD").is_none()
    }

    /// Lists repository-relative paths git considers untracked (forward-slash normalized).
    pub fn untracked_files(&self, repo: &Path) -> Vec<String> {
        let Ok(out) = self.run(repo, ["ls-files", "--others", "--exclude-standard", "-z"]) else {
            return Vec::new();
        };
        if !out.ok {
            return Vec::new();
        }
        out.stdout
            .split_terminator('\0')
            .map(str::to_owned)
            .collect()
    }

    /// Lists repository-relative paths with unstaged modifications.
    pub fn unstaged_files(&self, repo: &Path) -> Vec<String> {
        let Ok(out) = self.run(repo, ["diff", "--name-only", "-z"]) else {
            return Vec::new();
        };
        if !out.ok {
            return Vec::new();
        }
        split_nul(&out.stdout)
    }

    /// Lists repository-relative paths staged in the index.
    pub fn staged_files(&self, repo: &Path) -> Vec<String> {
        let Ok(out) = self.run(repo, ["diff", "--cached", "--name-only", "-z"]) else {
            return Vec::new();
        };
        if !out.ok {
            return Vec::new();
        }
        split_nul(&out.stdout)
    }

    /// Lists files currently in an unmerged (conflicted) state.
    pub fn conflicted_files(&self, repo: &Path) -> Vec<String> {
        let Ok(out) = self.run(repo, ["diff", "--name-only", "--diff-filter=U", "-z"]) else {
            return Vec::new();
        };
        if !out.ok {
            return Vec::new();
        }
        split_nul(&out.stdout)
    }

    /// Non-destructive merge probe: reports whether `source` merges cleanly into `target`.
    ///
    /// Prefers `git merge-tree --write-tree` (git >= 2.38) and falls back to the classic
    /// three-argument `git merge-tree` for older hosts.
    pub fn merge_conflicts(
        &self,
        repo: &Path,
        target: &str,
        source: &str,
    ) -> CodeResult<Vec<String>> {
        let write_tree = self.run(repo, ["merge-tree", "--write-tree", target, source])?;
        if write_tree.ok {
            return Ok(Vec::new());
        }
        let unsupported = [
            "not a valid object",
            "unknown option",
            "usage:",
            "no such option",
        ];
        if unsupported.iter().any(|marker| write_tree.mentions(marker)) {
            let base = self
                .run_ok(repo, ["merge-base", target, source])
                .unwrap_or_default();
            let base = base.trim().to_string();
            if base.is_empty() {
                return Err(CodeError::Git(format!(
                    "cannot compute merge-base for {target} / {source}"
                )));
            }
            let classic = self.run(repo, ["merge-tree", base.as_str(), target, source])?;
            if !classic.ok {
                return Err(CodeError::Git(format!(
                    "classic merge-tree failed (exit {}): {}",
                    classic.code,
                    first_non_empty(&classic.stderr, &classic.stdout)
                )));
            }
            let conflicts = parse_classic_merge_tree(&classic.stdout);
            if conflicts.is_empty() {
                return Err(CodeError::Git(format!(
                    "merge probe failed without conflict detail: {}",
                    first_non_empty(&classic.stderr, &classic.stdout)
                )));
            }
            return Ok(conflicts);
        }
        let conflicts = parse_write_tree_conflicts(&write_tree.stdout, &write_tree.stderr);
        if write_tree.code != 1 || conflicts.is_empty() {
            return Err(CodeError::Git(format!(
                "merge-tree failed (exit {}): {}",
                write_tree.code,
                first_non_empty(&write_tree.stderr, &write_tree.stdout)
            )));
        }
        Ok(conflicts)
    }
}

/// Splits NUL-delimited git output into trimmed path entries.
pub fn split_nul(raw: &str) -> Vec<String> {
    raw.split('\0')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('\\', "/"))
        .collect()
}

/// Extracts conflicted paths from classic `git merge-tree` output (`changed in both` blocks).
pub fn parse_classic_merge_tree(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_conflict = false;
    for line in raw.lines() {
        // Section headers are unindented; body rows are indented.
        if !line.starts_with(' ') && !line.starts_with('+') && !line.starts_with('-') {
            let header = line.trim();
            in_conflict = header.starts_with("changed in both")
                || header.starts_with("added in both")
                || header.starts_with("removed in both");
            continue;
        }
        if !in_conflict {
            continue;
        }
        // Rows look like `  base   100644 <sha> <path>`; the path is the last field.
        if let Some(path) = line.split_whitespace().last()
            && path.len() > 1
        {
            push_unique(&mut out, path);
        }
    }
    out
}

/// Extracts conflicted paths from `git merge-tree --write-tree` output.
///
/// Layout (git >= 2.38):
/// ```text
/// <OID of toplevel tree>\n<mode> <object> <stage>\t<path>\0<mode> <object> <stage>\t<path>\0...
/// ```
/// so the path is always the field after the last TAB of an entry. Entries without a
/// TAB (the tree OID line, informational messages) are ignored.
pub fn parse_write_tree_conflicts(stdout: &str, stderr: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let chunks: Vec<&str> = if stdout.contains('\0') {
        stdout.split('\0').collect()
    } else {
        stdout.lines().collect()
    };
    for chunk in chunks {
        for line in chunk.lines() {
            if let Some(path) = line.rsplit('\t').next() {
                let trimmed = path.trim();
                if trimmed.is_empty() || is_oid_like(trimmed) {
                    continue;
                }
                if line.contains('\t') {
                    push_unique(&mut out, trimmed);
                }
            }
        }
    }
    for line in stderr.lines() {
        // Tolerate older / alternative renderings that report conflicts on stderr.
        if let Some(idx) = line.find("Merge conflict in ") {
            let path = line[idx + "Merge conflict in ".len()..].trim();
            if !path.is_empty() && !is_oid_like(path) {
                push_unique(&mut out, path);
            }
        }
    }
    out
}

fn is_oid_like(value: &str) -> bool {
    value.len() >= 7 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn push_unique(out: &mut Vec<String>, value: &str) {
    let normalized = value.replace('\\', "/");
    if !out.contains(&normalized) {
        out.push(normalized);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_nul_filters_and_normalizes() {
        let raw = "a\\b.rs\0\0c.rs\0";
        assert_eq!(
            split_nul(raw),
            vec!["a/b.rs".to_string(), "c.rs".to_string()]
        );
    }

    #[test]
    fn classic_merge_tree_parsing_extracts_paths() {
        let raw = "\
changed in both
  base   100644 abc1234 src/lib.rs
  our    100644 def5678 src/lib.rs
  their  100644 9876543 src/lib.rs
merged
  result 100644 1111111 other.rs
";
        assert_eq!(
            parse_classic_merge_tree(raw),
            vec!["src/lib.rs".to_string()]
        );
    }
    #[test]
    fn write_tree_conflicts_extract_tab_delimited_paths() {
        let stdout = concat!(
            "0123456789abcdef0123456789abcdef01234567\n",
            "100644 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1\tsrc/a.rs\0",
            "100644 bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb 2\tsrc/a.rs\0",
            "100644 cccccccccccccccccccccccccccccccccccccccc 3\tsrc/b.rs\0",
        );
        let parsed = parse_write_tree_conflicts(stdout, "");
        assert_eq!(parsed, vec!["src/a.rs".to_string(), "src/b.rs".to_string()]);
    }

    #[test]
    fn write_tree_conflicts_tolerate_line_form_and_oid_only_output() {
        assert!(parse_write_tree_conflicts("0123456789abcdef\n", "").is_empty());
        assert!(parse_write_tree_conflicts("", "").is_empty());
        let line_form = "100644 aaaa 1\tsrc/c.rs\n100644 bbbb 2\tsrc/c.rs\n";
        assert_eq!(
            parse_write_tree_conflicts(line_form, ""),
            vec!["src/c.rs".to_string()]
        );
    }

    #[test]
    fn write_tree_conflicts_read_stderr_fallback() {
        let parsed = parse_write_tree_conflicts("", "Merge conflict in src/d.rs\n");
        assert_eq!(parsed, vec!["src/d.rs".to_string()]);
    }

    #[test]
    fn git_output_error_prefers_stderr() {
        let out = GitOutput {
            ok: false,
            code: 128,
            stdout: "noise".into(),
            stderr: "fatal: not a git repository".into(),
        };
        let err = out.into_stdout().unwrap_err();
        assert!(err.to_string().contains("fatal: not a git repository"));
    }

    #[test]
    fn missing_git_binary_is_a_process_error() {
        let runner = GitRunner::new("meridian-definitely-not-a-real-git-binary");
        let err = runner.run(Path::new("."), ["--version"]).unwrap_err();
        assert_eq!(err.kind(), "process_failed");
    }

    #[test]
    fn hung_git_invocation_fails_cleanly_at_deadline() {
        #[cfg(windows)]
        let (prog, args) = ("cmd", ["/C", "ping -n 30 127.0.0.1 >nul"]);
        #[cfg(not(windows))]
        let (prog, args) = ("sh", ["-c", "sleep 30"]);

        let runner = GitRunner::new(prog).with_timeout(Duration::from_millis(120));
        let started = std::time::Instant::now();
        let err = runner.run(Path::new("."), args).unwrap_err();
        assert_eq!(err.kind(), "process_failed");
        assert!(
            err.to_string().contains("timed out"),
            "unexpected error message: {err}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

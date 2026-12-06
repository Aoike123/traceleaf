//! End-to-end tests against real, isolated temporary git repositories.
//!
//! Every fixture removes its temporary directories on `Drop`, and every worktree root is
//! a dedicated OS directory — the user repository is asserted to stay 100% clean
//! (Exit Gate #4: no `.meridian/`, no `.vw/`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use os_studio_sdk::{PrepareWorkspaceReq, StudioPlugin, StudioSessionCtx, ToolCall};
use serde_json::json;

use crate::attention::RecordingAttention;
use crate::diff::{DiffOptions, DiffScope};
use crate::error::CodeError;
use crate::git::GitRunner;
use crate::plugin::CodeStudio;
use crate::worktree::{
    ReleaseOutcome, WorktreeConfig, WorktreeSupervisor, list_user_visible_entries,
    scan_for_hidden_state,
};

/// Blocking executor for the async trait methods under test.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::sync::Arc as StdArc;
    use std::task::{Context, Poll, Wake, Waker};

    struct NoopWake;
    impl Wake for NoopWake {
        fn wake(self: StdArc<Self>) {}
    }

    let waker = Waker::from(StdArc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

/// Temporary directory that always cleans itself up.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "meridian-code-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self {
            path: std::fs::canonicalize(&path).expect("canonicalize temp dir"),
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A git repository with a deterministic identity and one initial commit.
struct TempRepo {
    root: TempDir,
    git: GitRunner,
}

impl TempRepo {
    fn new(tag: &str) -> Self {
        let root = TempDir::new(tag);
        let git = GitRunner::default();
        git.run_ok(root.path(), ["init", "--initial-branch=main"])
            .or_else(|_| git.run_ok(root.path(), ["init"]))
            .expect("git init");
        git.run_ok(
            root.path(),
            ["config", "user.email", "meridian@example.invalid"],
        )
        .expect("git config email");
        git.run_ok(root.path(), ["config", "user.name", "Meridian Test"])
            .expect("git config name");
        git.run_ok(root.path(), ["config", "commit.gpgsign", "false"])
            .expect("git config gpgsign");
        Self { root, git }
    }

    fn path(&self) -> &Path {
        self.root.path()
    }

    fn write(&self, rel: &str, content: &str) {
        let target = self.path().join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&target, content).expect("write file");
    }

    fn commit_all(&self, message: &str) {
        self.git
            .run_ok(self.path(), ["add", "-A"])
            .expect("git add");
        self.git
            .run_ok(self.path(), ["commit", "-m", message])
            .expect("git commit");
    }
}

fn prepare_req(repo: &Path, thread_id: &str) -> PrepareWorkspaceReq {
    PrepareWorkspaceReq {
        workspace_id: "ws-test".to_string(),
        root_path: repo.to_path_buf(),
        thread_id: thread_id.to_string(),
        role_id: "architect".to_string(),
    }
}

fn session_ctx(repo: &Path, thread_id: &str) -> StudioSessionCtx {
    StudioSessionCtx {
        studio_id: "code".to_string(),
        workspace_id: "ws-test".to_string(),
        root_path: repo.to_path_buf(),
        thread_id: thread_id.to_string(),
        role_id: "architect".to_string(),
        focus_json: None,
    }
}

fn supervisor(worktree_root: &Path) -> WorktreeSupervisor {
    WorktreeSupervisor::new(
        GitRunner::default(),
        WorktreeConfig {
            root: worktree_root.to_path_buf(),
            ..Default::default()
        },
    )
}

fn studio(worktree_root: &Path) -> CodeStudio {
    CodeStudio::with_config(
        GitRunner::default(),
        WorktreeConfig {
            root: worktree_root.to_path_buf(),
            ..Default::default()
        },
    )
}

fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: "call-1".to_string(),
        name: name.to_string(),
        arguments,
    }
}

fn assert_no_hidden_state(root: &Path) {
    let found = scan_for_hidden_state(root, 5_000);
    assert!(
        found.is_empty(),
        "Exit Gate #4 violated — hidden Meridian state found in {}: {found:?}",
        root.display()
    );
}

#[test]
fn path_escapes_are_rejected_by_every_file_tool() {
    let repo = TempRepo::new("escape");
    repo.write("a.txt", "a\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("escape-root");

    let studio = studio(wt_root.path());
    let ctx = session_ctx(repo.path(), "thr-e");
    block_on(studio.prepare_workspace(prepare_req(repo.path(), "thr-e"))).expect("prepare");
    let cwd = studio.supervisor().effective_cwd("thr-e", repo.path());

    let bad_inputs = [
        "../escape.txt",
        "a/../../escape.txt",
        "bad\0file.txt",
        r"\\srv\share\x",
    ];
    for bad in bad_inputs {
        let read = crate::tools::read_file(&cwd, bad, None, None, None);
        assert!(
            matches!(read, Err(CodeError::PathViolation(_))),
            "read {bad}"
        );

        let write = crate::tools::write_file(&cwd, bad, "x", true);
        assert!(
            matches!(write, Err(CodeError::PathViolation(_))),
            "write {bad}"
        );

        let edit = crate::tools::edit_file(&cwd, bad, "x", "y", false);
        assert!(
            matches!(edit, Err(CodeError::PathViolation(_))),
            "edit {bad}"
        );
    }

    // And through the plugin surface, which reports structured errors instead of throwing.
    let res =
        block_on(studio.call_tool(&ctx, call("code_read", json!({ "path": "../escape.txt" }))))
            .expect("call_tool returns a result");
    assert!(!res.ok);
    assert_eq!(res.content[0]["kind"], "path_violation");
    assert_eq!(res.content[0]["tool"], "code_read");
}

#[test]
fn shell_tool_runs_inside_the_worktree() {
    let repo = TempRepo::new("shell");
    repo.write("a.txt", "a\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("shell-root");

    let studio = studio(wt_root.path());
    let ctx = session_ctx(repo.path(), "thr-sh");
    let handle =
        block_on(studio.prepare_workspace(prepare_req(repo.path(), "thr-sh"))).expect("prepare");

    let (program, _) = crate::pty::default_shell();
    let res = block_on(studio.call_tool(
        &ctx,
        call(
            "code_shell",
            json!({ "command": "echo meridian-shell-ok", "timeout_secs": 30 }),
        ),
    ))
    .expect("shell");

    assert_eq!(res.content[0]["backend"], "command-pipes");
    assert!(
        res.content[0]["stdout"]
            .as_str()
            .unwrap_or_default()
            .contains("meridian-shell-ok"),
        "shell output missing: {}",
        res.content[0]
    );
    assert!(
        res.content[0]["cwd"]
            .as_str()
            .unwrap_or_default()
            .contains("wt-"),
        "shell must run inside the worktree, got {}",
        res.content[0]["cwd"]
    );
    assert!(handle.effective_cwd.is_dir());
    assert!(!program.is_empty());
    assert_no_hidden_state(repo.path());
}

#[test]
fn shell_tool_rejects_escaping_cwd() {
    let repo = TempRepo::new("shell-guard");
    repo.write("a.txt", "a\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("shell-guard-root");

    let studio = studio(wt_root.path());
    let ctx = session_ctx(repo.path(), "thr-sg");
    block_on(studio.prepare_workspace(prepare_req(repo.path(), "thr-sg"))).expect("prepare");

    let res = block_on(studio.call_tool(
        &ctx,
        call(
            "code_shell",
            json!({ "command": "echo hi", "cwd": "../.." }),
        ),
    ))
    .unwrap_err();
    assert!(matches!(res, os_studio_sdk::StudioError::Validation(_)));
}

#[test]
fn link_components_and_dangling_links_cannot_open_or_create_external_files() {
    let repo = TempRepo::new("link");
    let outside = TempDir::new("link-target");
    let dir = outside.path().join("sub");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("existing"), "outside").unwrap();
    let link = repo.path().join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_dir(&dir, &link) {
        if matches!(e.raw_os_error(), Some(5 | 1314)) {
            return;
        }
        panic!("creating test symlink: {e}");
    }
    assert!(crate::tools::write_file(repo.path(), "link/new", "no", true).is_err());
    assert!(crate::tools::edit_file(repo.path(), "link/existing", "outside", "no", false).is_err());
    assert!(
        crate::diff::DiffEngine::default()
            .collect(repo.path(), "wt", "main", "HEAD", &DiffOptions::default())
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("existing")).unwrap(),
        "outside"
    );
    std::fs::remove_file(dir.join("existing")).unwrap();
    std::fs::remove_dir(&dir).unwrap();
    assert!(crate::tools::write_file(repo.path(), "link/new", "no", true).is_err());
    assert!(!dir.exists());
    let dangling_file = repo.path().join("dangling");
    let missing = outside.path().join("never-created");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&missing, &dangling_file).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&missing, &dangling_file).unwrap();
    assert!(crate::tools::write_file(repo.path(), "dangling", "no", true).is_err());
    assert!(!missing.exists());
}

mod changes;
mod worktrees;

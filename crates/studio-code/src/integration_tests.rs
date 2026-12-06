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
fn worktree_is_created_under_the_dedicated_os_root() {
    let repo = TempRepo::new("wt-create");
    repo.write("README.md", "hello\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("wt-root");

    let sup = supervisor(wt_root.path());
    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-a"))
        .expect("prepare");

    assert_eq!(handle.handle_id, "code:thr-a");
    assert_eq!(handle.isolation_ref, "wt-thr-a");
    assert!(handle.effective_cwd.is_dir(), "worktree dir must exist");
    assert!(
        handle
            .effective_cwd
            .canonicalize()
            .unwrap()
            .starts_with(wt_root.path()),
        "worktree must live under the dedicated OS root, got {}",
        handle.effective_cwd.display()
    );
    assert!(handle.effective_cwd.join("README.md").is_file());
    assert!(handle.effective_cwd.join(".git").exists());

    let record = sup.record("code:thr-a").expect("record");
    assert!(record.branch.starts_with("meridian/wt/"));
    assert_eq!(record.base_ref, "main");

    // The worktree is registered with git itself.
    let listed = GitRunner::default()
        .run_ok(repo.path(), ["worktree", "list"])
        .expect("git worktree list");
    let worktree_name = record
        .worktree_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    assert!(
        listed.contains(&worktree_name),
        "worktree `{worktree_name}` not registered: {listed}"
    );

    // Preparing twice is idempotent.
    let again = sup
        .prepare(&prepare_req(repo.path(), "thr-a"))
        .expect("prepare again");
    assert_eq!(again.effective_cwd, handle.effective_cwd);

    assert_no_hidden_state(repo.path());
}

#[test]
fn two_threads_get_isolated_worktrees() {
    let repo = TempRepo::new("wt-iso");
    repo.write("src/lib.rs", "pub fn one() {}\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("wt-iso-root");

    let sup = supervisor(wt_root.path());
    let a = sup
        .prepare(&prepare_req(repo.path(), "thr-a"))
        .expect("prepare a");
    let b = sup
        .prepare(&prepare_req(repo.path(), "thr-b"))
        .expect("prepare b");
    assert_ne!(a.effective_cwd, b.effective_cwd);

    std::fs::write(
        a.effective_cwd.join("src/lib.rs"),
        "pub fn one() {}\n// A\n",
    )
    .unwrap();
    std::fs::write(
        b.effective_cwd.join("src/lib.rs"),
        "pub fn one() {}\n// B\n",
    )
    .unwrap();

    let a_body = std::fs::read_to_string(a.effective_cwd.join("src/lib.rs")).unwrap();
    let b_body = std::fs::read_to_string(b.effective_cwd.join("src/lib.rs")).unwrap();
    assert!(a_body.contains("// A") && !a_body.contains("// B"));
    assert!(b_body.contains("// B") && !b_body.contains("// A"));

    // The user's repository is untouched.
    let original = std::fs::read_to_string(repo.path().join("src/lib.rs")).unwrap();
    assert_eq!(original, "pub fn one() {}\n");

    assert_no_hidden_state(repo.path());
    assert_no_hidden_state(&a.effective_cwd);
    assert_no_hidden_state(&b.effective_cwd);
}

#[test]
fn edit_produces_a_parsable_diff() {
    let repo = TempRepo::new("diff");
    repo.write("src/a.rs", "one\ntwo\nthree\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("diff-root");

    let sup = supervisor(wt_root.path());
    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-diff"))
        .expect("prepare");
    let wt = handle.effective_cwd.clone();

    std::fs::write(wt.join("src/a.rs"), "one\nTWO\nthree\nfour\n").unwrap();

    let diff = sup
        .diff()
        .collect(
            &wt,
            "wt-thr-diff",
            "meridian/wt/thr-diff",
            "main",
            &DiffOptions {
                scope: DiffScope::Worktree,
                ..Default::default()
            },
        )
        .expect("collect diff");

    assert!(!diff.is_empty());
    let file = diff
        .files
        .iter()
        .find(|f| f.file_path == "src/a.rs")
        .expect("src/a.rs in diff");
    assert_eq!(file.additions, 2, "two added lines");
    assert_eq!(file.deletions, 1, "one deleted line");
    assert!(file.hunk.contains("@@"));
    assert!(file.hunk.contains("+TWO"));
    assert!(file.hunk.contains("-two"));
    assert_eq!(diff.total_additions(), 2);
    assert_eq!(diff.total_deletions(), 1);
    assert_eq!(file.to_json()["status"], "modified");
}

#[test]
fn untracked_file_appears_as_added_in_the_diff() {
    let repo = TempRepo::new("diff-untracked");
    repo.write("keep.txt", "keep\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("diff-untracked-root");

    let sup = supervisor(wt_root.path());
    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-u"))
        .expect("prepare");
    let wt = handle.effective_cwd.clone();
    std::fs::write(wt.join("new.txt"), "a\nb\n").unwrap();

    let diff = sup
        .diff()
        .collect(&wt, "wt-u", "b", "main", &DiffOptions::default())
        .expect("collect");
    let file = diff
        .files
        .iter()
        .find(|f| f.file_path == "new.txt")
        .expect("untracked file present");
    assert_eq!(file.status.as_str(), "added");
    assert_eq!(file.additions, 2);
    assert!(file.hunk.starts_with("@@ -0,0"));
}

#[test]
fn revert_restores_a_single_file_and_leaves_others_alone() {
    let repo = TempRepo::new("revert");
    repo.write("src/a.rs", "original-a\n");
    repo.write("src/b.rs", "original-b\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("revert-root");

    let sup = supervisor(wt_root.path());
    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-r"))
        .expect("prepare");
    let wt = handle.effective_cwd.clone();
    let original_a = std::fs::read(wt.join("src/a.rs")).unwrap();

    std::fs::write(wt.join("src/a.rs"), "mutated-a\n").unwrap();
    std::fs::write(wt.join("src/b.rs"), "mutated-b\n").unwrap();

    let report = sup
        .diff()
        .revert_file(&wt, "main", "src/a.rs")
        .expect("revert a.rs");
    assert_eq!(report.file_path, "src/a.rs");
    assert_eq!(report.outcome.as_str(), "restored");
    assert!(report.tracked_in_base);

    assert_eq!(std::fs::read(wt.join("src/a.rs")).unwrap(), original_a);
    assert_eq!(
        std::fs::read_to_string(wt.join("src/b.rs")).unwrap(),
        "mutated-b\n",
        "revert must be single-file scoped"
    );

    // The other file is still dirty in the diff.
    let diff = sup
        .diff()
        .collect(&wt, "wt-r", "b", "main", &DiffOptions::default())
        .expect("collect");
    let paths: Vec<&str> = diff.files.iter().map(|f| f.file_path.as_str()).collect();
    assert_eq!(paths, vec!["src/b.rs"]);
}

#[test]
fn revert_removes_a_file_that_did_not_exist_in_base() {
    let repo = TempRepo::new("revert-added");
    repo.write("keep.txt", "keep\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("revert-added-root");

    let sup = supervisor(wt_root.path());
    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-ra"))
        .expect("prepare");
    let wt = handle.effective_cwd.clone();
    std::fs::write(wt.join("scratch.txt"), "temp\n").unwrap();

    let report = sup
        .diff()
        .revert_file(&wt, "main", "scratch.txt")
        .expect("revert");
    assert_eq!(report.outcome.as_str(), "removed_added");
    assert!(!report.tracked_in_base);
    assert!(!wt.join("scratch.txt").exists());
}

#[test]
fn revert_rejects_paths_that_escape_the_worktree() {
    let repo = TempRepo::new("revert-guard");
    repo.write("a.txt", "a\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("revert-guard-root");

    let sup = supervisor(wt_root.path());
    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-rg"))
        .expect("prepare");
    let wt = handle.effective_cwd.clone();

    for bad in [
        "../escape.txt",
        "..\\escape.txt",
        "bad\0file.txt",
        r"\\srv\share\x",
    ] {
        let err = sup.diff().revert_file(&wt, "main", bad).unwrap_err();
        assert_eq!(err.kind(), "path_violation", "input {bad}");
    }
    assert_eq!(
        sup.diff().revert_file(&wt, "main", ".").unwrap_err().kind(),
        "invalid_argument"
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
fn release_prunes_the_worktree_without_touching_the_user_repo() {
    let repo = TempRepo::new("release");
    repo.write("src/a.rs", "a\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("release-root");

    let sup = supervisor(wt_root.path());
    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-rel"))
        .expect("prepare");
    let wt = handle.effective_cwd.clone();
    assert!(wt.is_dir());

    let outcome = sup.release("code:thr-rel").expect("release");
    assert_eq!(outcome, ReleaseOutcome::Removed);
    assert!(!wt.exists(), "worktree directory must be gone");
    assert!(sup.record("code:thr-rel").is_none());
    assert_eq!(
        sup.release("code:thr-rel").expect("idempotent"),
        ReleaseOutcome::NotFound
    );

    // The user repo keeps exactly its original visible entries.
    assert_eq!(
        list_user_visible_entries(repo.path()),
        vec!["src".to_string()]
    );
    assert_no_hidden_state(repo.path());
}

#[test]
fn dirty_worktree_is_preserved_on_release() {
    let repo = TempRepo::new("release-dirty");
    repo.write("a.txt", "a\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("release-dirty-root");

    let sup = supervisor(wt_root.path());
    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-dirty"))
        .expect("prepare");
    std::fs::write(handle.effective_cwd.join("a.txt"), "changed\n").unwrap();

    let outcome = sup.release("code:thr-dirty").expect("release");
    assert_eq!(outcome, ReleaseOutcome::KeptDirty);
    assert!(
        handle.effective_cwd.join("a.txt").is_file(),
        "dirty work must survive"
    );
}

#[test]
fn full_cycle_never_creates_meridian_or_vw_state_in_the_user_workspace() {
    let repo = TempRepo::new("exit-gate-4");
    repo.write("src/main.rs", "fn main() {}\n");
    repo.write("Cargo.toml", "[package]\nname = \"demo\"\n");
    repo.commit_all("init");

    let before = list_user_visible_entries(repo.path());
    let wt_root = TempDir::new("exit-gate-4-root");

    let studio = studio(wt_root.path());
    let ctx = session_ctx(repo.path(), "thr-gate");

    let tools = block_on(studio.list_tools(&ctx)).expect("list_tools");
    assert_eq!(tools.len(), 7);

    block_on(studio.prepare_workspace(prepare_req(repo.path(), "thr-gate"))).expect("prepare");

    let wrote = block_on(studio.call_tool(
        &ctx,
        call(
            "code_write",
            json!({ "path": "src/main.rs", "content": "fn main() { println!(\"hi\"); }\n" }),
        ),
    ))
    .expect("write");
    assert!(wrote.ok);
    assert_eq!(wrote.wrote_targets, vec!["src/main.rs".to_string()]);

    let context = block_on(studio.render_context(&ctx)).expect("render_context");
    assert!(context.state.contains("changed_files=1"));
    assert_eq!(context.state_hash.len(), 32);

    let issues = block_on(studio.verify_edits(&ctx, &["src/main.rs".to_string()])).expect("verify");
    let blocking: Vec<&String> = issues
        .iter()
        .filter(|i| i.contains("../escape.txt"))
        .collect();
    assert!(blocking.is_empty(), "unexpected issues: {issues:?}");
    let bad_issues = block_on(studio.verify_edits(&ctx, &["../escape.txt".to_string()]))
        .expect("verify with escape");
    assert_eq!(bad_issues.len(), 1);
    assert!(bad_issues[0].contains("../escape.txt"));

    let diff = block_on(studio.call_tool(&ctx, call("code_diff", json!({ "scope": "worktree" }))))
        .expect("diff");
    assert!(diff.ok);
    assert_eq!(diff.content[0]["files"][0]["file_path"], "src/main.rs");

    let denied = block_on(studio.call_tool(
        &ctx,
        call("code_diff", json!({ "revert_path": "src/main.rs" })),
    ))
    .unwrap();
    assert!(!denied.ok);
    assert!(
        tools
            .iter()
            .find(|t| t.name == "code_revert")
            .unwrap()
            .is_write
    );
    let reverted =
        block_on(studio.call_tool(&ctx, call("code_revert", json!({"path":"src/main.rs"}))))
            .expect("revert");
    assert!(reverted.ok);
    assert_eq!(reverted.content[0]["revert"]["outcome"], "restored");
    assert_eq!(reverted.wrote_targets, vec!["src/main.rs".to_string()]);

    block_on(studio.release_workspace("code:thr-gate")).expect("release");

    let after = list_user_visible_entries(repo.path());
    assert_eq!(
        before, after,
        "user workspace must be byte-identical in structure"
    );
    assert_no_hidden_state(repo.path());
    assert_eq!(
        std::fs::read_to_string(repo.path().join("src/main.rs")).unwrap(),
        "fn main() {}\n",
        "the user's file must never be mutated by a worktree task"
    );
}

#[test]
fn merge_conflict_is_predicted_and_reported_to_attention() {
    let repo = TempRepo::new("conflict");
    repo.write("src/a.rs", "base\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("conflict-root");

    let attention = Arc::new(RecordingAttention::new());
    let sup = WorktreeSupervisor::new(
        GitRunner::default(),
        WorktreeConfig {
            root: wt_root.path().to_path_buf(),
            ..Default::default()
        },
    )
    .with_attention(attention.clone());

    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-c"))
        .expect("prepare");
    let record = sup.record(&handle.handle_id).expect("record");

    // Divergent edits to the same line on both sides.
    std::fs::write(handle.effective_cwd.join("src/a.rs"), "worktree-side\n").unwrap();
    sup.diff()
        .git()
        .run_ok(&handle.effective_cwd, ["commit", "-am", "worktree change"])
        .expect("commit worktree");

    std::fs::write(repo.path().join("src/a.rs"), "main-side\n").unwrap();
    sup.diff()
        .git()
        .run_ok(repo.path(), ["commit", "-am", "main change"])
        .expect("commit main");

    let state = sup
        .check_merge(&handle.handle_id, "main")
        .expect("merge check");
    assert!(
        matches!(state, crate::diff::MergeState::Conflicted(_)),
        "expected a predicted conflict, got {state:?}"
    );
    assert!(state.conflicts().iter().any(|p| p == "src/a.rs"));
    assert_eq!(attention.len(), 1);
    assert_eq!(
        attention.items()[0].id,
        format!("code:merge:{}", record.isolation_ref)
    );
    assert_no_hidden_state(repo.path());
}

#[test]
fn clean_merge_probe_reports_no_conflicts() {
    let repo = TempRepo::new("clean-merge");
    repo.write("src/a.rs", "base\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("clean-merge-root");

    let attention = Arc::new(RecordingAttention::new());
    let sup = WorktreeSupervisor::new(
        GitRunner::default(),
        WorktreeConfig {
            root: wt_root.path().to_path_buf(),
            ..Default::default()
        },
    )
    .with_attention(attention.clone());

    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-cm"))
        .expect("prepare");
    std::fs::write(handle.effective_cwd.join("src/b.rs"), "new file\n").unwrap();
    sup.diff()
        .git()
        .run_ok(&handle.effective_cwd, ["add", "-A"])
        .expect("add");
    sup.diff()
        .git()
        .run_ok(&handle.effective_cwd, ["commit", "-m", "add b"])
        .expect("commit");

    let state = sup
        .check_merge(&handle.handle_id, "main")
        .expect("merge check");
    assert!(state.is_clean(), "expected clean merge, got {state:?}");
    assert!(state.conflicts().is_empty());
    assert_eq!(state.kind(), "clean");
    assert!(
        attention.is_empty(),
        "clean merges must not raise attention"
    );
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
fn worktree_tool_actions_are_wired() {
    let repo = TempRepo::new("wt-tool");
    repo.write("a.txt", "a\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("wt-tool-root");

    let studio = studio(wt_root.path());
    let ctx = session_ctx(repo.path(), "thr-tool");

    let status_before =
        block_on(studio.call_tool(&ctx, call("code_worktree", json!({ "action": "status" }))))
            .expect("status before");
    assert!(!status_before.ok, "no worktree yet → structured error");
    assert_eq!(status_before.content[0]["kind"], "not_found");

    let prepared =
        block_on(studio.call_tool(&ctx, call("code_worktree", json!({ "action": "prepare" }))))
            .expect("prepare");
    assert!(prepared.ok);
    assert_eq!(prepared.content[0]["handle_id"], "code:thr-tool");

    let status =
        block_on(studio.call_tool(&ctx, call("code_worktree", json!({ "action": "status" }))))
            .expect("status");
    assert!(status.ok);
    assert_eq!(status.content[0]["dirty"], false);

    let list = block_on(studio.call_tool(&ctx, call("code_worktree", json!({ "action": "list" }))))
        .expect("list");
    assert_eq!(
        list.content[0]["worktrees"].as_array().map(Vec::len),
        Some(1)
    );

    let released =
        block_on(studio.call_tool(&ctx, call("code_worktree", json!({ "action": "release" }))))
            .expect("release");
    assert!(released.ok);
    assert_eq!(released.content[0]["outcome"], "removed");

    let unknown =
        block_on(studio.call_tool(&ctx, call("code_worktree", json!({ "action": "teleport" }))))
            .expect("unknown action");
    assert!(!unknown.ok);
    assert_eq!(unknown.content[0]["kind"], "invalid_argument");

    assert_no_hidden_state(repo.path());
}

#[test]
fn unborn_repository_preserves_files_after_prepare_write_release() {
    let repo = TempRepo::new("unborn");
    let wt_root = TempDir::new("unborn-root");

    let sup = supervisor(wt_root.path());
    let handle = sup
        .prepare(&prepare_req(repo.path(), "thr-unborn"))
        .expect("prepare");
    assert!(handle.effective_cwd.is_dir());
    crate::tools::write_file(&handle.effective_cwd, "draft.txt", "user draft", true).unwrap();
    assert_eq!(
        sup.release(&handle.handle_id).unwrap(),
        ReleaseOutcome::KeptDirty
    );
    assert_eq!(
        std::fs::read_to_string(handle.effective_cwd.join("draft.txt")).unwrap(),
        "user draft"
    );
    assert_no_hidden_state(repo.path());
}

#[test]
fn non_git_root_is_rejected() {
    let plain = TempDir::new("not-a-repo");
    let wt_root = TempDir::new("not-a-repo-root");
    let sup = supervisor(wt_root.path());
    let err = sup
        .prepare(&prepare_req(plain.path(), "thr-x"))
        .unwrap_err();
    assert_eq!(err.kind(), "git_failed");
}

#[test]
fn empty_thread_id_is_rejected() {
    let repo = TempRepo::new("empty-thread");
    repo.write("a.txt", "a\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("empty-thread-root");
    let sup = supervisor(wt_root.path());
    let mut req = prepare_req(repo.path(), "");
    req.thread_id = "   ".to_string();
    assert_eq!(sup.prepare(&req).unwrap_err().kind(), "invalid_argument");
}

#[test]
fn reserved_workspace_segments_and_in_project_worktree_roots_are_rejected_before_creation() {
    let repo = TempRepo::new("reserved");
    for path in [".meridian/state", "nested/.VW/config", "deep/.MeRiDiAn"] {
        assert!(crate::tools::write_file(repo.path(), path, "secret", true).is_err());
        assert!(crate::tools::edit_file(repo.path(), path, "a", "b", false).is_err());
        assert!(!repo.path().join(path).exists());
    }
    let inside = repo.path().join("nested/worktrees");
    assert!(
        supervisor(&inside)
            .prepare(&prepare_req(repo.path(), "thread"))
            .is_err()
    );
    assert!(!repo.path().join("nested").exists());
}

#[test]
fn status_failure_preserves_files_even_when_dirty_removal_is_configured() {
    let repo = TempRepo::new("unverified");
    repo.write("readme", "ok");
    repo.commit_all("initial");
    let root = TempDir::new("unverified-root");
    let sup = WorktreeSupervisor::new(
        GitRunner::default(),
        WorktreeConfig {
            root: root.path().into(),
            keep_dirty_on_release: false,
            ..Default::default()
        },
    );
    let h = sup.prepare(&prepare_req(repo.path(), "thread")).unwrap();
    std::fs::write(h.effective_cwd.join("draft"), "keep me").unwrap();
    // Corrupt only this fixture's index so identity still verifies and status fails.
    let index = repo
        .git
        .run_ok(
            &h.effective_cwd,
            ["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .unwrap();
    std::fs::write(index, b"unreadable index").unwrap();
    assert_eq!(
        sup.release(&h.handle_id).unwrap(),
        ReleaseOutcome::KeptDirty
    );
    assert_eq!(
        std::fs::read_to_string(h.effective_cwd.join("draft")).unwrap(),
        "keep me"
    );
}

#[test]
fn revert_uses_the_worktrees_head_even_if_the_original_branch_moves() {
    let repo = TempRepo::new("moving-base");
    let root = TempDir::new("moving-base-root");
    repo.write("file", "initial");
    repo.commit_all("initial");
    let studio = studio(root.path());
    let ctx = session_ctx(repo.path(), "revert");
    let handle = block_on(studio.prepare_workspace(prepare_req(repo.path(), "revert"))).unwrap();
    repo.write("file", "later commit");
    repo.commit_all("advance original branch");
    let file = handle.effective_cwd.join("file");
    std::fs::write(&file, "scratch").unwrap();
    let res =
        block_on(studio.call_tool(&ctx, call("code_revert", json!({"path":"file"})))).unwrap();
    assert!(res.ok);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "initial");
    assert_eq!(
        std::fs::read_to_string(repo.path().join("file")).unwrap(),
        "later commit"
    );
}

#[test]
fn release_preserves_a_foreign_repository_replacing_a_registered_worktree() {
    let repo = TempRepo::new("foreign");
    let root = TempDir::new("foreign-root");
    repo.write("file", "initial");
    repo.commit_all("initial");
    let sup = supervisor(root.path());
    let h = sup.prepare(&prepare_req(repo.path(), "foreign")).unwrap();
    std::fs::rename(
        h.effective_cwd.join(".git"),
        root.path().join("original-gitfile"),
    )
    .unwrap();
    repo.git.run_ok(&h.effective_cwd, ["init"]).unwrap();
    repo.git.run_ok(&h.effective_cwd, ["add", "file"]).unwrap();
    repo.git
        .run_ok(
            &h.effective_cwd,
            [
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "foreign history",
            ],
        )
        .unwrap();
    assert_eq!(
        sup.release(&h.handle_id).unwrap(),
        ReleaseOutcome::KeptDirty
    );
    assert!(h.effective_cwd.join(".git").is_dir());
    assert_eq!(
        std::fs::read_to_string(h.effective_cwd.join("file")).unwrap(),
        "initial"
    );
}

#[test]
fn revert_rejects_directories_pathspecs_and_failed_tree_lookup() {
    let repo = TempRepo::new("literal-revert");
    repo.write("dir/a", "base");
    repo.commit_all("initial");
    repo.write("dir/a", "changed");
    repo.write("draft", "keep me");
    let engine = crate::diff::DiffEngine::default();
    for path in [
        "dir",
        "dir/",
        "dir/*",
        ":(glob)**",
        ":/",
        "dir/[a]",
        "dir/?",
        "*.rs",
    ] {
        assert!(
            engine.revert_file(repo.path(), "HEAD", path).is_err(),
            "{path}"
        );
    }
    let tree = repo
        .git
        .run_ok(repo.path(), ["rev-parse", "HEAD^{tree}"])
        .unwrap();
    let object = repo
        .path()
        .join(".git/objects")
        .join(&tree[..2])
        .join(&tree[2..]);
    std::fs::rename(object, repo.path().join("saved-tree")).unwrap();
    assert!(engine.revert_file(repo.path(), "HEAD", "draft").is_err());
    assert_eq!(
        std::fs::read_to_string(repo.path().join("draft")).unwrap(),
        "keep me"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join("dir/a")).unwrap(),
        "changed"
    );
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

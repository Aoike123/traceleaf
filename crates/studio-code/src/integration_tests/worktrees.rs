use super::*;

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
fn write_and_shell_dispatch_reject_swapped_or_unregistered_worktree() {
    let repo = TempRepo::new("swap-dispatch");
    repo.write("a.txt", "initial\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("swap-dispatch-root");

    let studio = studio(wt_root.path());
    let ctx = session_ctx(repo.path(), "thr-swap");
    let handle =
        block_on(studio.prepare_workspace(prepare_req(repo.path(), "thr-swap"))).expect("prepare");
    let wt_path = handle.effective_cwd.clone();

    // Swap the worktree directory on disk with a separate unrelated git repository.
    let backup_path = wt_root.path().join("backup-wt");
    std::fs::rename(&wt_path, &backup_path).unwrap();
    std::fs::create_dir_all(&wt_path).unwrap();
    repo.git.run_ok(&wt_path, ["init"]).unwrap();
    std::fs::write(wt_path.join("a.txt"), "foreign\n").unwrap();

    for (name, args) in [
        ("code_write", json!({ "path": "pwn.txt", "content": "bad" })),
        (
            "code_edit",
            json!({ "path": "a.txt", "old_string": "foreign", "new_string": "x" }),
        ),
        ("code_revert", json!({ "path": "a.txt" })),
        ("code_shell", json!({ "command": "echo nope" })),
    ] {
        let err = block_on(studio.call_tool(&ctx, call(name, args)))
            .expect_err(&format!("{name} must fail closed on swapped worktree"));
        let msg = err.to_string();
        assert!(
            msg.contains("identity") || msg.contains("registration"),
            "unexpected error for {name}: {msg}"
        );
    }
    assert!(!wt_path.join("pwn.txt").exists());

    // Restore original directory, then unregister from git (`worktree remove` or delete `.git` backlink).
    std::fs::remove_dir_all(&wt_path).unwrap();
    std::fs::rename(&backup_path, &wt_path).unwrap();
    let admin_dir = repo
        .git
        .run_ok(&wt_path, ["rev-parse", "--absolute-git-dir"])
        .unwrap();
    std::fs::remove_dir_all(admin_dir.trim()).unwrap();

    let err_unreg = block_on(studio.call_tool(
        &ctx,
        call(
            "code_write",
            json!({ "path": "unreg.txt", "content": "bad" }),
        ),
    ))
    .expect_err("write must fail when git worktree registration is removed");
    assert!(
        err_unreg.to_string().contains("registration"),
        "unexpected error: {err_unreg}"
    );
}

#[test]
fn restart_checks_unborn_directory_identity_and_requires_explicit_legacy_rebind() {
    use os_core::locks::physical_dir_id;
    let repo = TempRepo::new("unborn-restart");
    let root = TempDir::new("unborn-restart-root");
    let cfg = WorktreeConfig {
        root: root.path().join("worktrees"),
        data_dir: Some(root.path().to_path_buf()),
        ..Default::default()
    };
    let restart = || WorktreeSupervisor::new(repo.git.clone(), cfg.clone());
    let req = prepare_req(repo.path(), "restart");
    let handle = restart().prepare(&req).unwrap();
    let wt = handle.effective_cwd;
    let repo_id = physical_dir_id(repo.path()).unwrap();
    let wt_id = physical_dir_id(&wt).unwrap();
    assert_eq!(restart().prepare(&req).unwrap().effective_cwd, wt);
    let moved = root.path().join("original");
    std::fs::rename(&wt, &moved).unwrap();
    std::fs::create_dir(&wt).unwrap();
    assert!(
        restart()
            .prepare(&req)
            .unwrap_err()
            .to_string()
            .contains("physical identity changed")
    );

    let meta_path = std::fs::read_dir(cfg.locks_dir().join("worktrees"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let mut meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&meta_path).unwrap()).unwrap();
    // Even a recycled directory ID is insufficient without the marker.
    let replacement = physical_dir_id(&wt).unwrap();
    meta["worktree_id"] = json!([replacement.device_id, replacement.file_id]);
    std::fs::write(&meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();
    assert!(
        restart()
            .prepare(&req)
            .unwrap_err()
            .to_string()
            .contains("ownership marker")
    );
    meta["version"] = json!(1);
    for key in ["repo_id", "worktree_id", "owner_marker"] {
        meta.as_object_mut().unwrap().remove(key);
    }
    std::fs::write(&meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();
    assert!(
        restart()
            .prepare(&req)
            .unwrap_err()
            .to_string()
            .contains("explicit")
    );
    assert!(
        restart()
            .rebind_legacy_unborn(&req, repo_id, wt_id)
            .is_err()
    );
    std::fs::remove_dir(&wt).unwrap();
    std::fs::rename(moved, &wt).unwrap();
    assert!(restart().prepare(&req).is_err());
    restart()
        .rebind_legacy_unborn(&req, repo_id, wt_id)
        .unwrap();
    assert_eq!(restart().prepare(&req).unwrap().effective_cwd, wt);
}

#[test]
fn merge_recovery_observes_subprocess_side_effects_before_removing_ledger() {
    fn failed_update_ref(cmd: &std::process::Command) -> crate::error::CodeResult<()> {
        if cmd.get_args().next().is_some_and(|arg| arg == "update-ref") {
            return Err(CodeError::Process("lost update-ref completion".into()));
        }
        Ok(())
    }
    fn partial_read_tree(cmd: &std::process::Command) -> crate::error::CodeResult<()> {
        if cmd.get_args().next().is_some_and(|arg| arg == "read-tree") {
            std::fs::write(cmd.get_current_dir().unwrap().join("feature"), "partial")?;
            return Err(CodeError::Process("lost read-tree completion".into()));
        }
        Ok(())
    }

    for partial in [false, true] {
        let repo = TempRepo::new("merge-side-effect");
        repo.write("base", "base");
        repo.commit_all("initial");
        let root = TempDir::new("merge-side-effect-root");
        let cfg = WorktreeConfig {
            root: root.path().join("wt"),
            data_dir: Some(root.path().to_owned()),
            ..Default::default()
        };
        let git = &repo.git;
        let sup = WorktreeSupervisor::new(
            git.clone().with_completion_hook(if partial {
                partial_read_tree
            } else {
                failed_update_ref
            }),
            cfg.clone(),
        );
        let handle = sup.prepare(&prepare_req(repo.path(), "merge")).unwrap();
        let wt = &handle.effective_cwd;
        std::fs::write(wt.join("feature"), "complete").unwrap();
        git.run_ok(wt, ["add", "feature"]).unwrap();
        git.run_ok(wt, ["commit", "-m", "feature"]).unwrap();
        let old = git.run_ok(repo.path(), ["rev-parse", "main"]).unwrap();
        let new = git.run_ok(wt, ["rev-parse", "HEAD"]).unwrap();
        let err = sup.merge(&handle.handle_id, "main").unwrap_err();
        assert!(err.to_string().contains(if partial {
            "lost read-tree"
        } else {
            "lost update-ref"
        }));
        assert_eq!(git.run_ok(repo.path(), ["rev-parse", "main"]).unwrap(), new);
        let ledgers = cfg.locks_dir().join("merge-ledger");
        let count = || std::fs::read_dir(&ledgers).unwrap().count();
        assert_eq!(count(), 1);
        let restarted = WorktreeSupervisor::new(git.clone(), cfg);
        if partial {
            assert!(restarted.reconcile_merge_ledgers().is_err());
            assert_eq!(count(), 1);
            assert_eq!(
                std::fs::read_to_string(repo.path().join("feature")).unwrap(),
                "partial"
            );
            git.run_ok(repo.path(), ["update-ref", "refs/heads/main", &old, &new])
                .unwrap();
            assert!(restarted.reconcile_merge_ledgers().is_err());
            assert_eq!(count(), 1);
            git.run_ok(repo.path(), ["reset", "--hard", &old]).unwrap();
        }
        assert_eq!(restarted.reconcile_merge_ledgers().unwrap(), 1);
        assert_eq!(count(), 0);
        assert_eq!(git.run_ok(repo.path(), ["rev-parse", "main"]).unwrap(), old);
        assert!(
            git.run_ok(repo.path(), ["status", "--porcelain"])
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn release_and_shutdown_retain_ownership_after_one_shot_pipe_drain_timeout() {
    let repo = TempRepo::new("one-shot-reap");
    let root = TempDir::new("one-shot-reap-root");
    let (finish, pending) = std::sync::mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        let _ = pending.recv();
    });
    let runner = crate::pty::CommandPtyRunner::new().with_pending_pipe_worker(worker);
    let studio = studio(root.path()).with_pty_backend(Box::new(runner));
    let owner = prepare_req(repo.path(), "one-shot");
    let handle = block_on(studio.prepare_workspace(owner)).unwrap();
    let other = block_on(studio.prepare_workspace(prepare_req(repo.path(), "unrelated"))).unwrap();
    let subdir = handle.effective_cwd.join("nested");
    std::fs::create_dir(&subdir).unwrap();
    let ctx = session_ctx(repo.path(), "one-shot");
    let err = block_on(studio.call_tool(
        &ctx,
        call(
            "code_shell",
            json!({"command":"echo done","cwd":"nested","timeout_secs":1}),
        ),
    ))
    .unwrap_err();
    assert!(
        err.to_string().contains("timed out draining pipes"),
        "{err}"
    );
    block_on(studio.release_workspace(&other.handle_id)).unwrap();
    assert!(!studio.supervisor().has_active_lock(&other.handle_id));

    let release_err = block_on(studio.release_workspace(&handle.handle_id)).unwrap_err();
    assert!(
        release_err.to_string().contains("timed out draining pipes"),
        "{release_err}"
    );
    assert!(studio.supervisor().has_active_lock(&handle.handle_id));
    let shutdown_err =
        block_on(studio.shutdown_with_timeout(std::time::Duration::ZERO)).unwrap_err();
    assert!(
        shutdown_err.to_string().contains("timed out draining PTY"),
        "{shutdown_err}"
    );
    assert!(studio.supervisor().has_active_lock(&handle.handle_id));

    finish.send(()).unwrap();
    block_on(studio.shutdown()).unwrap();
    assert!(!studio.supervisor().has_active_lock(&handle.handle_id));
}

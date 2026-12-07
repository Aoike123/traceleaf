use super::*;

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
fn code_revert_restores_to_base_ref_even_after_worktree_commits_and_supports_explicit_base_ref() {
    let repo = TempRepo::new("revert-base-ref");
    let root = TempDir::new("revert-base-ref-root");
    repo.write("src/a.rs", "base-v0\n");
    repo.commit_all("base");

    let studio = studio(root.path());
    let ctx = session_ctx(repo.path(), "thr-base-revert");
    let handle = block_on(studio.prepare_workspace(prepare_req(repo.path(), "thr-base-revert")))
        .expect("prepare");
    let file = handle.effective_cwd.join("src/a.rs");

    // Make a commit on the worktree branch beyond base_ref.
    std::fs::write(&file, "committed-v1\n").unwrap();
    repo.git
        .run_ok(&handle.effective_cwd, ["commit", "-am", "worktree v1"])
        .expect("commit v1");

    // And add an uncommitted change on top.
    std::fs::write(&file, "uncommitted-v2\n").unwrap();

    // Explicit base_ref = "HEAD" reverts to the worktree's HEAD commit (v1).
    let to_head = block_on(studio.call_tool(
        &ctx,
        call(
            "code_revert",
            json!({ "path": "src/a.rs", "base_ref": "HEAD" }),
        ),
    ))
    .expect("revert to HEAD");
    assert!(to_head.ok);
    assert_eq!(
        std::fs::read_to_string(&file)
            .unwrap()
            .replace("\r\n", "\n"),
        "committed-v1\n"
    );

    // Default code_revert restores against record.base_ref (base-v0), even across worktree commits.
    let to_base =
        block_on(studio.call_tool(&ctx, call("code_revert", json!({ "path": "src/a.rs" }))))
            .expect("revert to base_ref");
    assert!(to_base.ok);
    assert_eq!(to_base.content[0]["revert"]["outcome"], "restored");
    assert_eq!(
        std::fs::read_to_string(&file)
            .unwrap()
            .replace("\r\n", "\n"),
        "base-v0\n"
    );
}

#[test]
fn worktree_merge_executes_clean_merge_and_rejects_conflicts_and_dirty_trees() {
    // 1. Clean merge (including non-fast-forward merge commit) succeeds.
    let repo = TempRepo::new("wt-merge-clean");
    repo.write("src/a.rs", "base-a\n");
    repo.commit_all("init");
    let wt_root = TempDir::new("wt-merge-clean-root");
    let studio_ok = studio(wt_root.path());
    let ctx = session_ctx(repo.path(), "thr-merge-ok");
    let handle = block_on(studio_ok.prepare_workspace(prepare_req(repo.path(), "thr-merge-ok")))
        .expect("prepare");

    // Dirty worktree must fail closed before merging.
    std::fs::write(handle.effective_cwd.join("src/b.rs"), "from worktree\n").unwrap();
    let dirty_wt = block_on(studio_ok.call_tool(
        &ctx,
        call(
            "code_worktree",
            json!({ "action": "merge", "target_branch": "main" }),
        ),
    ))
    .expect("dirty worktree result");
    assert!(!dirty_wt.ok);
    assert_eq!(dirty_wt.content[0]["kind"], "conflict");

    // Commit in worktree and also advance main on a disjoint file to force a true 3-way clean merge.
    repo.git
        .run_ok(&handle.effective_cwd, ["add", "-A"])
        .expect("add wt");
    repo.git
        .run_ok(&handle.effective_cwd, ["commit", "-m", "add b"])
        .expect("commit wt");

    repo.write("src/c.rs", "from main\n");
    repo.commit_all("add c on main");

    // Dirty repo_root must fail closed.
    std::fs::write(repo.path().join("scratch.tmp"), "dirty\n").unwrap();
    let dirty_repo = block_on(studio_ok.call_tool(
        &ctx,
        call(
            "code_worktree",
            json!({ "action": "merge", "target_branch": "main" }),
        ),
    ))
    .expect("dirty repo result");
    assert!(!dirty_repo.ok);
    assert_eq!(dirty_repo.content[0]["kind"], "conflict");
    std::fs::remove_file(repo.path().join("scratch.tmp")).unwrap();

    let merged = block_on(studio_ok.call_tool(
        &ctx,
        call(
            "code_worktree",
            json!({ "action": "merge", "target_branch": "main" }),
        ),
    ))
    .expect("clean merge");
    assert!(merged.ok, "{:?}", merged.content);
    assert_eq!(merged.content[0]["merged"], true);
    assert_eq!(merged.content[0]["target_branch"], "main");
    assert_eq!(merged.content[0]["fast_forward"], false);
    assert_eq!(
        std::fs::read_to_string(repo.path().join("src/b.rs"))
            .unwrap()
            .replace("\r\n", "\n"),
        "from worktree\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join("src/c.rs"))
            .unwrap()
            .replace("\r\n", "\n"),
        "from main\n"
    );

    // 2. Conflicted merge runs check_merge, fails closed, raises attention, and keeps repo clean.
    let conflict_repo = TempRepo::new("wt-merge-conflict");
    conflict_repo.write("src/a.rs", "base\n");
    conflict_repo.commit_all("init");
    let conflict_root = TempDir::new("wt-merge-conflict-root");
    let attention = Arc::new(RecordingAttention::new());
    let studio_conflict = CodeStudio::with_config(
        GitRunner::default(),
        WorktreeConfig {
            root: conflict_root.path().to_path_buf(),
            ..Default::default()
        },
    )
    .with_attention(attention.clone());
    let conflict_ctx = session_ctx(conflict_repo.path(), "thr-merge-bad");
    let ch = block_on(
        studio_conflict.prepare_workspace(prepare_req(conflict_repo.path(), "thr-merge-bad")),
    )
    .expect("prepare conflict");

    std::fs::write(ch.effective_cwd.join("src/a.rs"), "wt-edit\n").unwrap();
    conflict_repo
        .git
        .run_ok(&ch.effective_cwd, ["commit", "-am", "wt edit"])
        .expect("commit wt conflict");

    conflict_repo.write("src/a.rs", "main-edit\n");
    conflict_repo.commit_all("main edit");

    let rejected = block_on(studio_conflict.call_tool(
        &conflict_ctx,
        call(
            "code_worktree",
            json!({ "action": "merge", "target_branch": "main" }),
        ),
    ))
    .expect("conflict merge result");
    assert!(!rejected.ok);
    assert_eq!(rejected.content[0]["kind"], "conflict");
    assert!(
        rejected.content[0]["error"]
            .as_str()
            .unwrap()
            .contains("src/a.rs")
    );
    assert_eq!(attention.len(), 1);
    assert_eq!(
        std::fs::read_to_string(conflict_repo.path().join("src/a.rs"))
            .unwrap()
            .replace("\r\n", "\n"),
        "main-edit\n"
    );
    assert!(
        conflict_repo
            .git
            .conflicted_files(conflict_repo.path())
            .is_empty()
    );
}

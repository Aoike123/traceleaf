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

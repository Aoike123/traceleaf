use super::parse::parse_diff_git_header;
use super::*;

#[test]
fn numstat_parsing_handles_binary_and_renames() {
    let raw = "3\t1\tsrc/a.rs\n-\t-\tassets/clip.mp4\n2\t0\told/{x => y}/z.rs\n";
    let parsed = parse_numstat(raw);
    assert_eq!(parsed.get("src/a.rs"), Some(&(3, 1, false)));
    assert_eq!(parsed.get("assets/clip.mp4"), Some(&(0, 0, true)));
    assert_eq!(parsed.get("old/y/z.rs"), Some(&(2, 0, false)));
}

#[test]
fn numstat_handles_crlf() {
    let parsed = parse_numstat("1\t2\tsrc/b.rs\r\n");
    assert_eq!(parsed.get("src/b.rs"), Some(&(1, 2, false)));
}

#[test]
fn unified_split_keeps_only_hunks() {
    let raw = "\
diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,2 +1,3 @@
 keep
-old
+new
+extra
diff --git a/src/b.rs b/src/b.rs
new file mode 100644
--- /dev/null
+++ b/src/b.rs
@@ -0,0 +1 @@
+hello
";
    let parts = split_unified(raw);
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].0, "src/a.rs");
    assert!(parts[0].1.starts_with("@@ -1,2 +1,3 @@"));
    assert!(!parts[0].1.contains("index "));
    assert!(!parts[0].1.contains("--- "));
    assert!(parts[0].1.contains("+extra\n"));
    assert_eq!(parts[1].0, "src/b.rs");
    assert!(parts[1].1.contains("+hello\n"));
}

#[test]
fn diff_git_header_prefers_b_side() {
    assert_eq!(parse_diff_git_header("a/src/a.rs b/src/a.rs"), "src/a.rs");
    assert_eq!(
        parse_diff_git_header("a/deleted.rs b/deleted.rs"),
        "deleted.rs"
    );
}

#[test]
fn name_status_and_porcelain_parsing() {
    let ns = parse_name_status("M\tsrc/a.rs\nR100\told.rs\tnew.rs\n");
    assert_eq!(ns.get("src/a.rs").map(String::as_str), Some("M"));
    assert_eq!(ns.get("new.rs").map(String::as_str), Some("R100"));

    let porcelain = parse_porcelain_status(" M src/a.rs\n?? new/file.rs\nR  old.rs -> new.rs\n");
    assert_eq!(porcelain.get("src/a.rs").map(String::as_str), Some("M"));
    assert_eq!(porcelain.get("new/file.rs").map(String::as_str), Some("??"));
    assert_eq!(porcelain.get("new.rs").map(String::as_str), Some("R"));
}

#[test]
fn diff_status_mapping() {
    assert_eq!(DiffStatus::from_git_code("??"), DiffStatus::Added);
    assert_eq!(DiffStatus::from_git_code("A"), DiffStatus::Added);
    assert_eq!(DiffStatus::from_git_code("M"), DiffStatus::Modified);
    assert_eq!(DiffStatus::from_git_code("R100"), DiffStatus::Modified);
}

#[test]
fn scope_parsing_defaults_to_all() {
    assert_eq!(DiffScope::parse(Some("worktree")), DiffScope::Worktree);
    assert_eq!(DiffScope::parse(Some("BRANCH")), DiffScope::Branch);
    assert_eq!(DiffScope::parse(None), DiffScope::All);
    assert_eq!(DiffScope::parse(Some("nonsense")), DiffScope::All);
}

#[test]
fn merge_state_helpers() {
    assert!(MergeState::Clean.is_clean());
    assert_eq!(MergeState::Clean.kind(), "clean");
    let conflicted = MergeState::Conflicted(vec!["a.rs".into()]);
    assert_eq!(conflicted.conflicts(), ["a.rs".to_string()]);
    assert_eq!(conflicted.kind(), "conflicted");
    assert_eq!(MergeState::Unknown("x".into()).kind(), "unknown");
}

#[test]
fn file_diff_json_matches_ui_contract() {
    let d = FileDiff {
        worktree_id: "wt-1".into(),
        branch: "feat/x".into(),
        file_path: "src/a.rs".into(),
        additions: 2,
        deletions: 1,
        status: DiffStatus::Modified,
        hunk: "@@ -1 +1,2 @@\n".into(),
        binary: false,
    };
    let v = d.to_json();
    assert_eq!(v["worktree_id"], "wt-1");
    assert_eq!(v["branch"], "feat/x");
    assert_eq!(v["file_path"], "src/a.rs");
    assert_eq!(v["additions"], 2);
    assert_eq!(v["deletions"], 1);
    assert_eq!(v["status"], "modified");
    assert_eq!(v["hunk"], "@@ -1 +1,2 @@\n");
}

#[test]
fn revert_file_rejects_traversal_and_missing_base() {
    let cwd = std::env::temp_dir().join(format!(
        "meridian-diff-guard-{}-{}",
        std::process::id(),
        crate::worktree::now_ms()
    ));
    std::fs::create_dir_all(&cwd).unwrap();
    let engine = DiffEngine::default();
    for bad in ["../escape.txt", "bad\0file.txt", r"\\srv\share\x"] {
        let err = engine.revert_file(&cwd, "HEAD", bad).unwrap_err();
        assert_eq!(err.kind(), "path_violation", "input {bad}");
    }
    assert_eq!(
        engine.revert_file(&cwd, "HEAD", ".").unwrap_err().kind(),
        "invalid_argument"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn truncate_utf8_never_splits_a_code_point() {
    // 'é' is two bytes; cutting at 1 must back off to 0.
    assert_eq!(truncate_utf8("aé", 2), "a");
    assert_eq!(truncate_utf8("aé", 3), "aé");
    assert_eq!(truncate_utf8("abc", 10), "abc");
    assert_eq!(truncate_utf8("abc", 0), "");
}

#[test]
fn add_counts_accumulates() {
    let mut map = BTreeMap::new();
    add_counts(&mut map, "a.rs", (1, 2, false));
    add_counts(&mut map, "a.rs", (3, 4, true));
    assert_eq!(map.get("a.rs"), Some(&(4, 6, true)));
}

#[test]
fn non_zero_unparseable_merge_tree_returns_unknown_never_clean() {
    let dir = std::env::temp_dir().join(format!(
        "meridian-merge-tree-stub-{}-{}",
        std::process::id(),
        crate::worktree::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    #[cfg(windows)]
    let make_stub = |name: &str, code: i32, msg: &str| -> std::path::PathBuf {
        let p = dir.join(format!("{name}.cmd"));
        std::fs::write(&p, format!("@echo off\r\necho {msg}\r\nexit /b {code}\r\n")).unwrap();
        p
    };
    #[cfg(unix)]
    let make_stub = |name: &str, code: i32, msg: &str| -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(format!("{name}.sh"));
        std::fs::write(&p, format!("#!/bin/sh\necho \"{msg}\"\nexit {code}\n")).unwrap();
        let mut perms = std::fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&p, perms).unwrap();
        p
    };

    let unparseable_exit_1 = make_stub("stub1", 1, "unparseable conflict detail");
    let engine_1 = DiffEngine::new(GitRunner::new(&unparseable_exit_1));
    let state_1 = engine_1.merge_state(&dir, "main", "feat");
    assert!(
        matches!(state_1, MergeState::Unknown(_)),
        "exit 1 with unparseable output must return Unknown, got {state_1:?}"
    );
    assert!(!state_1.is_clean());

    let fatal_exit_128 = make_stub("stub128", 128, "100644 aaaa 1\tfake.rs");
    let engine_128 = DiffEngine::new(GitRunner::new(&fatal_exit_128));
    let state_128 = engine_128.merge_state(&dir, "main", "feat");
    assert!(
        matches!(state_128, MergeState::Unknown(_)),
        "fatal exit 128 must return Unknown, got {state_128:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

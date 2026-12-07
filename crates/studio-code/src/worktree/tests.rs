use std::path::PathBuf;

use super::*;

#[test]
fn slugify_is_deterministic_and_safe() {
    let a = slugify("thr/1 2:3");
    assert_eq!(a, slugify("thr/1 2:3"));
    assert!(a.starts_with("thr-1-2-3-"));
    assert!(
        a.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_')
    );
    assert!(!a.contains(".."));
}

#[test]
fn slugify_distinguishes_similar_ids() {
    assert_ne!(slugify("a b"), slugify("a/b"));
    assert_ne!(slugify("ab"), slugify("a_b"));
}

#[test]
fn slugify_handles_empty_and_unicode() {
    assert!(slugify("").starts_with("thread-"));
    assert!(slugify("线程一").starts_with("thread-"));
}

#[test]
fn handle_and_isolation_ids_are_stable() {
    assert_eq!(handle_id("thr-1"), "code:thr-1");
    let rec = WorktreeRecord {
        handle_id: handle_id("thr-1"),
        isolation_ref: "wt-thr-1".into(),
        thread_id: "thr-1".into(),
        workspace_id: "ws".into(),
        role_id: "role".into(),
        repo_root: PathBuf::from("/repo"),
        worktree_path: PathBuf::from("/wt"),
        git_worktree: true,
        branch: "meridian/wt/thr-1".into(),
        base_ref: "main".into(),
        created_at_ms: 1,
    };
    let handle = handle_from_record(&rec);
    assert_eq!(handle.handle_id, "code:thr-1");
    assert_eq!(handle.isolation_ref, "wt-thr-1");
    assert_eq!(handle.effective_cwd, PathBuf::from("/wt"));
}

#[test]
fn release_outcome_strings() {
    assert_eq!(ReleaseOutcome::Removed.as_str(), "removed");
    assert_eq!(ReleaseOutcome::KeptDirty.as_str(), "kept_dirty");
    assert_eq!(ReleaseOutcome::NotFound.as_str(), "not_found");
}

#[test]
fn default_root_never_points_into_a_workspace() {
    let root = default_worktree_root();
    let text = root.to_string_lossy().to_ascii_lowercase();
    assert!(text.contains("meridian-worktrees") || std::env::var_os(WORKTREE_ROOT_ENV).is_some());
}

#[test]
fn hidden_state_scanner_finds_forbidden_dirs() {
    let base = std::env::temp_dir().join(format!(
        "meridian-hidden-scan-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(base.join(".meridian")).unwrap();
    std::fs::create_dir_all(base.join("nested")).unwrap();
    std::fs::write(base.join("nested").join("ok.txt"), b"x").unwrap();
    let scan = scan_for_hidden_state(&base, 100);
    assert!(scan.complete);
    assert_eq!(scan.truncated_reason, None);
    assert_eq!(scan.hits.len(), 1);
    assert!(scan.hits[0].ends_with(".meridian"));

    // A clean tree reports nothing.
    std::fs::remove_dir_all(base.join(".meridian")).unwrap();
    let clean = scan_for_hidden_state(&base, 100);
    assert!(clean.complete);
    assert!(clean.hits.is_empty());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn user_visible_entries_skip_git_bookkeeping() {
    let base = std::env::temp_dir().join(format!(
        "meridian-visible-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join(".git"), b"gitdir: ../.git/worktrees/x").unwrap();
    std::fs::write(base.join("README.md"), b"hi").unwrap();
    assert_eq!(
        list_user_visible_entries(&base),
        vec!["README.md".to_string()]
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn hidden_state_scanner_finds_vw_skips_git_and_honors_depth_and_entry_caps() {
    let base = std::env::temp_dir().join(format!(
        "meridian-hidden-edge-{}-{}",
        std::process::id(),
        now_ms()
    ));
    // Nested `.vw` inside depth <= 6 is discovered and sorted alongside `.meridian`.
    std::fs::create_dir_all(base.join("sub/.vw")).unwrap();
    std::fs::create_dir_all(base.join("a/.meridian")).unwrap();
    // `.git` internals are ignored even if named `.meridian`.
    std::fs::create_dir_all(base.join(".git/.meridian")).unwrap();
    // Depth > 6 is not traversed (0=base, 1=d1, ..., 7=d7/.vw).
    let deep = base.join("d1/d2/d3/d4/d5/d6/d7/.vw");
    std::fs::create_dir_all(&deep).unwrap();

    let scan = scan_for_hidden_state(&base, 200);
    assert_eq!(scan.hits.len(), 2, "found: {:?}", scan.hits);
    assert!(scan.hits[0].ends_with("a/.meridian"));
    assert!(scan.hits[1].ends_with("sub/.vw"));
    assert!(!scan.complete, "depth > 6 must report incomplete scan");
    assert!(
        scan.truncated_reason
            .as_deref()
            .unwrap_or_default()
            .contains("depth limit"),
        "unexpected reason: {:?}",
        scan.truncated_reason
    );

    // Tiny max_entries cap bounds traversal and reports truncation explicitly.
    let capped = scan_for_hidden_state(&base, 1);
    assert!(capped.hits.len() <= 1);
    assert!(!capped.complete);
    assert!(
        capped
            .truncated_reason
            .as_deref()
            .unwrap_or_default()
            .contains("entry limit"),
        "unexpected reason: {:?}",
        capped.truncated_reason
    );

    let zero_cap = scan_for_hidden_state(&base, 0);
    assert!(!zero_cap.complete);
    assert!(
        zero_cap
            .truncated_reason
            .as_deref()
            .unwrap_or_default()
            .contains("entry limit")
    );

    // Missing root returns empty hits and marks scan incomplete with read error.
    let missing = scan_for_hidden_state(&base.join("does-not-exist"), 100);
    assert!(missing.hits.is_empty());
    assert!(!missing.complete);
    assert!(
        missing
            .truncated_reason
            .as_deref()
            .unwrap_or_default()
            .contains("failed to read directory"),
        "unexpected reason: {:?}",
        missing.truncated_reason
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn user_visible_entries_exclude_all_git_well_known_and_handle_missing_root() {
    let base = std::env::temp_dir().join(format!(
        "meridian-visible-edge-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(base.join("src")).unwrap();
    for name in [
        ".git",
        ".gitattributes",
        ".gitignore",
        ".gitmodules",
        ".mailmap",
        ".hgignore",
    ] {
        std::fs::write(base.join(name), b"").unwrap();
    }
    std::fs::write(base.join("Cargo.toml"), b"").unwrap();
    assert_eq!(
        list_user_visible_entries(&base),
        vec!["Cargo.toml".to_string(), "src".to_string()]
    );
    assert!(list_user_visible_entries(&base.join("missing")).is_empty());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn merge_and_check_merge_reject_invalid_targets_unknown_handles_and_unborn_worktrees() {
    let base = std::env::temp_dir().join(format!(
        "meridian-merge-edge-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let repo_dir = base.join("repo");
    let wt_root = base.join("wt-root");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&wt_root).unwrap();

    let git = crate::git::GitRunner::default();
    git.run_ok(&repo_dir, ["init"]).unwrap();
    let sup = WorktreeSupervisor::new(
        git,
        WorktreeConfig {
            root: wt_root,
            ..Default::default()
        },
    );

    // Invalid target branches fail before touching git.
    assert_eq!(
        sup.merge("code:missing", "   ").unwrap_err().kind(),
        "invalid_argument"
    );
    assert_eq!(
        sup.merge("code:missing", "--no-ff").unwrap_err().kind(),
        "invalid_argument"
    );
    assert_eq!(
        sup.merge("code:missing", "main").unwrap_err().kind(),
        "not_found"
    );
    assert_eq!(
        sup.check_merge("code:missing", "main").unwrap_err().kind(),
        "not_found"
    );

    // Unborn repository worktree cannot merge and rejects merging into itself.
    let req = os_studio_sdk::PrepareWorkspaceReq {
        workspace_id: "ws-edge".into(),
        root_path: repo_dir.clone(),
        thread_id: "thr-unborn".into(),
        role_id: "architect".into(),
    };
    let handle = sup.prepare(&req).unwrap();
    assert_eq!(
        sup.merge(&handle.handle_id, "main").unwrap_err().kind(),
        "conflict"
    );

    let _ = sup.release_all();
    let _ = std::fs::remove_dir_all(&base);
}

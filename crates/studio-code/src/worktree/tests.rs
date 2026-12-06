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
    let found = scan_for_hidden_state(&base, 100);
    assert_eq!(found.len(), 1);
    assert!(found[0].ends_with(".meridian"));

    // A clean tree reports nothing.
    std::fs::remove_dir_all(base.join(".meridian")).unwrap();
    assert!(scan_for_hidden_state(&base, 100).is_empty());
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

use std::path::PathBuf;

use super::*;
use crate::CodeError;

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

#[test]
fn hidden_state_scanner_matches_case_insensitively_and_ntfs_variants() {
    use super::hidden_scan::scan_git_tree_paths;

    let tree_hits = scan_git_tree_paths([
        "src/main.rs",
        "nested/.Meridian/cache.json",
        "assets/.VW/meta",
        "vendor/.GIT/config",
        "bad/.meridian./x",
        "bad/.vw /y",
        "ads/.git::$DATA/z",
    ]);
    assert_eq!(
        tree_hits,
        vec![
            "ads/.git::$DATA/z",
            "assets/.VW/meta",
            "bad/.meridian./x",
            "bad/.vw /y",
            "nested/.Meridian/cache.json",
            "vendor/.GIT/config",
        ]
    );

    let root = std::env::temp_dir().join(format!(
        "meridian-wt-hidden-case-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(root.join("sub").join(".Meridian")).unwrap();
    let report = scan_for_hidden_state(&root, 100);
    assert!(report.complete);
    assert_eq!(report.hits.len(), 1);
    assert!(
        report.hits[0].ends_with("sub/.Meridian"),
        "{:?}",
        report.hits
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn isolated_merge_blocks_hidden_tree_supports_unchecked_target_and_enforces_worktree_lock() {
    let base = std::env::temp_dir().join(format!(
        "meridian-wt-isolated-merge-lock-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let repo_dir = base.join("repo");
    let wt_root = base.join("wt-root");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&wt_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let git = crate::git::GitRunner::default();
    git.run_ok(&repo_dir, ["init"]).unwrap();
    git.run_ok(&repo_dir, ["config", "user.email", "t@example.invalid"])
        .unwrap();
    git.run_ok(&repo_dir, ["config", "user.name", "T"]).unwrap();
    git.run_ok(&repo_dir, ["config", "commit.gpgsign", "false"])
        .unwrap();
    std::fs::write(repo_dir.join("base.txt"), "base\n").unwrap();
    git.run_ok(&repo_dir, ["add", "-A"]).unwrap();
    git.run_ok(&repo_dir, ["commit", "-m", "init"]).unwrap();
    git.run_ok(&repo_dir, ["branch", "-M", "main"]).unwrap();
    // Switch repo HEAD onto another branch so `main` is un-checked-out.
    git.run_ok(&repo_dir, ["checkout", "-b", "other"]).unwrap();

    let cfg = WorktreeConfig {
        root: wt_root.clone(),
        data_dir: Some(data_dir.clone()),
        ..Default::default()
    };
    let sup1 = WorktreeSupervisor::new(git.clone(), cfg.clone());
    let req = os_studio_sdk::PrepareWorkspaceReq {
        workspace_id: "ws-iso".into(),
        root_path: repo_dir.clone(),
        thread_id: "thr-1".into(),
        role_id: "architect".into(),
    };
    let handle = sup1.prepare(&req).unwrap();
    assert!(sup1.has_active_lock(&handle.handle_id));

    // A competing supervisor pointing at the same data_dir sees active host lock on prepare.
    let sup2 = WorktreeSupervisor::new(git.clone(), cfg);
    let err = sup2.prepare(&req).unwrap_err();
    assert_eq!(err.kind(), "conflict", "unexpected lock error: {err:?}");

    // 1. Clean isolated merge into un-checked-out `main` updates `refs/heads/main` via CAS.
    std::fs::write(handle.effective_cwd.join("feature.txt"), "ok\n").unwrap();
    git.run_ok(&handle.effective_cwd, ["add", "-A"]).unwrap();
    git.run_ok(&handle.effective_cwd, ["commit", "-m", "feat"])
        .unwrap();
    let main_before = git.rev_parse_verify(&repo_dir, "refs/heads/main").unwrap();
    let report = sup1.merge(&handle.handle_id, "main").unwrap();
    assert_eq!(report.before_commit, main_before);
    assert_ne!(report.merged_commit, main_before);
    assert_eq!(
        git.rev_parse_verify(&repo_dir, "refs/heads/main").unwrap(),
        report.merged_commit
    );
    assert_eq!(git.current_branch(&repo_dir).as_deref(), Some("other"));

    // 2. Hidden `.Meridian` tree in candidate branch is blocked before touching `refs/heads/main`.
    std::fs::create_dir_all(handle.effective_cwd.join("leak/.Meridian")).unwrap();
    std::fs::write(
        handle.effective_cwd.join("leak/.Meridian/state.json"),
        "{}\n",
    )
    .unwrap();
    git.run_ok(
        &handle.effective_cwd,
        ["add", "-f", "leak/.Meridian/state.json"],
    )
    .unwrap();
    git.run_ok(&handle.effective_cwd, ["commit", "-m", "hidden"])
        .unwrap();
    let hidden_err = sup1.merge(&handle.handle_id, "main").unwrap_err();
    assert_eq!(hidden_err.kind(), "path_violation");
    assert_eq!(
        git.rev_parse_verify(&repo_dir, "refs/heads/main").unwrap(),
        report.merged_commit
    );

    let _ = sup1.release_all();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn crash_between_update_ref_and_read_tree_persists_ledger_and_reconciles_on_startup() {
    let base = std::env::temp_dir().join(format!(
        "meridian-wt-merge-ledger-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let repo_dir = base.join("repo");
    let wt_root = base.join("wt-root");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&wt_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let git = crate::git::GitRunner::default();
    git.run_ok(&repo_dir, ["init"]).unwrap();
    git.run_ok(&repo_dir, ["config", "user.email", "t@example.invalid"])
        .unwrap();
    git.run_ok(&repo_dir, ["config", "user.name", "T"]).unwrap();
    git.run_ok(&repo_dir, ["config", "commit.gpgsign", "false"])
        .unwrap();
    std::fs::write(repo_dir.join("base.txt"), "base\n").unwrap();
    git.run_ok(&repo_dir, ["add", "-A"]).unwrap();
    git.run_ok(&repo_dir, ["commit", "-m", "init"]).unwrap();
    git.run_ok(&repo_dir, ["branch", "-M", "main"]).unwrap();
    let old_main = git.rev_parse_verify(&repo_dir, "refs/heads/main").unwrap();

    let cfg = WorktreeConfig {
        root: wt_root,
        data_dir: Some(data_dir.clone()),
        ..Default::default()
    };
    let sup = WorktreeSupervisor::new(git.clone(), cfg.clone());
    let req = os_studio_sdk::PrepareWorkspaceReq {
        workspace_id: "ws-ledger".into(),
        root_path: repo_dir.clone(),
        thread_id: "thr-ledger".into(),
        role_id: "architect".into(),
    };
    let handle = sup.prepare(&req).unwrap();
    std::fs::write(handle.effective_cwd.join("feat.txt"), "feature\n").unwrap();
    git.run_ok(&handle.effective_cwd, ["add", "-A"]).unwrap();
    git.run_ok(&handle.effective_cwd, ["commit", "-m", "feat"])
        .unwrap();

    // Simulate crash immediately after `update-ref` and before `read-tree` on checked-out `main`.
    let err = sup
        .merge_with_hooks(
            &handle.handle_id,
            "main",
            |_| {},
            |_| {
                Err(CodeError::Process(
                    "simulated crash after update-ref".into(),
                ))
            },
        )
        .unwrap_err();
    assert!(err.to_string().contains("simulated crash"));

    // Branch ref moved ahead, while checked-out working tree still lacks `feat.txt`.
    let moved_main = git.rev_parse_verify(&repo_dir, "refs/heads/main").unwrap();
    assert_ne!(moved_main, old_main);
    assert!(!repo_dir.join("feat.txt").exists());

    // Durable ledger exists under host `data_dir` (never inside repo_dir).
    let ledger_dir = data_dir.join("locks").join("merge-ledger");
    assert!(ledger_dir.is_dir());
    assert!(!repo_dir.join(".meridian").exists());

    // Restarted supervisor reconciles the diverged state back to consistent `old_main`.
    let restarted = WorktreeSupervisor::new(git.clone(), cfg);
    let reconciled = restarted.reconcile_merge_ledgers().unwrap();
    assert_eq!(reconciled, 1);
    assert_eq!(
        git.rev_parse_verify(&repo_dir, "refs/heads/main").unwrap(),
        old_main
    );
    assert!(!repo_dir.join("feat.txt").exists());

    // Subsequent clean merge succeeds once reconciled.
    let report = sup.merge(&handle.handle_id, "main").unwrap();
    assert_eq!(
        git.rev_parse_verify(&repo_dir, "refs/heads/main").unwrap(),
        report.merged_commit
    );
    assert!(repo_dir.join("feat.txt").is_file());

    let _ = sup.release_all();
    let _ = std::fs::remove_dir_all(&base);
}

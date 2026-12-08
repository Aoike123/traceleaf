use super::*;

#[test]
fn list_dir_returns_full_tree_without_40_file_cap_and_filters_hidden_roots() {
    let t = Tree::new();
    let ctx = t.ctx();
    for i in 0..55 {
        t.write(&format!("project/clips/c{i:02}.mp4"), "clip");
    }
    t.write("project/canvas.json", "{}");
    t.write("project/.meridian/secret.json", "hidden");
    t.write("project/.vw/secret.json", "hidden");
    t.write("project/node_modules/pkg/index.js", "skip");

    let out = dispatch_local_tool(&t.path("data"), &[], &ctx, "vw_list_dir", &json!({})).unwrap();
    assert!(out.ok);
    let payload = &out.content[0];
    assert_eq!(payload["total_files"], 56);
    assert_eq!(payload["total_dirs"], 1);
    assert_eq!(payload["truncated"], false);
    let entries = payload["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 57);
    assert!(
        entries
            .iter()
            .any(|e| e["path"] == "clips" && e["dir"] == true)
    );
    assert!(
        entries
            .iter()
            .any(|e| e["path"] == "clips/c54.mp4" && e["kind"] == "video")
    );
    assert!(
        !entries
            .iter()
            .any(|e| e["path"].as_str().unwrap().contains(".meridian"))
    );
    assert!(
        !entries
            .iter()
            .any(|e| e["path"].as_str().unwrap().contains(".vw"))
    );
    assert!(
        !entries
            .iter()
            .any(|e| e["path"].as_str().unwrap().contains("node_modules"))
    );

    // Non-recursive listing of root returns only direct children
    let shallow = dispatch_local_tool(
        &t.path("data"),
        &[],
        &ctx,
        "vw_list_dir",
        &json!({"recursive": false}),
    )
    .unwrap();
    assert_eq!(shallow.content[0]["total_entries"], 2);

    // Unsafe paths are rejected
    for bad in ["../other", ".meridian", ".vw"] {
        assert!(
            dispatch_local_tool(
                &t.path("data"),
                &[],
                &ctx,
                "vw_list_dir",
                &json!({"path": bad}),
            )
            .is_err()
        );
    }
}

#[test]
fn file_ops_mkdir_rename_move_delete_and_restore_work_safely_with_trash() {
    let t = Tree::new();
    let ctx = t.ctx();
    let data = t.path("data");
    let call = |args| dispatch_local_tool(&data, &[], &ctx, "vw_file_ops", &args);

    let mk = call(json!({"action": "mkdir", "path": "assets/raw"})).unwrap();
    assert_eq!(mk.content[0]["created"], true);
    assert!(ctx.root_path.join("assets/raw").is_dir());
    let mk_again = call(json!({"action": "mkdir", "path": "assets/raw"})).unwrap();
    assert_eq!(mk_again.content[0]["created"], false);

    t.write("project/assets/raw/take1.txt", "hello");
    t.write("project/assets/raw/existing.txt", "keep");

    // Rename refuses overwrite of existing target
    let conflict = call(json!({
        "action": "rename",
        "path": "assets/raw/take1.txt",
        "target_path": "assets/raw/existing.txt"
    }))
    .unwrap_err();
    assert!(matches!(conflict, ToolError::Conflict(_)));

    let renamed = call(json!({
        "action": "rename",
        "path": "assets/raw/take1.txt",
        "target_path": "assets/raw/take1_final.txt"
    }))
    .unwrap();
    assert_eq!(
        renamed.wrote_targets,
        ["assets/raw/take1.txt", "assets/raw/take1_final.txt"]
    );
    assert!(!ctx.root_path.join("assets/raw/take1.txt").exists());
    assert_eq!(
        fs::read_to_string(ctx.root_path.join("assets/raw/take1_final.txt")).unwrap(),
        "hello"
    );

    let moved = call(json!({
        "action": "move",
        "path": "assets/raw/take1_final.txt",
        "target_path": "shots/take1_final.txt"
    }))
    .unwrap();
    assert_eq!(moved.content[0]["target_path"], "shots/take1_final.txt");
    assert!(ctx.root_path.join("shots/take1_final.txt").is_file());

    // Soft-delete via ManagedTrashStore (nothing hidden created inside project_root)
    let deleted = call(json!({"action": "delete", "path": "shots/take1_final.txt"})).unwrap();
    let trash_id = deleted.content[0]["trash_id"].as_str().unwrap().to_string();
    assert!(!ctx.root_path.join("shots/take1_final.txt").exists());
    assert!(!ctx.root_path.join(".meridian").exists());
    assert!(!ctx.root_path.join(".vw").exists());

    // Restore by trash_id
    let restored = call(json!({"action": "restore", "trash_id": trash_id})).unwrap();
    assert_eq!(restored.content[0]["path"], "shots/take1_final.txt");
    assert_eq!(
        fs::read_to_string(ctx.root_path.join("shots/take1_final.txt")).unwrap(),
        "hello"
    );

    // Delete and restore by path
    call(json!({"action": "delete", "path": "shots/take1_final.txt"})).unwrap();
    let restored_by_path =
        call(json!({"action": "restore", "path": "shots/take1_final.txt"})).unwrap();
    assert_eq!(restored_by_path.content[0]["path"], "shots/take1_final.txt");
    assert_eq!(
        fs::read_to_string(ctx.root_path.join("shots/take1_final.txt")).unwrap(),
        "hello"
    );

    // Traversal is rejected
    assert!(call(json!({"action": "mkdir", "path": "../escape"})).is_err());
    assert!(call(json!({"action": "delete", "path": "../escape"})).is_err());
}

#[test]
fn storage_host_file_lock_child_worker() {
    let Ok(target_raw) = std::env::var("MERIDIAN_VIDEO_LOCK_TARGET") else {
        return;
    };
    let ready_flag = std::env::var("MERIDIAN_VIDEO_LOCK_READY").unwrap();
    let release_flag = std::env::var("MERIDIAN_VIDEO_LOCK_RELEASE").unwrap();
    let target = std::path::PathBuf::from(target_raw);
    super::storage::with_target_lock(&target, || {
        fs::write(&ready_flag, b"locked").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !std::path::Path::new(&release_flag).exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for parent release signal"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        fs::write(&target, b"from-child").unwrap();
        Ok(())
    })
    .unwrap();
    println!("VIDEO_LOCK_CHILD_DONE");
}

#[test]
fn storage_host_file_lock_serializes_writers_across_processes() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let tmp = Tree::new();
    let target = tmp.path("shared.json");
    fs::write(&target, b"initial").unwrap();
    let ready_flag = tmp.path("ready.flag");
    let release_flag = tmp.path("release.flag");

    let exe = std::env::current_exe().unwrap();
    let mut child = Command::new(exe)
        .args([
            "--exact",
            "tools::tests::files::storage_host_file_lock_child_worker",
            "--nocapture",
        ])
        .env("MERIDIAN_VIDEO_LOCK_TARGET", &target)
        .env("MERIDIAN_VIDEO_LOCK_READY", &ready_flag)
        .env("MERIDIAN_VIDEO_LOCK_RELEASE", &release_flag)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let wait_ready = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready_flag.exists() {
        assert!(
            std::time::Instant::now() < wait_ready,
            "child did not acquire target lock in time"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let acquired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let acquired_bg = std::sync::Arc::clone(&acquired);
    let target_bg = target.clone();
    let parent_handle = std::thread::spawn(move || {
        super::storage::with_target_lock(&target_bg, || {
            acquired_bg.store(true, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(fs::read(&target_bg).unwrap(), b"from-child");
            fs::write(&target_bg, b"from-parent").unwrap();
            Ok(())
        })
        .unwrap();
    });

    std::thread::sleep(std::time::Duration::from_millis(150));
    assert!(
        !acquired.load(std::sync::atomic::Ordering::SeqCst),
        "parent must remain blocked while child process holds HostFileLock"
    );

    fs::write(&release_flag, b"go").unwrap();
    parent_handle.join().unwrap();

    let mut line = String::new();
    while reader.read_line(&mut line).unwrap() > 0 {
        if line.contains("VIDEO_LOCK_CHILD_DONE") {
            break;
        }
        line.clear();
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "child process failed: {status}");
    assert_eq!(fs::read(&target).unwrap(), b"from-parent");
    let _ = fs::remove_dir_all(&tmp.0);
}

#[test]
fn reserved_directories_reject_git_meridian_vw_case_dot_short_names_and_symlinks() {
    let t = Tree::new();
    let ctx = t.ctx();
    let root = &ctx.root_path;
    let data = t.path("data");
    t.write("project/.git/HEAD", "ref: refs/heads/main\n");
    t.write("project/.meridian/state.json", "{}");
    t.write("project/.vw/canvas.json", "{}");
    t.write("project/notes.txt", "keep");

    let call_file_ops = |args| dispatch_local_tool(&data, &[], &ctx, "vw_file_ops", &args);

    for bad in [
        ".git",
        ".GIT",
        ".Git/HEAD",
        ".git.",
        ".git ",
        "sub/.git/config",
        ".meridian",
        ".MERIDIAN",
        ".meridian.",
        ".vw",
        ".VW",
        ".vw.",
    ] {
        assert!(
            resolve_safe_workspace_path(root, bad).is_err(),
            "path_guard should reject {bad}"
        );
        assert!(
            node_read(root, &json!({"path": bad})).is_err(),
            "node_read should reject {bad}"
        );
        assert!(
            node_write(root, &json!({"path": bad, "text": "x"})).is_err(),
            "node_write should reject {bad}"
        );
        assert!(
            call_file_ops(json!({"action": "mkdir", "path": bad})).is_err(),
            "mkdir should reject {bad}"
        );
        assert!(
            call_file_ops(json!({"action": "delete", "path": bad})).is_err(),
            "delete should reject {bad}"
        );
        assert!(
            call_file_ops(json!({"action": "rename", "path": "notes.txt", "target_path": bad}))
                .is_err(),
            "rename target should reject {bad}"
        );
        assert!(
            call_file_ops(json!({"action": "rename", "path": bad, "target_path": "escaped.txt"}))
                .is_err(),
            "rename source should reject {bad}"
        );
    }

    assert!(
        composition_write(
            root,
            &json!({
                "path": ".GIT/a.composition.json",
                "composition": {"version": 1, "width": 1920, "height": 1080, "fps": 30, "duration": 10, "layers": []}
            })
        )
        .is_err()
    );
    assert_eq!(
        verify_edits(&ctx, &[".git/HEAD".into(), ".GIT".into()]).len(),
        2
    );

    // NTFS 8.3 short-name aliases when enabled on volume
    #[cfg(windows)]
    for short in ["GIT~1", "MERIDI~1", "VW~1"] {
        if root.join(short).exists() {
            assert!(
                resolve_safe_workspace_path(root, short).is_err(),
                "8.3 alias {short} must be rejected"
            );
            assert!(
                node_write(
                    root,
                    &json!({"path": format!("{short}/new.txt"), "text": "x"})
                )
                .is_err(),
                "write through 8.3 alias {short} must be rejected"
            );
            assert!(
                call_file_ops(json!({"action": "delete", "path": short})).is_err(),
                "delete through 8.3 alias {short} must be rejected"
            );
        }
    }

    // Symlink / junction targeting `.git`
    let linked = if link_dir(&root.join(".git"), &root.join("git_alias")) {
        true
    } else {
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(root.join("git_alias"))
                .arg(root.join(".git"))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            matches!(status, Ok(s) if s.success())
        }
        #[cfg(not(windows))]
        false
    };
    if linked {
        assert!(resolve_safe_workspace_path(root, "git_alias").is_err());
        assert!(resolve_safe_workspace_path(root, "git_alias/HEAD").is_err());
        assert!(node_read(root, &json!({"path": "git_alias/HEAD"})).is_err());
        assert!(call_file_ops(json!({"action": "delete", "path": "git_alias/HEAD"})).is_err());
    }

    assert_eq!(
        fs::read_to_string(root.join(".git/HEAD")).unwrap(),
        "ref: refs/heads/main\n"
    );
}

#[test]
fn rename_rewrites_canvas_and_nested_composition_sources() {
    let t = Tree::new();
    let ctx = t.ctx();
    t.write("project/assets/source.mp4", "video");
    t.write(
        "project/canvas.json",
        r#"{"nodes":[{"asset":"assets/source.mp4"}]}"#,
    );
    t.write(
        "project/cuts/sub.composition.json",
        r#"{"sources":{"shot":{"path":"assets/source.mp4"}}}"#,
    );
    let args = json!({"action":"rename","path":"assets","target_path":"footage"});
    dispatch_local_tool(&t.path("data"), &[], &ctx, "vw_file_ops", &args).unwrap();
    let canvas = read_canvas(&ctx.root_path).unwrap();
    assert_eq!(canvas["canvas"]["nodes"][0]["asset"], "footage/source.mp4");
    let comp: Value =
        serde_json::from_slice(&fs::read(t.path("project/cuts/sub.composition.json")).unwrap())
            .unwrap();
    assert_eq!(comp["sources"]["shot"]["path"], "footage/source.mp4");
    assert!(t.path("project/footage/source.mp4").exists());
}

#[test]
fn failed_rename_restores_the_original_reference_bytes() {
    let t = Tree::new();
    let ctx = t.ctx();
    let before = r#"{"sources": {"a": {"path":"before.mp4"}}}"#;
    t.write("project/cuts/main.composition.json", before);
    let result = super::super::rename_references::with_reference_updates(
        &ctx.root_path,
        "before.mp4",
        "after.mp4",
        || Err(ToolError::Conflict("target changed".into())),
    );
    assert!(result.is_err());
    assert_eq!(
        fs::read_to_string(t.path("project/cuts/main.composition.json")).unwrap(),
        before
    );
}

#[test]
fn guarded_missing_canvas_cannot_replace_corrupted_bytes() {
    let t = Tree::new();
    let ctx = t.ctx();
    t.write("project/canvas.json", "incomplete {");
    let result = node_write(
        &ctx.root_path,
        &json!({
            "path":"canvas.json", "expected_hash":"missing", "create_if_missing":true, "text":"{}"
        }),
    );
    assert!(matches!(result, Err(ToolError::Conflict(_))));
    assert_eq!(
        fs::read_to_string(t.path("project/canvas.json")).unwrap(),
        "incomplete {"
    );
}

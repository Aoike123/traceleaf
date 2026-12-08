use super::*;

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "meridian-tools-{tag}-{}-{}",
        std::process::id(),
        crate::worktree::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(&dir).unwrap()
}

#[test]
fn tool_defs_match_classification() {
    let defs = tool_defs();
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, TOOL_NAMES.to_vec());
    for def in &defs {
        assert_eq!(def.parameters_schema["type"], "object");
        assert!(is_known_tool(&def.name));
        assert_eq!(def.is_write, is_write_tool(&def.name));
    }
    assert!(defs.iter().any(|d| d.is_write));
    assert!(defs.iter().any(|d| !d.is_write));
}

#[test]
fn write_tool_classification() {
    assert!(is_write_tool("code_edit"));
    assert!(is_write_tool("code_write"));
    assert!(is_write_tool("code_worktree"));
    assert!(!is_write_tool("code_read"));
    assert!(!is_write_tool("code_diff"));
    assert!(!is_write_tool("nope"));
}

#[test]
fn lease_keys_cover_per_file_writes_only() {
    let args = json!({ "path": "src\\a.rs" });
    assert_eq!(lease_keys("code_edit", &args), vec!["code:file:src/a.rs"]);
    assert_eq!(lease_keys("code_write", &args), vec!["code:file:src/a.rs"]);
    assert!(lease_keys("code_read", &args).is_empty());
    assert_eq!(
        lease_keys("code_shell", &json!({ "command": "ls" })),
        ["code:worktree"]
    );
    assert_eq!(
        lease_keys("code_revert", &args),
        lease_keys("code_write", &args)
    );
    assert!(lease_keys("code_edit", &json!({})).is_empty());
}

#[test]
fn argument_helpers() {
    let args = json!({ "path": "a.rs", "flag": true, "n": 7 });
    assert_eq!(arg_str(&args, "path").unwrap(), "a.rs");
    assert!(arg_str(&args, "missing").is_err());
    assert_eq!(arg_str_opt(&args, "path").as_deref(), Some("a.rs"));
    assert!(arg_bool(&args, "flag", false));
    assert!(!arg_bool(&args, "absent", false));
    assert_eq!(arg_u64(&args, "n"), Some(7));
    assert_eq!(arg_u64(&args, "absent"), None);
}

#[test]
fn read_write_edit_roundtrip() {
    let root = temp_root("roundtrip");
    let w = write_file(&root, "src/a.rs", "one\ntwo\nthree\n", true).unwrap();
    assert!(w.created);
    assert_eq!(w.path, "src/a.rs");

    let r = read_file(&root, "src/a.rs", None, None, None).unwrap();
    assert_eq!(r.total_lines, 3);
    assert_eq!(r.content, "one\ntwo\nthree");
    assert!(!r.truncated);

    let sliced = read_file(&root, "src/a.rs", Some(2), Some(3), None).unwrap();
    assert_eq!(sliced.content, "two\nthree");
    assert_eq!(sliced.start_line, 2);
    assert_eq!(sliced.end_line, 3);

    let e = edit_file(&root, "src/a.rs", "two", "TWO", false).unwrap();
    assert_eq!(e.replacements, 1);
    assert_eq!(
        read_file(&root, "src/a.rs", None, None, None)
            .unwrap()
            .content,
        "one\nTWO\nthree"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn edit_requires_unique_match_unless_replace_all() {
    let root = temp_root("unique");
    write_file(&root, "a.txt", "x\nx\n", true).unwrap();
    let err = edit_file(&root, "a.txt", "x", "y", false).unwrap_err();
    assert_eq!(err.kind(), "conflict");

    let ok = edit_file(&root, "a.txt", "x", "y", true).unwrap();
    assert_eq!(ok.replacements, 2);
    assert_eq!(
        read_file(&root, "a.txt", None, None, None).unwrap().content,
        "y\ny"
    );

    assert_eq!(
        edit_file(&root, "a.txt", "", "z", false)
            .unwrap_err()
            .kind(),
        "invalid_argument"
    );
    assert_eq!(
        edit_file(&root, "a.txt", "absent", "z", false)
            .unwrap_err()
            .kind(),
        "not_found"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn read_rejects_binary_and_missing_files() {
    let root = temp_root("binary");
    std::fs::write(root.join("bin.dat"), [0u8, 1, 2]).unwrap();
    assert_eq!(
        read_file(&root, "bin.dat", None, None, None)
            .unwrap_err()
            .kind(),
        "invalid_argument"
    );
    assert_eq!(
        read_file(&root, "nope.txt", None, None, None)
            .unwrap_err()
            .kind(),
        "not_found"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn write_can_refuse_missing_parents() {
    let root = temp_root("parents");
    assert_eq!(
        write_file(&root, "deep/a.txt", "x", false)
            .unwrap_err()
            .kind(),
        "not_found"
    );
    assert!(write_file(&root, "deep/a.txt", "x", true).is_ok());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn all_tools_reject_path_escapes() {
    let root = temp_root("escape");
    for bad in [
        "../escape.txt",
        "a/../../escape.txt",
        "bad\0file",
        r"\\srv\share\x",
    ] {
        assert!(
            read_file(&root, bad, None, None, None).is_err(),
            "read {bad}"
        );
        assert!(write_file(&root, bad, "x", true).is_err(), "write {bad}");
        assert!(
            edit_file(&root, bad, "x", "y", false).is_err(),
            "edit {bad}"
        );
        assert!(guarded_path(&root, bad).is_err(), "guard {bad}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn read_truncates_at_max_bytes() {
    let root = temp_root("trunc");
    write_file(&root, "a.txt", "abcdefghij", true).unwrap();
    let out = read_file(&root, "a.txt", None, None, Some(3)).unwrap();
    assert_eq!(out.content, "abc");
    assert!(out.truncated);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn shell_spec_validates_and_clamps() {
    let root = temp_root("shell");
    assert!(shell_spec(&root, "   ", None).is_err());
    assert!(shell_spec(&root, "ls\0", None).is_err());

    let spec = shell_spec(&root, "echo hi", Some(999_999)).unwrap();
    assert_eq!(spec.timeout.as_secs(), MAX_SHELL_TIMEOUT_SECS);
    assert!(spec.args.last().map(String::as_str) == Some("echo hi"));
    assert!(
        spec.env
            .iter()
            .any(|(k, v)| k == "MERIDIAN_STUDIO" && v == "code")
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn diff_options_from_args() {
    let opts = diff_options(&json!({ "scope": "branch", "max_files": 3 }));
    assert_eq!(opts.scope, DiffScope::Branch);
    assert_eq!(opts.max_files, 3);
    let defaults = diff_options(&json!({}));
    assert_eq!(defaults.scope, DiffScope::All);
}

#[test]
fn resolve_cwd_prefers_worktree_when_present() {
    let ctx = StudioSessionCtx {
        studio_id: "code".into(),
        workspace_id: "ws".into(),
        root_path: PathBuf::from("/repo"),
        thread_id: "t".into(),
        role_id: "r".into(),
        focus_json: None,
    };
    let real = temp_root("cwd");
    let picked = resolve_cwd(&ctx, |_, _| real.clone());
    assert_eq!(picked, real);
    let fallback = resolve_cwd(&ctx, |_, root| root.join("does-not-exist"));
    assert_eq!(fallback, ctx.root_path);
    let _ = std::fs::remove_dir_all(&real);
}

#[test]
fn release_json_shape() {
    assert_eq!(release_json(ReleaseOutcome::Removed)["outcome"], "removed");
}

#[test]
fn edit_and_write_mid_write_failure_preserve_original_and_clean_temp_files() {
    let root = temp_root("atomic-fail");
    write_file(&root, "target.txt", "alpha\nbeta\ngamma\n", true).unwrap();

    let edit_err = edit_file_with_hooks(
        &root,
        "target.txt",
        "beta",
        "BETA",
        false,
        |tmp, _| {
            tmp.write_all(b"partial-corrupt")?;
            Err(std::io::Error::other("simulated mid-write failure"))
        },
        || {},
    )
    .unwrap_err();
    assert_eq!(edit_err.kind(), "io_failed");
    assert_eq!(
        std::fs::read_to_string(root.join("target.txt")).unwrap(),
        "alpha\nbeta\ngamma\n"
    );

    let write_err = write_file_with_hooks(
        &root,
        "target.txt",
        "full replacement",
        false,
        |tmp, _| {
            tmp.write_all(b"half")?;
            Err(std::io::Error::other("simulated overwrite failure"))
        },
        || {},
    )
    .unwrap_err();
    assert_eq!(write_err.kind(), "io_failed");
    assert_eq!(
        std::fs::read_to_string(root.join("target.txt")).unwrap(),
        "alpha\nbeta\ngamma\n"
    );

    let entries: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(entries, vec!["target.txt".to_string()]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn edit_and_overwrite_write_abort_on_concurrent_modification() {
    let root = temp_root("atomic-race");
    write_file(&root, "race.txt", "before\nline2\n", true).unwrap();
    let target = root.join("race.txt");

    let edit_err = edit_file_with_hooks(
        &root,
        "race.txt",
        "before",
        "after",
        false,
        |tmp, bytes| tmp.write_all(bytes),
        || {
            std::fs::write(&target, "external-edit-1\n").unwrap();
        },
    )
    .unwrap_err();
    assert_eq!(edit_err.kind(), "conflict");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "external-edit-1\n"
    );

    let write_err = write_file_with_hooks(
        &root,
        "race.txt",
        "overwrite-attempt\n",
        false,
        |tmp, bytes| tmp.write_all(bytes),
        || {
            std::fs::write(&target, "external-edit-2-longer\n").unwrap();
        },
    )
    .unwrap_err();
    assert_eq!(write_err.kind(), "conflict");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "external-edit-2-longer\n"
    );

    let entries: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(entries, vec!["race.txt".to_string()]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn read_enforces_streaming_max_bytes_limit_on_large_files() {
    let root = temp_root("read-stream-cap");
    let big_path = root.join("large.txt");
    let chunk = "0123456789abcdef\n";
    let mut big = String::with_capacity(chunk.len() * 16_384);
    for _ in 0..16_384 {
        big.push_str(chunk);
    }
    std::fs::write(&big_path, &big).unwrap();

    let out = read_file(&root, "large.txt", None, None, Some(128)).unwrap();
    assert!(out.truncated);
    assert!(out.content.len() <= 128);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn read_hard_caps_max_bytes_and_bounds_high_start_line_scan_budget() {
    let root = temp_root("read-hard-caps");
    let big_path = root.join("huge.txt");
    // Write ~5 MiB (exceeding both HARD_MAX_READ_BYTES = 2 MiB and MAX_READ_SCAN_BYTES = 4 MiB).
    let line = "0123456789abcdef0123456789abcdef\n";
    {
        let mut f = std::fs::File::create(&big_path).unwrap();
        let block = line.repeat(1024); // ~33 KiB
        for _ in 0..160 {
            f.write_all(block.as_bytes()).unwrap();
        }
    }

    // Requesting an enormous max_bytes is hard-capped at HARD_MAX_READ_BYTES.
    let capped = read_file(&root, "huge.txt", None, None, Some(100_000_000)).unwrap();
    assert!(capped.truncated);
    assert!(capped.content.len() <= HARD_MAX_READ_BYTES);

    // Scanning to start_line = 1_000_000 exceeds MAX_READ_SCAN_BYTES and fails boundedly.
    let err = read_file(&root, "huge.txt", Some(1_000_000), Some(1_000_010), None).unwrap_err();
    assert_eq!(err.kind(), "invalid_argument");
    assert!(err.to_string().contains("scan budget"));

    let _ = std::fs::remove_dir_all(&root);
}

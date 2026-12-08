use super::*;

#[test]
fn path_guard_checks_both_separator_styles_and_new_suffixes() {
    let t = Tree::new();
    let root = t.dir("project");
    for p in [
        "",
        ".",
        "..",
        "a/../b",
        r"..\other",
        "/\0",
        r"\\server\share",
        "//server/share",
        "a/.MERIDIAN/b",
        r"a\.Vw\b",
        r"C:file",
        "a.txt:payload",
        "NUL.txt",
        "COM1",
        "dir./a",
    ] {
        assert!(resolve_safe_workspace_path(&root, p).is_err(), "{p:?}");
    }
    assert_eq!(
        resolve_safe_workspace_path(&root, r"new\more/file.md")
            .unwrap()
            .abs_path,
        root.join("new/more/file.md")
    );
    assert!(resolve_safe_workspace_path(&root, t.path("project-other/file.md")).is_err());
    assert_eq!(
        resolve_canonical_path(root.join("new/t.txt")).unwrap(),
        root.join("new/t.txt")
    );
    assert!(!root.join("new").exists());
}

#[test]
fn symlink_ancestors_cannot_escape_or_alias_metadata() {
    let t = Tree::new();
    let root = t.dir("project");
    if !link_dir(&t.dir("other"), &root.join("out")) {
        #[cfg(windows)]
        {
            // Restricted Windows tokens can inspect the standard All Users junction.
            let home = std::env::home_dir().unwrap();
            let users = home.parent().unwrap();
            let junction = users.join("All Users");
            assert!(path_guard::is_link(
                &fs::symlink_metadata(&junction).unwrap()
            ));
            assert!(path_guard::no_symlinks(&junction.join("new")).is_err());
            assert!(resolve_safe_workspace_path(users, &junction).is_err());
            assert!(resolve_safe_workspace_path(users, junction.join("new/file.txt")).is_err());
            assert!(!scanner::plain_dir(&junction));
            return;
        }
    }
    assert!(link_dir(&t.dir("project/.meridian"), &root.join("hidden")));
    assert!(link_dir(&t.dir("project/plain"), &root.join("alias")));
    assert!(resolve_safe_workspace_path(&root, "out/new/file.txt").is_err());
    assert!(resolve_safe_workspace_path(&root, "hidden/file.txt").is_err());
    assert!(resolve_safe_workspace_path(&root, "alias").is_err());
    assert_eq!(
        resolve_safe_workspace_path(&root, "alias/file.txt")
            .unwrap()
            .abs_path,
        root.join("plain/file.txt")
    );
    assert!(node_write(&root, &json!({"path":"out/new/file.txt","text":"x"})).is_err());
    assert!(!t.path("other/new").exists());
}

#[test]
fn scanner_depth_limit_and_sample_size() {
    let t = Tree::new();
    let root = t.dir("p");
    for i in 0..45 {
        t.write(&format!("p/{i:02}.txt"), "");
    }
    t.write(&format!("p/{}yes", "d/".repeat(10)), "");
    t.write(&format!("p/{}no", "d/".repeat(11)), "");
    let scan = scan_workspace(&root).unwrap();
    assert_eq!(
        (scan.total_files, scan.sample_files.len(), scan.truncated),
        (46, 40, false)
    );
}

#[test]
fn checked_read_rejects_a_replaced_file_even_with_identical_metadata_length() {
    let t = Tree::new();
    let path = t.path("doc.txt");
    t.write("doc.txt", "first");
    let opened = path_guard::open_regular(&path).unwrap();
    fs::rename(&path, t.path("original")).unwrap();
    t.write("doc.txt", "other");
    assert!(path_guard::verify_open(&path, &opened).is_err());
    assert_eq!(
        node_read(&t.0, &json!({"path":"doc.txt"})).unwrap()["text"],
        "other"
    );
}

#[test]
fn publication_rejects_replaced_temp_and_leaves_the_replacement_intact() {
    let t = Tree::new();
    let dest = t.path("doc.txt");
    t.write("doc.txt", "previous");
    let swapped = std::cell::RefCell::new(None);
    let result = storage::atomic_write(
        &dest,
        |_| Ok(()),
        |f| Ok(f.write_all(b"new")?),
        || {
            let temp = fs::read_dir(&t.0)?
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|ext| ext == "tmp"))
                .unwrap();
            fs::rename(&temp, t.path("original-temp"))?;
            fs::write(&temp, b"replacement")?;
            *swapped.borrow_mut() = Some(temp);
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(&dest).unwrap(), b"previous");
    assert_eq!(
        fs::read(swapped.into_inner().unwrap()).unwrap(),
        b"replacement"
    );
}

#[test]
fn atomic_publication_rechecks_after_staging_and_cleans_up() {
    let t = Tree::new();
    let dest = t.path("doc.txt");
    t.write("doc.txt", "old");
    let published = std::cell::Cell::new(false);
    let result = storage::atomic_write(
        &dest,
        |p| {
            if published.get() && p == dest {
                return Err(ToolError::Invalid("changed target".into()));
            }
            Ok(())
        },
        |file| Ok(file.write_all(b"new")?),
        || {
            published.set(true);
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(dest).unwrap(), b"old");
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
}

#[test]
fn scanning_and_node_reads_enforce_the_worker_limits() {
    let t = Tree::new();
    for i in 0..2001 {
        t.write(&format!("{i:04}.txt"), b"");
    }
    let scan = scan_workspace(&t.0).unwrap();
    assert!(scan.truncated);
    assert_eq!(scan.total_files, 2000);
    assert_eq!(scan.by_extension[".txt"], 2000);
    let file = fs::File::create(t.path("big.txt")).unwrap();
    file.set_len(4 * 1024 * 1024 + 1).unwrap();
    assert!(node_read(&t.0, &json!({"path":"big.txt","start":1,"end":1})).is_err());
}

#[cfg(windows)]
#[test]
fn windows_sharing_retry_rechecks_before_rename() {
    use std::cell::{Cell, RefCell};
    use std::os::windows::fs::OpenOptionsExt;
    let t = Tree::new();
    t.write("doc.txt", "before");
    let dest = t.path("doc.txt");
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&dest)
        .unwrap();
    let holder = RefCell::new(Some(reader));
    let attempts = Cell::new(0);
    storage::atomic_write(
        &dest,
        |_| Ok(()),
        |f| Ok(f.write_all(b"after")?),
        || {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 2 {
                holder.borrow_mut().take();
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(attempts.get(), 2);
    assert_eq!(fs::read(dest).unwrap(), b"after");
}

#[test]
fn visible_rename_reports_directory_sync_failure() {
    let tmp = Tree::new();
    let parent = resolve_canonical_path(tmp.path("")).unwrap();
    let target = parent.join("file");
    let error = super::storage::atomic_write_locked(
        &target,
        &parent,
        |_| Ok(()),
        |f| Ok(f.write_all(b"saved")?),
        || Ok(()),
        |_| Err(std::io::Error::other("directory flush failed").into()),
    )
    .unwrap_err();
    assert!(matches!(error, ToolError::Io(e) if e.to_string() == "directory flush failed"));
    assert_eq!(fs::read(target).unwrap(), b"saved");
}

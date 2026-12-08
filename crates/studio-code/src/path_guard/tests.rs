use super::*;
use std::fs;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let mut p = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        p.push(format!("meridian-pg-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&p).expect("create temp dir");
        Self(fs::canonicalize(&p).expect("canonicalize temp dir"))
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn accepts_in_root_paths() {
    let tmp = TempDir::new("ok");
    let resolved = assert_within_root(tmp.path(), "src/main.rs").expect("in root");
    assert!(is_within(tmp.path(), &resolved));
    assert_eq!(
        assert_within_root(tmp.path(), ".").unwrap(),
        plain_path(tmp.path())
    );
}

#[test]
fn rejects_traversal_nul_and_unc() {
    let tmp = TempDir::new("bad");
    assert!(assert_within_root(tmp.path(), "../escape.txt").is_err());
    assert!(assert_within_root(tmp.path(), "a/../../escape.txt").is_err());
    assert!(assert_within_root(tmp.path(), "bad\0file.txt").is_err());
    assert!(assert_within_root(tmp.path(), r"\\server\share\file.rs").is_err());
    assert!(assert_within_root(tmp.path(), "//server/share/file.rs").is_err());
    assert!(assert_within_root(tmp.path(), "   ").is_err());
    assert!(assert_within_root(tmp.path(), "a\nb").is_err());
}

#[test]
fn rejects_absolute_paths_outside_root() {
    let tmp = TempDir::new("abs");
    let outside = std::env::temp_dir().join("definitely-outside-meridian.txt");
    assert!(assert_within_root(tmp.path(), &outside.to_string_lossy()).is_err());
}

#[test]
fn rejects_nonexistent_root() {
    let missing = std::env::temp_dir().join("meridian-pg-missing-root-xyz");
    let err = assert_within_root(&missing, "a.txt").unwrap_err();
    assert_eq!(err.kind(), "not_found");
}

#[test]
fn lexical_normalization_is_stable() {
    assert_eq!(
        normalize_lexical(Path::new("a/./b/../c")),
        PathBuf::from("a/c")
    );
    assert_eq!(normalize_lexical(Path::new("../x")), PathBuf::from("../x"));
}

#[test]
fn detects_parent_segments() {
    assert!(has_parent_dir_segment("a/../b"));
    assert!(!has_parent_dir_segment("a/b..c"));
}

#[test]
fn posix_rendering_uses_forward_slashes() {
    assert_eq!(to_posix(Path::new(r"a\b\c.rs")), "a/b/c.rs");
}

#[cfg(windows)]
#[test]
fn verbatim_drive_targets_resolve_under_either_root_spelling() {
    let tmp = TempDir::new("verbatim");
    let verbatim_root = tmp.path();
    let root = resolve_real_root(verbatim_root).unwrap();
    assert!(!root.as_os_str().to_string_lossy().starts_with(r"\\?\"));
    fs::write(root.join("existing.txt"), "ok").unwrap();

    for rel in ["existing.txt", "new/file.txt"] {
        let expected = root.join(rel);
        let verbatim = verbatim_root.join(rel);
        assert_eq!(
            assert_within_root(&root, &verbatim.to_string_lossy()).unwrap(),
            expected
        );
        assert_eq!(
            assert_within_root(verbatim_root, &expected.to_string_lossy()).unwrap(),
            expected
        );
    }
}

#[cfg(windows)]
#[test]
fn verbatim_unc_paths_remain_network_paths() {
    let unc = Path::new(r"\\server\share\folder");
    let verbatim = Path::new(r"\\?\UNC\server\share\folder");
    assert_eq!(plain_path(verbatim).as_ref(), unc);
    for path in [
        unc,
        verbatim,
        Path::new(r"\\.\device"),
        Path::new(r"\\?\other\folder"),
    ] {
        assert!(has_unc_or_control(path.to_str().unwrap()));
        assert_eq!(
            resolve_real_root(path).unwrap_err().kind(),
            "path_violation"
        );
        assert_eq!(
            assert_within_root(Path::new("."), path.to_str().unwrap())
                .unwrap_err()
                .kind(),
            "path_violation"
        );
    }
}

#[cfg(windows)]
#[test]
fn rejects_symlink_escape_on_windows() {
    let tmp = TempDir::new("sym");
    let outside = TempDir::new("sym-outside");
    fs::write(outside.path().join("secret.txt"), b"secret").unwrap();
    let link = tmp.path().join("link.txt");
    if std::os::windows::fs::symlink_file(outside.path().join("secret.txt"), &link).is_err() {
        return; // no symlink privilege on this host — guard still covered by lexical tests
    }
    assert!(assert_within_root(tmp.path(), "link.txt").is_err());
}

#[cfg(unix)]
#[test]
fn directory_sync_failure_is_reported_after_create_and_replace() {
    use std::io::Write;
    let tmp = TempDir::new("sync-error");
    let file = tmp.path().join("file");
    let mut parent = FileParent::new(tmp.path(), &file, false).unwrap();
    parent.sync_directory = |_| Err(std::io::Error::other("injected directory fsync failure"));
    for bytes in [b"create", b"update"] {
        let target = if file.exists() {
            ReplaceTarget::Existing {
                revision: parent.inspect_existing().unwrap().1,
                expected_bytes: Some(b"create"),
            }
        } else {
            ReplaceTarget::CreateNew
        };
        let err = parent
            .atomic_write_with(target, |temp| temp.write_all(bytes), || {})
            .unwrap_err();
        assert!(err.to_string().contains("injected directory fsync failure"));
        assert_eq!(fs::read(&file).unwrap(), bytes);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }
}

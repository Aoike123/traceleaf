use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "meridian-pg-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create temp dir: {e}"),
            }
        }
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(windows)]
fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    matches!(status, Ok(s) if s.success())
}

#[cfg(unix)]
fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[test]
fn validate_startup_paths_allows_canonical_default_and_separate_roots() {
    let base = TempDir::new();
    let data_dir = base.0.join("data");
    let db_path = data_dir.join("meridian.db");
    let default_wt = data_dir.join("worktrees");
    let separate_wt = base.0.join("worktrees");

    assert!(validate_startup_paths(&db_path, &data_dir, &default_wt).is_ok());
    assert!(validate_startup_paths(&db_path, &data_dir, &separate_wt).is_ok());
}

#[test]
fn validate_startup_paths_rejects_bad_spellings_and_mutual_containment() {
    let base = TempDir::new();
    let data_dir = base.0.join("data");
    let db_path = data_dir.join("meridian.db");
    let valid_wt = data_dir.join("worktrees");

    for bad in [
        Path::new(""),
        Path::new("   "),
        Path::new("relative/path"),
        Path::new("~/meridian"),
        Path::new(r"\\server\share\meridian"),
    ] {
        assert!(validate_startup_paths(bad, &data_dir, &valid_wt).is_err());
        assert!(validate_startup_paths(&db_path, bad, &valid_wt).is_err());
        assert!(validate_startup_paths(&db_path, &data_dir, bad).is_err());
    }

    // Parent traversal in spelling
    let dotdot = data_dir.join("..").join("escaped");
    assert!(validate_startup_paths(&db_path, &dotdot, &valid_wt).is_err());

    // Overlapping data_dir and worktree_root (other than data_dir/worktrees)
    assert!(validate_startup_paths(&db_path, &data_dir, &data_dir).is_err());
    assert!(validate_startup_paths(&db_path, &data_dir, &data_dir.join("vault")).is_err());
    assert!(validate_startup_paths(&db_path, &data_dir.join("sub"), &data_dir).is_err());
    assert!(validate_startup_paths(&valid_wt.join("meridian.db"), &data_dir, &valid_wt).is_err());
    assert!(validate_startup_paths(&data_dir, &data_dir, &valid_wt).is_err());
}

#[test]
fn validate_startup_paths_rejects_reparse_points_on_targets_ancestors_and_sidecars() {
    let base = TempDir::new();
    let real_target = base.0.join("real_target");
    fs::create_dir_all(&real_target).unwrap();

    let junction = base.0.join("junction_root");
    if !create_junction_or_dir_link(&real_target, &junction) {
        return;
    }

    let safe_data = base.0.join("safe_data");
    let safe_wt = base.0.join("safe_wt");
    let safe_db = safe_data.join("meridian.db");

    // Reparse point on data_dir target & ancestor
    assert!(validate_startup_paths(&junction.join("meridian.db"), &junction, &safe_wt).is_err());
    assert!(
        validate_startup_paths(
            &junction.join("nested/meridian.db"),
            &junction.join("nested"),
            &safe_wt
        )
        .is_err()
    );

    // Reparse point on worktree_root target & ancestor
    assert!(validate_startup_paths(&safe_db, &safe_data, &junction).is_err());
    assert!(validate_startup_paths(&safe_db, &safe_data, &junction.join("nested_wt")).is_err());

    // Reparse point on db_path or -wal/-shm sidecars (using directory junction at sidecar path)
    fs::create_dir_all(&safe_data).unwrap();
    let wal_link = base.0.join("safe_data").join("meridian.db-wal");
    if create_junction_or_dir_link(&real_target, &wal_link) {
        assert!(validate_startup_paths(&safe_db, &safe_data, &safe_wt).is_err());
        let _ = fs::remove_dir(&wal_link);
    }
    let shm_link = base.0.join("safe_data").join("meridian.db-shm");
    if create_junction_or_dir_link(&real_target, &shm_link) {
        assert!(validate_startup_paths(&safe_db, &safe_data, &safe_wt).is_err());
        let _ = fs::remove_dir(&shm_link);
    }
}

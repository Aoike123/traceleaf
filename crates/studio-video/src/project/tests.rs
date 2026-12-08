use super::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct TempDir(PathBuf);

impl TempDir {
    pub(super) fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "meridian-studio-video-{prefix}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            if !dir.exists() {
                fs::create_dir_all(&dir).expect("create temp dir");
                return Self(dir);
            }
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn store_target_locks_and_atomic_io() {
    let dir = TempDir::new("store");
    let file = dir.path().join("state/counter.json");
    let locks = TargetLockMap::new();

    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..25 {
                    locked_update_json(
                        &locks,
                        &file,
                        || 0u64,
                        |count| {
                            *count += 1;
                            Ok(())
                        },
                    )
                    .unwrap();
                }
            });
        }
    });

    let final_count: u64 = read_json(&file).unwrap();
    assert_eq!(final_count, 200);

    let v_file = dir.path().join("state/doc.json");
    let d1 = write_versioned_json(&locks, &v_file, Some(0), "v1".to_string()).unwrap();
    assert_eq!(d1.rev, 1);
    let conflict = write_versioned_json(&locks, &v_file, Some(0), "stale".to_string());
    assert!(matches!(
        conflict,
        Err(StoreError::RevisionConflict {
            expected: 0,
            actual: 1
        })
    ));
    let loaded: VersionedDoc<String> = read_versioned_json(&locks, &v_file).unwrap();
    assert_eq!(loaded.data, "v1");
}

#[test]
fn store_mixed_separator_stress_across_threads() {
    let dir = TempDir::new("store-mixed-sep");
    let locks = TargetLockMap::new();
    let slash_path = dir.path().join("state/counter.json");
    let backslash_path = dir.path().join("state\\counter.json");

    std::thread::scope(|s| {
        for tid in 0..8usize {
            let p_slash = &slash_path;
            let p_back = &backslash_path;
            let locks = &locks;
            s.spawn(move || {
                for iter in 0..100usize {
                    let target = if (tid + iter).is_multiple_of(2) {
                        p_slash
                    } else {
                        p_back
                    };
                    locked_update_json(
                        locks,
                        target,
                        || 0u64,
                        |count| {
                            *count += 1;
                            Ok(())
                        },
                    )
                    .unwrap();
                }
            });
        }
    });

    let final_count: u64 = read_json(&slash_path).unwrap();
    assert_eq!(final_count, 800);
}

#[test]
fn store_cross_process_lock_child_worker() {
    let Ok(target_str) = std::env::var("MERIDIAN_LOCK_CHILD_TARGET") else {
        return;
    };
    let iters: usize = std::env::var("MERIDIAN_LOCK_CHILD_ITERS")
        .expect("MERIDIAN_LOCK_CHILD_ITERS must be set for child worker")
        .parse()
        .expect("MERIDIAN_LOCK_CHILD_ITERS must be a valid usize");
    let target = PathBuf::from(target_str);
    let locks = TargetLockMap::new();
    for _ in 0..iters {
        locked_update_json(
            &locks,
            &target,
            || 0u64,
            |count| {
                *count += 1;
                Ok(())
            },
        )
        .unwrap();
    }
}

#[test]
fn store_cross_process_exclusion_across_spawned_processes() {
    let dir = TempDir::new("store-cross-proc");
    let target_slash = dir.path().join("state/counter.json");
    let target_backslash = dir.path().join("state\\counter.json");
    let exe = std::env::current_exe().expect("locate current test binary");

    let mut children = Vec::new();
    for target in [&target_slash, &target_backslash] {
        let child = std::process::Command::new(&exe)
            .arg("--exact")
            .arg("project::tests::store_cross_process_lock_child_worker")
            .arg("--nocapture")
            .env("MERIDIAN_LOCK_CHILD_TARGET", target)
            .env("MERIDIAN_LOCK_CHILD_ITERS", "100")
            .spawn()
            .expect("spawn child worker process");
        children.push(child);
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    for mut child in children {
        loop {
            if let Some(status) = child.try_wait().expect("poll child status") {
                assert!(status.success(), "child worker exited with {status}");
                break;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("timed out waiting for cross-process lock child worker");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    let final_count: u64 = read_json(&target_slash).unwrap();
    assert_eq!(final_count, 200);
}

#[test]
fn trash_store_enforces_external_data_dir_and_lifecycle() {
    let root = TempDir::new("trash");
    let project_root = root.path().join("my-video-project");
    let external_data = root.path().join("meridian-data");
    fs::create_dir_all(project_root.join("assets")).unwrap();
    fs::create_dir_all(&external_data).unwrap();

    // Gate #4: reject data_dir inside project_root
    assert!(matches!(
        ManagedTrashStore::new(project_root.join(".meridian"), "ws_1", &project_root),
        Err(TrashError::ExternalDataDirRequired(_))
    ));
    assert!(matches!(
        ManagedTrashStore::new(project_root.join(".vw"), "ws_1", &project_root),
        Err(TrashError::ExternalDataDirRequired(_))
    ));
    assert!(matches!(
        ManagedTrashStore::new(project_root.join("trash"), "ws_1", &project_root),
        Err(TrashError::ExternalDataDirRequired(_))
    ));

    let store = ManagedTrashStore::new(&external_data, "ws_test01", &project_root).unwrap();

    // Gate #4: reject .meridian / .vw segments inside project_root
    assert!(matches!(
        store.soft_delete(".vw/canvas.json", "human"),
        Err(TrashError::ForbiddenSegment(_))
    ));
    assert!(matches!(
        store.soft_delete("sub/.meridian/secret.json", "human"),
        Err(TrashError::ForbiddenSegment(_))
    ));

    // Soft-delete -> list -> cursor -> restore -> conflict -> purge
    let clip = project_root.join("assets/clip1.txt");
    fs::write(&clip, b"hello clip").unwrap();
    let entry = store.soft_delete("assets/clip1.txt", "human").unwrap();
    assert!(!clip.exists());
    assert!(store.trash_meta_path().exists());
    assert_eq!(store.list().unwrap().len(), 1);

    let cursor = store.read_deletion_cursor().unwrap();
    assert_eq!(cursor.deletion_epoch, 1);
    assert_eq!(cursor.deleted_paths, vec!["assets/clip1.txt"]);

    let since_0 = store.read_deletion_cursor_since(0).unwrap();
    assert_eq!(since_0.deleted_paths, vec!["assets/clip1.txt"]);

    let restored = store.restore(&entry.id).unwrap();
    assert_eq!(restored.relative_path, "assets/clip1.txt");
    assert_eq!(fs::read(&clip).unwrap(), b"hello clip");
    assert!(store.list().unwrap().is_empty());

    let entry2 = store.soft_delete("assets/clip1.txt", "human").unwrap();
    fs::write(&clip, b"replacement").unwrap();
    assert!(matches!(
        store.restore(&entry2.id),
        Err(TrashError::Conflict(_))
    ));
    assert_eq!(store.purge(Some(&entry2.id)).unwrap(), 1);
    assert!(store.list().unwrap().is_empty());
}

#[test]
fn trash_restore_moves_payload_before_removing_index_and_recovers_on_reopen() {
    // 1. Mid-restore failure after payload move+fsync but before trash-meta.json removal:
    //    payload is already durable at destination, trash-meta.json still retains entry until
    //    crash recovery completes cleanly on reopen.
    {
        let root = TempDir::new("trash-restore-crash");
        let project_root = root.path().join("project");
        let data_dir = root.path().join("data");
        fs::create_dir_all(project_root.join("assets")).unwrap();
        let store = ManagedTrashStore::new(&data_dir, "ws_restore", &project_root).unwrap();

        let clip = project_root.join("assets/take1.txt");
        let bytes = b"durable restored payload";
        fs::write(&clip, bytes).unwrap();
        let entry = store.soft_delete("assets/take1.txt", "human").unwrap();
        assert!(!clip.exists());

        let err = store
            .restore_with_overwrite_using(&entry.id, false, |dest| {
                // Payload MUST already be moved and readable at `dest` BEFORE index removal.
                assert_eq!(fs::read(dest).unwrap(), bytes);
                let ledger: TrashLedger = read_json(&store.trash_meta_path()).unwrap();
                assert!(
                    ledger.items.iter().any(|item| item.id == entry.id),
                    "trash index entry must not be removed before payload move completes"
                );
                Err(TrashError::Io(std::io::Error::other(
                    "simulated crash before index removal",
                )))
            })
            .unwrap_err();
        assert!(err.to_string().contains("simulated crash"));
        assert_eq!(fs::read(&clip).unwrap(), bytes);
        assert!(store.journal_path().exists());

        // Reopen reconciles `Restored` journal: removes entry from trash-meta.json and cleans journal.
        let reopened = ManagedTrashStore::new(&data_dir, "ws_restore", &project_root).unwrap();
        assert!(!reopened.journal_path().exists());
        assert!(reopened.list().unwrap().is_empty());
        assert_eq!(fs::read(&clip).unwrap(), bytes);
    }

    // 2. Partial cross-volume restore crash (`PendingRestore` with payload in restore staging):
    //    reopening completes the partial move to destination and removes the index entry.
    {
        let root = TempDir::new("trash-restore-partial");
        let project_root = root.path().join("project");
        let data_dir = root.path().join("data");
        fs::create_dir_all(project_root.join("assets")).unwrap();
        let store = ManagedTrashStore::new(&data_dir, "ws_partial", &project_root).unwrap();

        let clip = project_root.join("assets/take2.txt");
        let bytes = b"cross-volume restore payload";
        fs::write(&clip, bytes).unwrap();
        let entry = store.soft_delete("assets/take2.txt", "human").unwrap();

        let stage_dir = store
            .state_dir()
            .join(format!(".trash-restore-stage-{}.tmp", entry.id));
        fs::create_dir_all(&stage_dir).unwrap();
        let staged_payload = stage_dir.join("original");
        fs::rename(store.payload_dir().join(&entry.id), &staged_payload).unwrap();

        atomic_write_json(
            &store.journal_path(),
            &TrashJournal {
                version: 1,
                workspace_id: "ws_partial".into(),
                state: TrashJournalState::PendingRestore,
                entry: entry.clone(),
                source_staging_path: Some(staged_payload.clone()),
                target_payload_path: Some(store.payload_dir().join(&entry.id)),
                source_identity: Some(trash::TrashSourceIdentity {
                    is_dir: false,
                    size_bytes: bytes.len() as u64,
                    sha256: Some(crate::tools::hash::sha256_hex(bytes)),
                    volume_serial: None,
                    file_index: None,
                }),
            },
        )
        .unwrap();

        let reopened = ManagedTrashStore::new(&data_dir, "ws_partial", &project_root).unwrap();
        assert!(!reopened.journal_path().exists());
        assert!(!staged_payload.exists());
        assert!(reopened.list().unwrap().is_empty());
        assert_eq!(fs::read(&clip).unwrap(), bytes);
    }

    // 3. Failed restore before move (occupied destination without overwrite) keeps index & payload.
    {
        let root = TempDir::new("trash-restore-fail");
        let project_root = root.path().join("project");
        let data_dir = root.path().join("data");
        fs::create_dir_all(project_root.join("assets")).unwrap();
        let store = ManagedTrashStore::new(&data_dir, "ws_fail", &project_root).unwrap();

        let clip = project_root.join("assets/take3.txt");
        fs::write(&clip, b"trashed").unwrap();
        let entry = store.soft_delete("assets/take3.txt", "human").unwrap();
        fs::write(&clip, b"occupant").unwrap();

        assert!(matches!(
            store.restore(&entry.id),
            Err(TrashError::Conflict(_))
        ));
        assert_eq!(store.list().unwrap(), vec![entry.clone()]);
        assert!(store.payload_dir().join(&entry.id).exists());
        assert!(!store.journal_path().exists());
    }
}

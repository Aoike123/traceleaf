use super::*;
use crate::project::tests::TempDir;

#[test]
fn cross_volume_copy_preserves_staging_siblings_and_existing_destinations() {
    let tmp = TempDir::new("trash-staging");
    let root = resolve_canonical_path(tmp.path()).unwrap();
    let src = root.join("source");
    let dst = root.join("scene.txt");
    let sentinel = dst.with_extension("staging");
    fs::write(&sentinel, b"unrelated").unwrap();
    fs::write(&src, b"payload").unwrap();
    fs::write(&dst, b"occupied").unwrap();
    assert!(matches!(
        payload::copy_across_volumes(&src, &dst, false),
        Err(TrashError::Conflict(_))
    ));
    assert_eq!(fs::read(&dst).unwrap(), b"occupied");
    payload::copy_across_volumes(&src, &dst, true).unwrap();
    assert_eq!(fs::read(&dst).unwrap(), b"payload");
    assert_eq!(fs::read(&sentinel).unwrap(), b"unrelated");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("child"), b"directory payload").unwrap();
    fs::remove_file(&dst).unwrap();
    payload::copy_across_volumes(&src, &dst, false).unwrap();
    assert_eq!(fs::read(dst.join("child")).unwrap(), b"directory payload");
    assert_eq!(fs::read(&sentinel).unwrap(), b"unrelated");
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}

#[test]
fn restore_requires_explicit_overwrite_and_replaces_only_the_link_entry() {
    let tmp = TempDir::new("trash-dangling");
    let project = tmp.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = ManagedTrashStore::new(tmp.path().join("data"), "ws", &project).unwrap();
    let dest = project.join("clip.txt");
    let referent = tmp.path().join("referent");
    fs::write(&dest, b"original").unwrap();
    let entry = store.soft_delete("clip.txt", "test").unwrap();
    #[cfg(unix)]
    let dangling = {
        std::os::unix::fs::symlink(&referent, &dest).unwrap();
        true
    };
    #[cfg(windows)]
    let dangling = match std::os::windows::fs::symlink_file(&referent, &dest) {
        Ok(()) => true,
        Err(e) if matches!(e.raw_os_error(), Some(5 | 1314)) => {
            // Restricted Windows tokens can still verify that replacing an
            // occupied name never writes through it to another file.
            fs::write(&referent, b"untouched").unwrap();
            fs::hard_link(&referent, &dest).unwrap();
            false
        }
        Err(e) => panic!("{e}"),
    };
    assert!(matches!(
        store.restore(&entry.id),
        Err(TrashError::Conflict(_))
    ));
    assert_eq!(is_link(&fs::symlink_metadata(&dest).unwrap()), dangling);
    assert_eq!(store.list().unwrap(), vec![entry.clone()]);
    store.restore_with_overwrite(&entry.id, true).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"original");
    if dangling {
        assert!(fs::symlink_metadata(referent).is_err());
    } else {
        assert_eq!(fs::read(referent).unwrap(), b"untouched");
    }
}

#[test]
fn soft_delete_index_failure_preserves_source_and_both_previous_indexes() {
    for previous in [false, true] {
        for failed in [TRASH_META_FILE, DELETION_CURSOR_FILE] {
            let tmp = TempDir::new("trash-rollback");
            let project = tmp.path().join("project");
            fs::create_dir(&project).unwrap();
            let store = ManagedTrashStore::new(tmp.path().join("data"), "ws", &project).unwrap();
            if previous {
                fs::write(project.join("prior"), b"previous payload").unwrap();
                store.soft_delete("prior", "test").unwrap();
            }
            let before = (store.list().unwrap(), store.read_deletion_cursor().unwrap());
            let source = project.join("clip.txt");
            fs::write(&source, b"original bytes").unwrap();
            let error = store
                .soft_delete_using("clip.txt", "test", |staged, index| {
                    if index.ends_with(failed) {
                        return Err(std::io::Error::other("injected index write failure"));
                    }
                    fs::rename(staged, index)
                })
                .unwrap_err();
            assert!(error.to_string().contains("injected index write failure"));
            assert_eq!(fs::read(&source).unwrap(), b"original bytes");
            assert_eq!(
                (store.list().unwrap(), store.read_deletion_cursor().unwrap()),
                before
            );
            assert_eq!(store.trash_meta_path().exists(), previous);
            assert_eq!(store.deletion_cursor_path().exists(), previous);
            assert_eq!(
                fs::read_dir(store.payload_dir()).unwrap().count(),
                usize::from(previous)
            );
            let entry = store.soft_delete("clip.txt", "test").unwrap();
            store.restore(&entry.id).unwrap();
        }
    }
}

#[test]
fn crash_recovery_reconciles_pending_trash_moved_and_committed_journals() {
    // 1. pending_trash with source still present and partial payload -> discards partial payload & journal.
    {
        let tmp = TempDir::new("trash-recover-pending-src");
        let project = tmp.path().join("project");
        let data = tmp.path().join("data");
        fs::create_dir_all(&project).unwrap();
        let store = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();
        let src = project.join("clip.txt");
        fs::write(&src, b"live bytes").unwrap();

        let id = "t_00000000000100000001000000000001".to_string();
        let entry = TrashEntry {
            id: id.clone(),
            workspace_id: "ws_rec".into(),
            relative_path: "clip.txt".into(),
            name: "clip.txt".into(),
            is_dir: false,
            size_bytes: 10,
            actor: "test".into(),
            deleted_at_ms: 100,
        };
        fs::create_dir_all(store.payload_dir()).unwrap();
        fs::write(store.payload_dir().join(&id), b"partial").unwrap();
        atomic_write_json(
            &store.journal_path(),
            &TrashJournal {
                version: 1,
                workspace_id: "ws_rec".into(),
                state: TrashJournalState::PendingTrash,
                entry,
                source_staging_path: None,
                target_payload_path: None,
                source_identity: None,
            },
        )
        .unwrap();

        let reopened = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();
        assert!(!reopened.journal_path().exists());
        assert!(!reopened.payload_dir().join(&id).exists());
        assert_eq!(fs::read(&src).unwrap(), b"live bytes");
        assert!(reopened.list().unwrap().is_empty());
        assert_eq!(reopened.read_deletion_cursor().unwrap().deletion_epoch, 0);
    }

    // 2. pending_trash with source already moved to payload_dir -> rolls back payload to source.
    {
        let tmp = TempDir::new("trash-recover-pending-moved");
        let project = tmp.path().join("project");
        let data = tmp.path().join("data");
        fs::create_dir_all(&project).unwrap();
        let store = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();

        let id = "t_00000000000100000001000000000002".to_string();
        let entry = TrashEntry {
            id: id.clone(),
            workspace_id: "ws_rec".into(),
            relative_path: "sub/clip.txt".into(),
            name: "clip.txt".into(),
            is_dir: false,
            size_bytes: 14,
            actor: "test".into(),
            deleted_at_ms: 200,
        };
        fs::create_dir_all(store.payload_dir()).unwrap();
        fs::write(store.payload_dir().join(&id), b"moved payload!").unwrap();
        atomic_write_json(
            &store.journal_path(),
            &TrashJournal {
                version: 1,
                workspace_id: "ws_rec".into(),
                state: TrashJournalState::PendingTrash,
                entry,
                source_staging_path: None,
                target_payload_path: None,
                source_identity: None,
            },
        )
        .unwrap();

        let reopened = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();
        assert!(!reopened.journal_path().exists());
        assert!(!reopened.payload_dir().join(&id).exists());
        assert_eq!(
            fs::read(project.join("sub/clip.txt")).unwrap(),
            b"moved payload!"
        );
        assert!(reopened.list().unwrap().is_empty());
    }

    // 3. moved state without updated ledger/cursor -> rolls forward ledger + cursor, allows restore.
    {
        let tmp = TempDir::new("trash-recover-moved");
        let project = tmp.path().join("project");
        let data = tmp.path().join("data");
        fs::create_dir_all(&project).unwrap();
        let store = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();

        let id = "t_00000000000100000001000000000003".to_string();
        let entry = TrashEntry {
            id: id.clone(),
            workspace_id: "ws_rec".into(),
            relative_path: "assets/shot.txt".into(),
            name: "shot.txt".into(),
            is_dir: false,
            size_bytes: 12,
            actor: "test".into(),
            deleted_at_ms: 300,
        };
        fs::create_dir_all(store.payload_dir()).unwrap();
        fs::write(store.payload_dir().join(&id), b"trashed shot").unwrap();
        atomic_write_json(
            &store.journal_path(),
            &TrashJournal {
                version: 1,
                workspace_id: "ws_rec".into(),
                state: TrashJournalState::Moved,
                entry: entry.clone(),
                source_staging_path: None,
                target_payload_path: None,
                source_identity: None,
            },
        )
        .unwrap();

        let reopened = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();
        assert!(!reopened.journal_path().exists());
        assert_eq!(reopened.list().unwrap(), vec![entry]);
        let cursor = reopened.read_deletion_cursor().unwrap();
        assert_eq!(cursor.deletion_epoch, 1);
        assert_eq!(cursor.deleted_paths, vec!["assets/shot.txt"]);

        reopened.restore(&id).unwrap();
        assert_eq!(
            fs::read(project.join("assets/shot.txt")).unwrap(),
            b"trashed shot"
        );
    }

    // 4. moved state with ledger already updated but cursor missing -> completes cursor without duplicating ledger.
    {
        let tmp = TempDir::new("trash-recover-partial-moved");
        let project = tmp.path().join("project");
        let data = tmp.path().join("data");
        fs::create_dir_all(&project).unwrap();
        let store = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();

        let id = "t_00000000000100000001000000000004".to_string();
        let entry = TrashEntry {
            id: id.clone(),
            workspace_id: "ws_rec".into(),
            relative_path: "shot2.txt".into(),
            name: "shot2.txt".into(),
            is_dir: false,
            size_bytes: 5,
            actor: "test".into(),
            deleted_at_ms: 400,
        };
        fs::create_dir_all(store.payload_dir()).unwrap();
        fs::write(store.payload_dir().join(&id), b"hello").unwrap();
        atomic_write_json(
            &store.trash_meta_path(),
            &TrashLedger {
                version: 1,
                workspace_id: "ws_rec".into(),
                items: vec![entry.clone()],
            },
        )
        .unwrap();
        atomic_write_json(
            &store.journal_path(),
            &TrashJournal {
                version: 1,
                workspace_id: "ws_rec".into(),
                state: TrashJournalState::Moved,
                entry,
                source_staging_path: None,
                target_payload_path: None,
                source_identity: None,
            },
        )
        .unwrap();

        let reopened = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();
        assert!(!reopened.journal_path().exists());
        assert_eq!(reopened.list().unwrap().len(), 1);
        let cursor = reopened.read_deletion_cursor().unwrap();
        assert_eq!(cursor.deletion_epoch, 1);
        assert_eq!(cursor.deleted_paths, vec!["shot2.txt"]);
    }

    // 5. committed state with leftover journal and stale staging dir -> cleans up cleanly.
    {
        let tmp = TempDir::new("trash-recover-committed");
        let project = tmp.path().join("project");
        let data = tmp.path().join("data");
        fs::create_dir_all(&project).unwrap();
        let store = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();

        fs::write(project.join("done.txt"), b"done").unwrap();
        let committed_entry = store.soft_delete("done.txt", "test").unwrap();
        let stale_stage = store.state_dir().join(".meridian-restore-999-1.tmp");
        fs::create_dir_all(&stale_stage).unwrap();
        atomic_write_json(
            &store.journal_path(),
            &TrashJournal {
                version: 1,
                workspace_id: "ws_rec".into(),
                state: TrashJournalState::Committed,
                entry: committed_entry.clone(),
                source_staging_path: None,
                target_payload_path: None,
                source_identity: None,
            },
        )
        .unwrap();

        let reopened = ManagedTrashStore::new(&data, "ws_rec", &project).unwrap();
        assert!(!reopened.journal_path().exists());
        assert!(!stale_stage.exists());
        assert_eq!(reopened.list().unwrap(), vec![committed_entry]);
    }
}

#[test]
fn crash_recovery_restores_from_source_staging_path_and_preserves_journal_when_all_copies_missing()
{
    // 1. Source moved to cross-volume source_staging_path, target_payload_path absent -> restores source and verifies identity.
    {
        let tmp = TempDir::new("trash-recover-src-staging");
        let project = tmp.path().join("project");
        let data = tmp.path().join("data");
        fs::create_dir_all(&project).unwrap();
        let store = ManagedTrashStore::new(&data, "ws_stg", &project).unwrap();

        let id = "t_00000000000100000001000000000010".to_string();
        let bytes = b"critical cross-volume bytes";
        let stage_dir = project.join(format!(".trash-stage-{id}.tmp"));
        fs::create_dir_all(&stage_dir).unwrap();
        let stage_file = stage_dir.join("original");
        fs::write(&stage_file, bytes).unwrap();
        let entry = TrashEntry {
            id: id.clone(),
            workspace_id: "ws_stg".into(),
            relative_path: "clip.txt".into(),
            name: "clip.txt".into(),
            is_dir: false,
            size_bytes: bytes.len() as u64,
            actor: "test".into(),
            deleted_at_ms: 500,
        };
        let identity = TrashSourceIdentity {
            is_dir: false,
            size_bytes: bytes.len() as u64,
            sha256: Some(crate::tools::hash::sha256_hex(bytes)),
            volume_serial: None,
            file_index: None,
        };
        atomic_write_json(
            &store.journal_path(),
            &TrashJournal {
                version: 1,
                workspace_id: "ws_stg".into(),
                state: TrashJournalState::PendingTrash,
                entry,
                source_staging_path: Some(stage_file.clone()),
                target_payload_path: Some(store.payload_dir().join(&id)),
                source_identity: Some(identity),
            },
        )
        .unwrap();

        let reopened = ManagedTrashStore::new(&data, "ws_stg", &project).unwrap();
        assert!(!reopened.journal_path().exists());
        assert!(!stage_file.exists());
        assert!(!stage_dir.exists());
        assert_eq!(fs::read(project.join("clip.txt")).unwrap(), bytes);
    }

    // 2. PendingTrash with zero intact copies anywhere -> recovery fails AND preserves journal.
    {
        let tmp = TempDir::new("trash-preserve-journal");
        let project = tmp.path().join("project");
        let data = tmp.path().join("data");
        fs::create_dir_all(&project).unwrap();
        let store = ManagedTrashStore::new(&data, "ws_miss", &project).unwrap();

        let id = "t_00000000000100000001000000000011".to_string();
        let entry = TrashEntry {
            id: id.clone(),
            workspace_id: "ws_miss".into(),
            relative_path: "missing.txt".into(),
            name: "missing.txt".into(),
            is_dir: false,
            size_bytes: 12,
            actor: "test".into(),
            deleted_at_ms: 600,
        };
        atomic_write_json(
            &store.journal_path(),
            &TrashJournal {
                version: 1,
                workspace_id: "ws_miss".into(),
                state: TrashJournalState::PendingTrash,
                entry,
                source_staging_path: Some(project.join(format!(".trash-stage-{id}.tmp/original"))),
                target_payload_path: Some(store.payload_dir().join(&id)),
                source_identity: Some(TrashSourceIdentity {
                    is_dir: false,
                    size_bytes: 12,
                    sha256: Some("00".repeat(32)),
                    volume_serial: None,
                    file_index: None,
                }),
            },
        )
        .unwrap();

        let err = ManagedTrashStore::new(&data, "ws_miss", &project).unwrap_err();
        assert!(matches!(err, TrashError::CorruptLedger(_)), "{err:?}");
        assert!(
            store.journal_path().exists(),
            "journal must remain preserved until at least one intact copy is verified"
        );
    }
}

#[test]
fn cross_volume_publish_failure_with_recreated_target_preserves_original_and_recovers() {
    // 1. Payload-level CrossVolumeOutcome distinguishes RolledBack vs OriginalStaged.
    {
        let tmp = TempDir::new("trash-cv-outcome");
        let root = resolve_canonical_path(tmp.path()).unwrap();
        let src = root.join("clip.txt");
        let dst = root.join("payload.bin");
        let stage_dir = root.join(".trash-stage-test.tmp");
        let staged = stage_dir.join("original");
        fs::write(&src, b"original payload").unwrap();

        // Publish fails and source is NOT recreated -> RolledBack.
        let (outcome, err) = payload::copy_across_volumes_with_publish_hook(
            &src,
            &dst,
            false,
            Some(&staged),
            |_, _, _| Err(TrashError::Io(std::io::Error::other("simulated disk full"))),
        )
        .unwrap();
        assert_eq!(outcome, CrossVolumeOutcome::PrePublishFailed);
        assert!(err.is_some());
        assert_eq!(fs::read(&src).unwrap(), b"original payload");
        assert!(!staged.exists());

        // Publish fails AND target `src` is recreated by another actor -> OriginalStaged.
        let (outcome, err) = payload::copy_across_volumes_with_publish_hook(
            &src,
            &dst,
            false,
            Some(&staged),
            |_, _, _| {
                fs::write(&src, b"recreated by sync").unwrap();
                Err(TrashError::Io(std::io::Error::other(
                    "simulated publish fail",
                )))
            },
        )
        .unwrap();
        assert_eq!(
            outcome,
            CrossVolumeOutcome::OriginalStaged {
                staged_path: staged.clone()
            }
        );
        assert!(matches!(err, Some(TrashError::Conflict(_))));
        assert_eq!(fs::read(&src).unwrap(), b"recreated by sync");
        assert_eq!(fs::read(&staged).unwrap(), b"original payload");
    }

    // 2. Full ManagedTrashStore flow preserves staged original & journal, enters recoverable conflict,
    //    and recovers once the conflicting occupant is cleared.
    {
        let tmp = TempDir::new("trash-cv-store-conflict");
        let project = tmp.path().join("project");
        let data = tmp.path().join("data");
        fs::create_dir_all(&project).unwrap();
        let store = ManagedTrashStore::new(&data, "ws_cv", &project).unwrap();

        let src = project.join("scene.txt");
        fs::write(&src, b"critical original bytes").unwrap();

        let err = store
            .soft_delete_cross_volume_with_publish_hook("scene.txt", "test", |_, _, _| {
                fs::write(&src, b"newly synced occupant").unwrap();
                Err(TrashError::Io(std::io::Error::other(
                    "injected cross-volume failure",
                )))
            })
            .unwrap_err();
        assert!(matches!(err, TrashError::Conflict(_)), "{err:?}");

        // Recreated occupant is intact AND journal + staged original are preserved.
        assert_eq!(fs::read(&src).unwrap(), b"newly synced occupant");
        assert!(
            store.journal_path().exists(),
            "recovery journal must never be cleared when rollback encounters a new occupant"
        );
        let journal: TrashJournal = read_json(&store.journal_path()).unwrap();
        let staged_path = journal
            .source_staging_path
            .as_ref()
            .expect("staged path recorded in journal");
        assert_eq!(
            fs::read(staged_path).unwrap(),
            b"critical original bytes",
            "staged original must never be deleted on rollback conflict"
        );

        // Reopening while the new occupant still occupies `scene.txt` must fail with Conflict
        // and preserve BOTH the new occupant and the staged original.
        let reopen_err = ManagedTrashStore::new(&data, "ws_cv", &project).unwrap_err();
        assert!(
            matches!(reopen_err, TrashError::Conflict(_)),
            "{reopen_err:?}"
        );
        assert_eq!(fs::read(&src).unwrap(), b"newly synced occupant");
        assert_eq!(fs::read(staged_path).unwrap(), b"critical original bytes");
        assert!(store.journal_path().exists());

        // Once the conflicting occupant is moved aside, reopening recovers the original cleanly.
        fs::remove_file(&src).unwrap();
        let recovered = ManagedTrashStore::new(&data, "ws_cv", &project).unwrap();
        assert_eq!(fs::read(&src).unwrap(), b"critical original bytes");
        assert!(!staged_path.exists());
        assert!(!recovered.journal_path().exists());
        assert!(recovered.list().unwrap().is_empty());
    }
}

#[test]
fn trash_store_rejects_git_case_dot_short_name_and_symlink_targets() {
    let tmp = TempDir::new("trash-reserved-git");
    let project = tmp.path().join("project");
    let data = tmp.path().join("data");
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::write(project.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();

    // Project root itself cannot be `.git` / `.GIT`
    assert!(matches!(
        ManagedTrashStore::new(&data, "ws_git", project.join(".git")),
        Err(TrashError::ForbiddenSegment(_))
    ));
    assert!(matches!(
        ManagedTrashStore::new(&data, "ws_git", project.join(".GIT")),
        Err(TrashError::ForbiddenSegment(_))
    ));

    let store = ManagedTrashStore::new(&data, "ws_git", &project).unwrap();
    for bad in [
        ".git",
        ".GIT",
        ".git/HEAD",
        ".GIT/HEAD",
        ".git.",
        "sub/.git/config",
    ] {
        assert!(
            store.soft_delete(bad, "test").is_err(),
            "expected rejection for {bad}"
        );
    }
    assert!(project.join(".git/HEAD").exists());

    // Windows NTFS 8.3 short-name check when created by filesystem
    #[cfg(windows)]
    if project.join("GIT~1").exists() {
        assert!(store.soft_delete("GIT~1", "test").is_err());
        assert!(store.soft_delete("GIT~1/HEAD", "test").is_err());
    }

    // Symlink/junction targeting `.git`
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(project.join(".git"), project.join("git_link")).unwrap();
        assert!(store.soft_delete("git_link", "test").is_err());
        assert!(store.soft_delete("git_link/HEAD", "test").is_err());
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(project.join(".git"), project.join("git_link")).is_ok()
        {
            assert!(store.soft_delete("git_link", "test").is_err());
            assert!(store.soft_delete("git_link/HEAD", "test").is_err());
        } else {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(project.join("git_link"))
                .arg(project.join(".git"))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            if matches!(status, Ok(s) if s.success()) {
                assert!(store.soft_delete("git_link", "test").is_err());
                assert!(store.soft_delete("git_link/HEAD", "test").is_err());
            }
        }
    }
}

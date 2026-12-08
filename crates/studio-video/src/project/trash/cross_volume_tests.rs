use super::*;
use crate::project::tests::TempDir;
use crate::tools::node_write;
use serde_json::json;
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn node_save_during_cross_volume_delete_preserves_both_versions() {
    let temp = TempDir::new("cross-volume-save");
    let project = temp.path().join("project");
    fs::create_dir_all(project.join("scene")).unwrap();
    let store = ManagedTrashStore::new(temp.path().join("data"), "ws", &project).unwrap();
    let save =
        |text| node_write(&project, &json!({"path":"scene/script.txt","text":text})).unwrap();
    save("saved before delete");
    std::thread::scope(|threads| {
        let (copy_ready, copying) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let delete = threads.spawn(|| {
            store.soft_delete_cross_volume_with_publish_hook(
                "scene",
                "actor",
                move |copy, dst, _| {
                    copy_ready.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(10)).unwrap();
                    Ok(fs::rename(copy, dst)?)
                },
            )
        });
        copying.recv_timeout(Duration::from_secs(10)).unwrap();
        let (attempt, attempted) = mpsc::channel();
        let (done, saved) = mpsc::channel();
        threads.spawn(move || {
            attempt.send(()).unwrap();
            save("saved during delete");
            done.send(()).unwrap();
        });
        attempted.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            saved.recv_timeout(Duration::from_millis(150)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        release.send(()).unwrap();
        let entry = delete.join().unwrap().unwrap();
        saved.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            fs::read(project.join("scene/script.txt")).unwrap(),
            b"saved during delete"
        );
        fs::rename(project.join("scene"), project.join("new scene")).unwrap();
        store.restore(&entry.id).unwrap();
        assert_eq!(
            fs::read(project.join("scene/script.txt")).unwrap(),
            b"saved before delete"
        );
    });
}

#[test]
fn published_pending_sync_keeps_original_until_verified_index_commit() {
    let temp = TempDir::new("published-sync");
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir_all(project.join("scene/empty")).unwrap();
    fs::write(project.join("scene/file"), b"original").unwrap();
    let store = ManagedTrashStore::new(&data, "ws", &project).unwrap();
    store
        .soft_delete_cross_volume_with_publish_hook("scene", "actor", |copy, dst, _| {
            fs::rename(copy, dst)?;
            Err(TrashError::Io(std::io::Error::other(
                "sync failed after publish",
            )))
        })
        .unwrap_err();
    let j: TrashJournal = read_json(&store.journal_path()).unwrap();
    assert_eq!(j.state, TrashJournalState::PublishedPendingSync);
    let original = j.source_staging_path.unwrap();
    let payload = j.target_payload_path.unwrap();
    assert!(original.join("empty").is_dir());
    assert!(!store.trash_meta_path().exists());
    assert!(!store.deletion_cursor_path().exists());
    fs::write(payload.join("file"), b"modified").unwrap(); // same length
    assert!(ManagedTrashStore::new(&data, "ws", &project).is_err());
    assert!(store.journal_path().exists());
    assert_eq!(fs::read(original.join("file")).unwrap(), b"original");
    fs::write(payload.join("file"), b"original").unwrap();
    let reopened = ManagedTrashStore::new(&data, "ws", &project).unwrap();
    assert_eq!(reopened.list().unwrap(), std::slice::from_ref(&j.entry));
    assert_eq!(
        reopened.read_deletion_cursor().unwrap().transaction,
        Some(j.entry.id)
    );
    assert!(!original.exists());
    assert!(!reopened.journal_path().exists());
}

#[test]
fn pre_publish_failure_keeps_journal_until_both_indexes_agree() {
    let temp = TempDir::new("pre-publish");
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("file"), b"saved").unwrap();
    let store = ManagedTrashStore::new(&data, "ws", &project).unwrap();
    store
        .soft_delete_cross_volume_with_publish_hook("file", "actor", |_, _, _| {
            Err(TrashError::Io(std::io::Error::other("rename failed")))
        })
        .unwrap_err();
    let j: TrashJournal = read_json(&store.journal_path()).unwrap();
    assert_eq!(j.state, TrashJournalState::PrePublishFailed);
    let ledger = TrashLedger {
        version: 1,
        workspace_id: "ws".into(),
        items: vec![j.entry.clone()],
    };
    atomic_write_json(&store.trash_meta_path(), &ledger).unwrap();
    assert!(ManagedTrashStore::new(&data, "ws", &project).is_err());
    fs::remove_file(store.trash_meta_path()).unwrap();
    let cursor = store
        .next_deletion_cursor(&j.entry.id, &[String::from("file")])
        .unwrap();
    atomic_write_json(&store.deletion_cursor_path(), &cursor).unwrap();
    assert!(ManagedTrashStore::new(&data, "ws", &project).is_err());
    assert!(store.journal_path().exists());
    fs::remove_file(store.deletion_cursor_path()).unwrap();
    let reopened = ManagedTrashStore::new(&data, "ws", &project).unwrap();
    assert!(reopened.list().unwrap().is_empty());
    assert_eq!(
        reopened.read_deletion_cursor().unwrap(),
        DeletionCursor::default()
    );
    assert!(!reopened.journal_path().exists());
    assert_eq!(fs::read(project.join("file")).unwrap(), b"saved");
}

#[test]
fn index_rename_that_reports_failure_keeps_the_original_for_recovery() {
    let temp = TempDir::new("ambiguous-index");
    let project = temp.path().join("project");
    let data = temp.path().join("data");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("file"), b"saved").unwrap();
    let store = ManagedTrashStore::new(&data, "ws", &project).unwrap();
    store
        .soft_delete_with_move_hook(
            "file",
            "actor",
            |staged, target| {
                fs::rename(staged, target)?;
                if target.ends_with(DELETION_CURSOR_FILE) {
                    return Err(std::io::Error::other("after index rename"));
                }
                Ok(())
            },
            |src, dst, stg| {
                payload::copy_across_volumes_with_publish_hook(
                    src,
                    dst,
                    false,
                    Some(stg),
                    |copy, target, _| Ok(fs::rename(copy, target)?),
                )
            },
        )
        .unwrap_err();
    let journal: TrashJournal = read_json(&store.journal_path()).unwrap();
    assert_eq!(journal.state, TrashJournalState::Moved);
    let stage = journal.source_staging_path.unwrap();
    assert_eq!(fs::read(&stage).unwrap(), b"saved");
    assert!(store.read_ledger_unlocked().unwrap().items.is_empty());
    assert_eq!(
        store
            .read_deletion_cursor_unlocked()
            .unwrap()
            .transaction
            .as_ref(),
        Some(&journal.entry.id)
    );
    let reopened = ManagedTrashStore::new(&data, "ws", &project).unwrap();
    assert_eq!(
        reopened.list().unwrap(),
        std::slice::from_ref(&journal.entry)
    );
    assert_eq!(reopened.read_deletion_cursor().unwrap().deletion_epoch, 1);
    assert!(!stage.exists());
    reopened.restore(&journal.entry.id).unwrap();
    assert_eq!(fs::read(project.join("file")).unwrap(), b"saved");
}

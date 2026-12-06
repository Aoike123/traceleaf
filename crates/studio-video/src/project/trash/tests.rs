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

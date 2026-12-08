use super::*;
use std::sync::atomic::AtomicUsize;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(os_core::id::next_id(name));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn publish_staging_falls_back_only_on_cross_device_and_journals_dir_sync_error() {
    let root = temp_dir("pub_root");
    let stage_dir = temp_dir("pub_stage");
    fs::create_dir_all(root.join("out")).unwrap();

    // 1) A permission error creating the target-side link must NOT enter cross-volume copy fallback.
    let stage_a = stage_dir.join("a.tmp.mp4");
    fs::write(&stage_a, b"video-a").unwrap();
    let copy_calls = Arc::new(AtomicUsize::new(0));
    let copy_calls_ref = copy_calls.clone();
    let err = publish_staging_with_all_hooks(
        &root,
        &stage_a,
        "out/a.mp4",
        None,
        None,
        false,
        |_, _| Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied")),
        move |_, _| {
            copy_calls_ref.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
        |_| Ok(()),
    )
    .unwrap_err();
    assert!(err.contains("denied"), "unexpected error: {err}");
    assert_eq!(copy_calls.load(Ordering::SeqCst), 0);
    assert!(!root.join("out/a.mp4").exists());

    // 2) Explicit CrossesDevices error triggers cross-volume copy fallback.
    let copy_calls2 = Arc::new(AtomicUsize::new(0));
    let copy_calls2_ref = copy_calls2.clone();
    let ok_path = publish_staging_with_all_hooks(
        &root,
        &stage_a,
        "out/b.mp4",
        None,
        None,
        false,
        |_, _| Err(io::Error::from(io::ErrorKind::CrossesDevices)),
        move |src, dst| {
            copy_calls2_ref.fetch_add(1, Ordering::SeqCst);
            copy_verified_staging_cancellable(src, dst, None, None)
        },
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(copy_calls2.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(&ok_path).unwrap(), b"video-a");
    assert!(!publish_journal_path(&stage_a).exists());

    // 3) If parent dir.sync_all() fails after target replacement, publish MUST propagate
    //    the fsync failure, leave intent in `replacing`, and run cross-volume fallback 0 times.
    let stage_c = stage_dir.join("c.tmp.mp4");
    fs::write(&stage_c, b"video-c").unwrap();
    let gate = RenderCommitGate::new();
    let copy_calls3 = Arc::new(AtomicUsize::new(0));
    let copy_calls3_ref = copy_calls3.clone();
    let err_c = publish_staging_with_all_hooks(
        &root,
        &stage_c,
        "out/c.mp4",
        None,
        Some(&gate),
        false,
        |src, dst| fs::hard_link(src, dst),
        move |_, _| {
            copy_calls3_ref.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
        |_| Err(io::Error::other("simulated parent dir sync failure")),
    )
    .unwrap_err();
    assert!(err_c.contains("simulated parent dir sync failure"));
    assert_eq!(gate.state(), RenderCommitOutcome::Committed);
    assert_eq!(copy_calls3.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(root.join("out/c.mp4")).unwrap(), b"video-c");
    let intent: PublishIntent =
        serde_json::from_slice(&fs::read(publish_journal_path(&stage_c)).unwrap()).unwrap();
    assert_eq!(intent.state, PublishState::Replacing);
    assert_eq!(
        intent.artifact_sha256,
        Some(os_core::locks::sha256_hex(b"video-c"))
    );
    assert_eq!(fs::read(&stage_c).unwrap(), b"video-c");
    assert_eq!(intent.staging_path, stage_c.to_string_lossy());
    assert_eq!(
        PathBuf::from(&intent.target_path),
        resolve_safe_workspace_path(&root, "out/c.mp4")
            .unwrap()
            .abs_path
    );

    // 4) Mid-transfer cancellation aborts chunked cross-volume staging copy cleanly.
    let stage_d = stage_dir.join("d.tmp.mp4");
    let payload_d = vec![b'x'; 256 * 1024];
    fs::write(&stage_d, &payload_d).unwrap();
    let cancel_d = CancellationToken::new();
    cancel_d.cancel();
    let err_d = publish_staging_with_hooks(
        &root,
        &stage_d,
        "out/d.mp4",
        Some(&cancel_d),
        None,
        true,
        |src, dst| copy_verified_staging_cancellable(src, dst, Some(&cancel_d), None),
    )
    .unwrap_err();
    assert!(err_d.contains("cancelled"), "unexpected error: {err_d}");
    assert!(!root.join("out/d.mp4").exists());
    assert!(!publish_journal_path(&stage_d).exists());

    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&stage_dir);
}

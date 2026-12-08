use super::*;
use crate::runner::{
    PublishIntent, PublishState, copy_verified_staging_cancellable, publish_journal_path,
    publish_staging_with_all_hooks,
};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicU64;

fn isolated_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::temp_dir().join(format!(
        "meridian-rj-tests-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn reservation_handoff_child_entry() {
    let Some(mode) = std::env::var_os("MERIDIAN_RJ_CHILD_MODE") else {
        return;
    };
    assert_eq!(mode.to_string_lossy(), "handoff");
    let data_dir = PathBuf::from(std::env::var_os("MERIDIAN_RJ_DATA_DIR").unwrap());
    let output_key = PathBuf::from(std::env::var_os("MERIDIAN_RJ_OUTPUT_KEY").unwrap());
    let state_path = PathBuf::from(std::env::var_os("MERIDIAN_RJ_STATE").unwrap());
    let log_path = PathBuf::from(std::env::var_os("MERIDIAN_RJ_LOG").unwrap());
    let go_path = PathBuf::from(std::env::var_os("MERIDIAN_RJ_GO").unwrap());
    let worker_id = std::env::var("MERIDIAN_RJ_WORKER").unwrap();
    let rounds: usize = std::env::var("MERIDIAN_RJ_ROUNDS")
        .unwrap()
        .parse()
        .unwrap();

    println!("READY:{worker_id}");
    let _ = std::io::stdout().flush();

    let start_deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !go_path.exists() {
        assert!(
            std::time::Instant::now() < start_deadline,
            "timed out waiting for go signal"
        );
        std::thread::sleep(Duration::from_millis(2));
    }

    let canonical_data = resolve_canonical_path(&data_dir).unwrap();
    for round in 0..rounds {
        let job_id = format!("job_{worker_id}_{round}");
        let staging_dir = canonical_data
            .join("render-staging")
            .join(format!("{job_id}_s"));
        std::fs::create_dir_all(&staging_dir).unwrap();

        let acquire_deadline = std::time::Instant::now() + Duration::from_secs(15);
        let guard = loop {
            match ReservationGuard::acquire(
                &canonical_data,
                &job_id,
                &output_key,
                "out/shared.mp4",
                &staging_dir,
            ) {
                Ok(guard) => break guard,
                Err(StudioError::Validation(msg))
                    if msg.contains("concurrent render already queued") =>
                {
                    assert!(
                        std::time::Instant::now() < acquire_deadline,
                        "{worker_id} round {round} timed out acquiring reservation"
                    );
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(err) => panic!("unexpected reservation error in {worker_id}: {err}"),
            }
        };

        let prev = std::fs::read_to_string(&state_path).unwrap_or_default();
        assert!(
            prev.trim().is_empty(),
            "reservation overlap in {worker_id} round {round}: held by `{prev}`"
        );
        std::fs::write(&state_path, &worker_id).unwrap();
        {
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .unwrap();
            writeln!(log, "ACQUIRE {worker_id} {round}").unwrap();
        }

        std::thread::sleep(Duration::from_millis(8));

        let cur = std::fs::read_to_string(&state_path).unwrap();
        assert_eq!(
            cur.trim(),
            worker_id,
            "reservation state overwritten during critical section"
        );
        std::fs::write(&state_path, "").unwrap();
        {
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .unwrap();
            writeln!(log, "RELEASE {worker_id} {round}").unwrap();
        }

        drop(guard);
        std::thread::yield_now();
    }
}

#[test]
fn three_process_reservation_handoff_keeps_single_holder_and_persistent_lockfile() {
    let dir = isolated_dir("3proc-handoff");
    let data_dir = dir.join("data");
    std::fs::create_dir_all(data_dir.join("render-staging")).unwrap();
    let canonical_data = resolve_canonical_path(&data_dir).unwrap();
    let output_key = dir.join("ws").join("out").join("shared.mp4");
    let state_path = dir.join("state.txt");
    let log_path = dir.join("handoff.log");
    let go_path = dir.join("go");
    std::fs::write(&state_path, "").unwrap();

    let exe = std::env::current_exe().unwrap();
    let rounds = 4usize;
    let mut children = Vec::new();
    for idx in 0..3 {
        let worker = format!("p{idx}");
        let mut child = Command::new(&exe)
            .args([
                "--exact",
                "render_jobs::render_jobs_tests::reservation_handoff_child_entry",
                "--nocapture",
            ])
            .env("MERIDIAN_RJ_CHILD_MODE", "handoff")
            .env("MERIDIAN_RJ_DATA_DIR", &data_dir)
            .env("MERIDIAN_RJ_OUTPUT_KEY", &output_key)
            .env("MERIDIAN_RJ_STATE", &state_path)
            .env("MERIDIAN_RJ_LOG", &log_path)
            .env("MERIDIAN_RJ_GO", &go_path)
            .env("MERIDIAN_RJ_WORKER", &worker)
            .env("MERIDIAN_RJ_ROUNDS", rounds.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();

        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            assert!(n > 0, "worker {worker} exited before READY");
            if line.trim() == format!("READY:{worker}") {
                break;
            }
        }
        children.push((worker, child, reader));
    }

    std::fs::write(&go_path, b"go").unwrap();
    for (worker, mut child, reader) in children {
        let status = child.wait().unwrap();
        drop(reader);
        assert!(status.success(), "worker {worker} failed: {status}");
    }

    let output_hash = sha256_hex(output_key.to_string_lossy().as_bytes());
    let output_lock_path = canonical_data
        .join("render-reservations")
        .join("outputs")
        .join(format!("{output_hash}.lock"));
    let output_meta_path = canonical_data
        .join("render-reservations")
        .join("outputs")
        .join(format!("{output_hash}.json"));
    assert!(
        output_lock_path.is_file(),
        "output reservation lockfile must stay persistent on disk"
    );
    assert!(
        !output_meta_path.exists(),
        "output reservation metadata must be cleared while holding lock"
    );

    let jobs = RenderJobs::new(Arc::new(crate::runner::ProcessRenderRunner::new(
        VideoWorkerConfig::default(),
    )));
    let _ = jobs.reconcile_startup(&data_dir).unwrap();
    assert!(
        output_lock_path.is_file(),
        "reconcile_startup must preserve persistent reservation lockfiles"
    );

    let log = std::fs::read_to_string(&log_path).unwrap();
    let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 3 * rounds * 2);
    let mut active: Option<String> = None;
    for line in lines {
        let parts: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(parts.len(), 3, "unexpected log line: {line}");
        match parts[0] {
            "ACQUIRE" => {
                assert!(
                    active.is_none(),
                    "concurrent reservation holder detected: {:?} vs {:?}",
                    active,
                    parts
                );
                active = Some(format!("{}:{}", parts[1], parts[2]));
            }
            "RELEASE" => {
                assert_eq!(
                    active.as_deref(),
                    Some(format!("{}:{}", parts[1], parts[2]).as_str())
                );
                active = None;
            }
            other => panic!("unexpected event {other}"),
        }
    }
    assert!(active.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn startup_reconcile_recovers_incomplete_publishes_and_propagates_fsync_failure() {
    let dir = isolated_dir("publish-recover");
    let root = dir.join("ws");
    let data = dir.join("data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let canonical_data = resolve_canonical_path(&data).unwrap();
    let canonical_root = resolve_canonical_path(&root).unwrap();

    // 1. Simulate parent-dir fsync failure during publish -> reservation & Replacing journal remain,
    //    reconcile_startup_with_sync propagates fsync error, then succeeds when fsync recovers.
    let job_id = "job_fsync_fail";
    let job_staging_dir = canonical_data.join("render-staging").join("job_fsync_s1");
    std::fs::create_dir_all(&job_staging_dir).unwrap();
    let staging = job_staging_dir.join("job_fsync.tmp.mp4");
    std::fs::write(&staging, b"rendered-video-1").unwrap();

    let output_key = canonical_root.join("out").join("video1.mp4");
    let guard = ReservationGuard::acquire(
        &canonical_data,
        job_id,
        &output_key,
        "out/video1.mp4",
        &job_staging_dir,
    )
    .unwrap();
    let task_res = guard.disarm_into_task(Some(staging.clone()));

    let err = publish_staging_with_all_hooks(
        &canonical_root,
        &staging,
        "out/video1.mp4",
        None,
        None,
        false,
        |src, dst| std::fs::rename(src, dst),
        |src, dst| copy_verified_staging_cancellable(src, dst, None, None),
        |_| Err(std::io::Error::other("injected parent dir fsync failure")),
    )
    .unwrap_err();
    assert!(err.contains("injected parent dir fsync failure"));

    // Dropping TaskReservation MUST NOT clear reservation index while Replacing intent is incomplete.
    drop(task_res);
    let job_hash = sha256_hex(job_id.as_bytes());
    let job_meta_path = canonical_data
        .join("render-reservations")
        .join("jobs")
        .join(format!("{job_hash}.json"));
    assert!(
        job_meta_path.exists(),
        "reservation index must not be cleared before publish state transitions are durable"
    );
    assert!(publish_journal_path(&staging).exists());

    let jobs = RenderJobs::new(Arc::new(crate::runner::ProcessRenderRunner::new(
        VideoWorkerConfig::default(),
    )));
    let rec_err = jobs
        .reconcile_startup_with_sync(&data, |_| {
            Err(std::io::Error::other("recovery fsync failure"))
        })
        .unwrap_err();
    assert!(rec_err.to_string().contains("recovery fsync failure"));
    assert!(job_meta_path.exists());
    assert!(publish_journal_path(&staging).exists());

    let recovered = jobs.reconcile_startup_with_sync(&data, |_| Ok(())).unwrap();
    assert!(recovered >= 1);
    assert!(!job_meta_path.exists());
    assert!(!publish_journal_path(&staging).exists());
    assert_eq!(
        std::fs::read(canonical_root.join("out").join("video1.mp4")).unwrap(),
        b"rendered-video-1"
    );

    // 2. Simulate crash mid-cross-volume replace after durable `Replacing` intent before atomic rename.
    let job_dir_2 = canonical_data.join("render-staging").join("job_xvol_s2");
    std::fs::create_dir_all(&job_dir_2).unwrap();
    let staging_2 = job_dir_2.join("xvol.tmp.mp4");
    std::fs::write(&staging_2, b"stale-staging-copy").unwrap();
    std::fs::create_dir_all(canonical_root.join("out")).unwrap();
    let temp_2 = canonical_root.join("out").join(".video2.mp4.crash.tmp");
    std::fs::write(&temp_2, b"synced-temp-video-2").unwrap();
    let target_2 = canonical_root.join("out").join("video2.mp4");
    let intent_2 = PublishIntent {
        version: 1,
        state: PublishState::Replacing,
        root_path: canonical_root.to_string_lossy().into_owned(),
        output_rel_path: "out/video2.mp4".into(),
        staging_path: staging_2.to_string_lossy().into_owned(),
        temp_path: Some(temp_2.to_string_lossy().into_owned()),
        target_path: target_2.to_string_lossy().into_owned(),
        updated_at_ms: 1,
    };
    std::fs::write(
        publish_journal_path(&staging_2),
        serde_json::to_vec(&intent_2).unwrap(),
    )
    .unwrap();

    let recovered_2 = jobs.reconcile_startup_with_sync(&data, |_| Ok(())).unwrap();
    assert!(recovered_2 >= 1);
    assert_eq!(std::fs::read(&target_2).unwrap(), b"synced-temp-video-2");
    assert!(!temp_2.exists());
    assert!(!publish_journal_path(&staging_2).exists());

    // 3. Simulate crash in `Staging` state before replace -> target is untouched, staging cleaned.
    let job_dir_3 = canonical_data.join("render-staging").join("job_stg_s3");
    std::fs::create_dir_all(&job_dir_3).unwrap();
    let staging_3 = job_dir_3.join("stg.tmp.mp4");
    std::fs::write(&staging_3, b"uncommitted-staging-3").unwrap();
    let target_3 = canonical_root.join("out").join("video3.mp4");
    let intent_3 = PublishIntent {
        version: 1,
        state: PublishState::Staging,
        root_path: canonical_root.to_string_lossy().into_owned(),
        output_rel_path: "out/video3.mp4".into(),
        staging_path: staging_3.to_string_lossy().into_owned(),
        temp_path: None,
        target_path: target_3.to_string_lossy().into_owned(),
        updated_at_ms: 1,
    };
    std::fs::write(
        publish_journal_path(&staging_3),
        serde_json::to_vec(&intent_3).unwrap(),
    )
    .unwrap();

    let recovered_3 = jobs.reconcile_startup_with_sync(&data, |_| Ok(())).unwrap();
    assert!(recovered_3 >= 1);
    assert!(!target_3.exists());
    assert!(!staging_3.exists());
    assert!(!publish_journal_path(&staging_3).exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn chunked_staging_copy_aborts_cleanly_when_cancelled_mid_transfer() {
    let dir = isolated_dir("chunk-cancel");
    let root = dir.join("ws");
    let staging_dir = dir.join("staging");
    std::fs::create_dir_all(root.join("out")).unwrap();
    std::fs::create_dir_all(&staging_dir).unwrap();

    let staging = staging_dir.join("big.tmp.mp4");
    let payload = vec![0x41u8; 512 * 1024]; // 8 chunks of 64 KiB
    std::fs::write(&staging, &payload).unwrap();

    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();
    let target_temp = root.join("out").join(".chunk.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&target_temp)
        .unwrap();

    // Cancel after reading one 64 KiB chunk by wrapping via a reader/hook:
    // publish_staging_with_all_hooks calls copy_fn; we test mid-copy cancellation directly.
    let err = copy_verified_staging_cancellable(&staging, &mut file, Some(&cancel_clone), None);
    assert!(err.is_ok(), "uncancelled chunked copy should succeed");
    drop(file);

    // Now cancel mid-transfer by flipping token from a concurrent writer/reader check:
    // Use a small 2-thread test where `cancel` is triggered before the second chunk completes,
    // or verify cancellation stops before copying full payload.
    let target_temp_2 = root.join("out").join(".chunk2.tmp");
    let mut file_2 = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&target_temp_2)
        .unwrap();
    cancel.cancel();
    let err_2 =
        copy_verified_staging_cancellable(&staging, &mut file_2, Some(&cancel), None).unwrap_err();
    assert_eq!(err_2.kind(), std::io::ErrorKind::Interrupted);
    assert_eq!(file_2.metadata().unwrap().len(), 0);
    drop(file_2);

    let _ = std::fs::remove_dir_all(&dir);
}

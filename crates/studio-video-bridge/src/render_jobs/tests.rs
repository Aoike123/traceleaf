use super::*;
use async_trait::async_trait;
use std::sync::atomic::AtomicU64;

struct BlockingRunner {
    started: Arc<Notify>,
    cancelled: Arc<Notify>,
}

#[async_trait]
impl runner::RenderRunner for BlockingRunner {
    async fn run(
        &self,
        _spec: &RenderJobSpec,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        self.started.notify_waiters();
        cancel.cancelled().await;
        self.cancelled.notify_waiters();
        Err("render cancelled".into())
    }
}

fn test_dir() -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::temp_dir().join(format!(
        "meridian-render-jobs-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn test_ctx(root: PathBuf) -> StudioSessionCtx {
    StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws-1".into(),
        root_path: root,
        thread_id: "thr-1".into(),
        role_id: "director".into(),
        focus_json: None,
    }
}

fn test_config(data_dir: PathBuf) -> VideoWorkerConfig {
    VideoWorkerConfig {
        data_dir,
        render_concurrency_limit: 1,
        render_timeout: Duration::from_secs(10),
        ..VideoWorkerConfig::default()
    }
}

fn poison_mutex<T: Send + 'static>(mutex: Arc<Mutex<T>>) {
    let _ = std::thread::spawn(move || {
        let _guard = mutex.lock().unwrap();
        panic!("intentional lock poison for test");
    })
    .join();
}

#[tokio::test]
async fn poisoned_locks_fail_closed_without_panicking_or_aborting_on_drop() {
    let root = test_dir();
    let data = test_dir();
    let started = Arc::new(Notify::new());
    let cancelled = Arc::new(Notify::new());
    let runner = Arc::new(BlockingRunner {
        started: started.clone(),
        cancelled: cancelled.clone(),
    });
    let jobs = RenderJobs::new(runner);
    let cfg = test_config(data.clone());
    let gate = RenderGate::new(1);
    let ctx = test_ctx(root.clone());

    poison_mutex(jobs.records.clone());
    poison_mutex(jobs.controls.clone());

    let export_err = jobs
        .export(
            &cfg,
            &gate,
            &RegisteredProjectRoots::default(),
            &ctx,
            &json!({"job_id": "j1", "output_rel_path": "out/a.mp4"}),
        )
        .await
        .unwrap_err();
    assert!(export_err.to_string().contains("poisoned"));

    let cancel_err = jobs.cancel(Some("ws-1"), "j1").await.unwrap_err();
    assert!(cancel_err.to_string().contains("poisoned"));

    let envelope = jobs.status(None, &gate, None);
    assert!(envelope.jobs.unwrap().is_empty());

    jobs.shutdown().await;
    drop(jobs);

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test]
async fn queued_cancellation_releases_in_flight_output_and_drop_cancels_running_jobs() {
    let root = test_dir();
    let data = test_dir();
    let started = Arc::new(Notify::new());
    let cancelled = Arc::new(Notify::new());
    let runner = Arc::new(BlockingRunner {
        started: started.clone(),
        cancelled: cancelled.clone(),
    });
    let jobs = RenderJobs::new(runner);
    let cfg = test_config(data.clone());
    let gate = RenderGate::new(1);
    let ctx = test_ctx(root.clone());

    let roots = RegisteredProjectRoots::default();
    let first = jobs
        .export(
            &cfg,
            &gate,
            &roots,
            &ctx,
            &json!({"job_id": "job_running", "output_rel_path": "out/one.mp4", "wait": false}),
        )
        .await
        .unwrap();
    assert_eq!(first.content[0]["job"]["status"], json!("running"));
    started.notified().await;

    let second = jobs
        .export(
            &cfg,
            &gate,
            &roots,
            &ctx,
            &json!({"job_id": "job_queued", "output_rel_path": "out/two.mp4", "wait": false}),
        )
        .await
        .unwrap();
    assert_eq!(second.content[0]["job"]["status"], json!("queued"));

    let cancelled_record = jobs.cancel(Some("ws-1"), "job_queued").await.unwrap();
    assert_eq!(cancelled_record.status, RenderJobStatus::Cancelled);
    assert_eq!(
        cancelled_record.error.as_deref(),
        Some("render cancelled while queued")
    );

    let requeued = jobs
        .export(
            &cfg,
            &gate,
            &roots,
            &ctx,
            &json!({"job_id": "job_queued_2", "output_rel_path": "out/two.mp4", "wait": false}),
        )
        .await
        .unwrap();
    assert_eq!(requeued.content[0]["job"]["status"], json!("queued"));

    // Dropping RenderJobs cancels active and queued jobs without panicking.
    drop(jobs);
    tokio::time::timeout(Duration::from_secs(2), cancelled.notified())
        .await
        .expect("drop cancels active runner");

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test]
async fn export_after_shutdown_fails_closed() {
    let root = test_dir();
    let data = test_dir();
    let runner = Arc::new(BlockingRunner {
        started: Arc::new(Notify::new()),
        cancelled: Arc::new(Notify::new()),
    });
    let jobs = RenderJobs::new(runner);
    let cfg = test_config(data.clone());
    let gate = RenderGate::new(1);
    let ctx = test_ctx(root.clone());

    jobs.shutdown().await;
    let err = jobs
        .export(
            &cfg,
            &gate,
            &RegisteredProjectRoots::default(),
            &ctx,
            &json!({"job_id": "after_shutdown", "output_rel_path": "out/a.mp4"}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("shutting down"));
    assert!(jobs.status(None, &gate, None).jobs.unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test]
async fn case_variant_jobs_keep_distinct_staging_dirs_and_startup_reconciles_stale_reservations() {
    struct StagingCaptureRunner {
        staging_dirs: Arc<Mutex<Vec<PathBuf>>>,
    }

    #[async_trait]
    impl runner::RenderRunner for StagingCaptureRunner {
        async fn run(
            &self,
            spec: &RenderJobSpec,
            _cancel: &CancellationToken,
        ) -> Result<String, String> {
            let staging = PathBuf::from(spec.staging_output_path.as_deref().unwrap());
            self.staging_dirs
                .lock()
                .unwrap()
                .push(staging.parent().unwrap().to_path_buf());
            let out = Path::new(&spec.root_path).join(&spec.output_rel_path);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&out, b"mp4").unwrap();
            Ok(out.to_string_lossy().into_owned())
        }
    }

    let root = test_dir();
    let data = test_dir();
    let staging_dirs = Arc::new(Mutex::new(Vec::new()));
    let runner = Arc::new(StagingCaptureRunner {
        staging_dirs: staging_dirs.clone(),
    });
    let jobs = RenderJobs::new(runner);
    let cfg = VideoWorkerConfig {
        data_dir: data.clone(),
        render_concurrency_limit: 2,
        render_timeout: Duration::from_secs(10),
        ..VideoWorkerConfig::default()
    };
    let gate = RenderGate::with_lock_dir(2, data.join("locks").join("render_gate"));
    let ctx = test_ctx(root.clone());
    let roots = RegisteredProjectRoots::default();

    let args_a = json!({"job_id": "jobA", "output_rel_path": "out/a.mp4", "wait": true});
    let args_b = json!({"job_id": "joba", "output_rel_path": "out/b.mp4", "wait": true});
    let (res_a, res_b) = tokio::join!(
        jobs.export(&cfg, &gate, &roots, &ctx, &args_a),
        jobs.export(&cfg, &gate, &roots, &ctx, &args_b),
    );
    assert!(res_a.unwrap().ok);
    assert!(res_b.unwrap().ok);

    let recorded_dirs = staging_dirs.lock().unwrap().clone();
    assert_eq!(recorded_dirs.len(), 2);
    assert_ne!(
        recorded_dirs[0].to_string_lossy().to_ascii_lowercase(),
        recorded_dirs[1].to_string_lossy().to_ascii_lowercase()
    );

    // Seed one stale reservation (no live lock holder) and one live reservation (lock held).
    let canonical_data = resolve_canonical_path(&data).unwrap();
    let res_jobs = canonical_data.join("render-reservations").join("jobs");
    std::fs::create_dir_all(&res_jobs).unwrap();
    let stale_staging = canonical_data.join("render-staging").join("crashed_s_1");
    std::fs::create_dir_all(&stale_staging).unwrap();
    std::fs::write(stale_staging.join("crashed.tmp.mp4"), b"stale").unwrap();
    let stale_meta = PersistedReservation {
        job_id: "crashed".into(),
        output_hash: Some(output_lock_hash(&root.join("out/crashed.mp4"))),
        output_rel_path: "out/crashed.mp4".into(),
        staging_dir: stale_staging.to_string_lossy().into_owned(),
        created_at_ms: 1,
    };
    std::fs::write(
        res_jobs.join(format!("{}.json", sha256_hex(b"crashed"))),
        serde_json::to_vec(&stale_meta).unwrap(),
    )
    .unwrap();

    let live_lock_path = res_jobs.join(format!("{}.lock", sha256_hex(b"live")));
    let live_lock = try_acquire_file_lock(&live_lock_path)
        .unwrap()
        .expect("acquire live reservation lock");
    let live_staging = canonical_data.join("render-staging").join("live_s_2");
    std::fs::create_dir_all(&live_staging).unwrap();
    let live_meta = PersistedReservation {
        job_id: "live".into(),
        output_hash: Some(output_lock_hash(&root.join("out/live.mp4"))),
        output_rel_path: "out/live.mp4".into(),
        staging_dir: live_staging.to_string_lossy().into_owned(),
        created_at_ms: 2,
    };
    std::fs::write(
        res_jobs.join(format!("{}.json", sha256_hex(b"live"))),
        serde_json::to_vec(&live_meta).unwrap(),
    )
    .unwrap();

    let reconciled = jobs.reconcile_startup(&data).unwrap();
    assert_eq!(reconciled, 1);
    assert!(
        !res_jobs
            .join(format!("{}.json", sha256_hex(b"crashed")))
            .exists()
    );
    assert!(!stale_staging.exists());
    assert!(
        res_jobs
            .join(format!("{}.json", sha256_hex(b"live")))
            .exists()
    );
    assert!(live_staging.exists());

    drop(live_lock);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data);
}

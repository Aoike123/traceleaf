use super::*;

#[tokio::test]
async fn phase2_browser_session_lifecycle_cleanup_and_cycle_drill() {
    use crate::dto::{BrowserMode, ExecuteCleanupRequest};
    use base64::{Engine, engine::general_purpose::STANDARD};

    let ws_root = temp_dir("phase2-browser-ws");
    let data = ws_root.join("data");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_br", "thr_idle", &ws_root);
    register_workspace_and_thread(&app, "ws_br", "thr_running", &ws_root);
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE threads SET status = 'running' WHERE id = 'thr_running'",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    assert!(app.get_browser_session("thr_idle").await.unwrap().is_none());
    let nav = app
        .browser_navigate("thr_idle", "https://example.org/demo")
        .await
        .unwrap();
    assert_eq!(nav.mode, BrowserMode::Agent);
    assert_eq!(nav.url, "https://example.org/demo");
    assert!(nav.visible);

    let took = app
        .browser_takeover("thr_idle", Some("需要完成页面登录".into()))
        .await
        .unwrap();
    assert_eq!(took.mode, BrowserMode::HumanTakeover);
    assert!(took.interactive);

    assert!(matches!(
        app.browser_capture_to_thread("thr_idle").await,
        Err(AppError::NotFound(_))
    ));
    app.db().with_conn(|conn| {
        conn.execute(
            "UPDATE browser_sessions SET frame_data_url = ?1, frame_width = 1, frame_height = 1 WHERE thread_id = 'thr_idle'",
            [format!("data:image/png;base64,{PIXEL_PNG}")],
        )?;
        Ok(())
    }).unwrap();
    let capture = app.browser_capture_to_thread("thr_idle").await.unwrap();
    assert_eq!(capture.url, nav.url);
    assert_eq!((capture.width, capture.height), (1, 1));
    assert_eq!(capture.summary, "网页画面（https://example.org/demo，1×1）");
    let image = PathBuf::from(capture.image_path);
    assert_eq!(
        image.parent().unwrap(),
        data.join("browser_captures").join("thr_idle")
    );
    assert_eq!(image.extension().unwrap(), "png");
    assert_eq!(
        std::fs::read(&image).unwrap(),
        STANDARD.decode(PIXEL_PNG).unwrap()
    );
    let next = app.browser_capture_to_thread("thr_idle").await.unwrap();
    assert_ne!(PathBuf::from(next.image_path), image);

    let resumed = app.browser_resume("thr_idle").await.unwrap();
    assert_eq!(resumed.mode, BrowserMode::Agent);

    let candidates = app.list_cleanup_candidates().await.unwrap();
    assert_eq!(candidates.len(), 2);

    let cleanup = app
        .execute_session_cleanup(ExecuteCleanupRequest {
            thread_ids: vec!["thr_idle".into(), "thr_running".into()],
            preserve_ledger: true,
        })
        .await
        .unwrap();
    assert_eq!(cleanup.deleted_threads, 1);
    assert_eq!(cleanup.skipped_active_ids, vec!["thr_running".to_string()]);
    assert!(cleanup.preserved_ledger);

    // Verify quota cycle drill queries os_telemetry::CycleDrill from SQLite cleanly.
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO quota_cycles (id, pool_id, endpoint_id, window_kind, cycle_start_ms, resets_at_ms, peak_used_fraction, external_used_fraction, implied_value_usd, frozen)
                 VALUES ('cyc_1', 'codex', 'ep_1', 'weekly', 1000, 9000, 0.5, 0.0, 20.0, 0)",
                [],
            )?;
            tx.execute(
                "INSERT INTO quota_observations (cycle_id, observed_at_ms, used_fraction, is_saturated)
                 VALUES ('cyc_1', 2000, 0.1, 0), ('cyc_1', 4000, 0.5, 0)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let drill = app.get_quota_cycle_drill("cyc_1").await.unwrap();
    assert_eq!(drill.cycle_id, "cyc_1");
    assert_eq!(drill.segments.len(), 1);

    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn browser_capture_rejects_invalid_frames_and_contains_legacy_thread_ids() {
    let root = temp_dir("browser-capture");
    let data = root.join("data");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut directories = Vec::new();
    for id in ["../legacy/thread", r"..\legacy\thread"] {
        register_workspace_and_thread(&app, "ws", id, &root);
        app.browser_navigate(id, "https://example.org/capture")
            .await
            .unwrap();
        let set_frame = |frame: &str| {
            app.db()
                .with_conn(|conn| {
                    Ok(conn.execute(
                        "UPDATE browser_sessions SET frame_data_url = ?1 WHERE thread_id = ?2",
                        [frame, id],
                    )?)
                })
                .unwrap()
        };
        for bad in [
            "data:text/plain;base64,YQ==",
            "data:image/png;base64,!",
            "data:image/png;base64,",
        ] {
            set_frame(bad);
            assert!(matches!(
                app.browser_capture_to_thread(id).await,
                Err(AppError::InvalidArgument(_))
            ));
        }
        set_frame(&format!("data:image/png;base64,{PIXEL_PNG}"));
        let capture = app.browser_capture_to_thread(id).await.unwrap();
        let path = PathBuf::from(capture.image_path);
        assert!(path.is_file());
        let directory = path.parent().unwrap();
        assert_eq!(directory.parent().unwrap(), data.join("browser_captures"));
        directories.push(directory.to_path_buf());
    }
    assert_ne!(directories[0], directories[1]);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn phase2_browser_policy_off_blocks_writes_and_stale_settings() {
    use crate::dto::BrowserPolicy;
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    let mut stale = app.get_execution_guardrails().await.unwrap();
    let mut disabled = stale.clone();
    disabled.browser_policy = BrowserPolicy::Off;
    app.update_execution_guardrails(disabled).await.unwrap();
    assert!(
        app.browser_navigate("thread", "https://example.org/off")
            .await
            .is_err()
    );
    assert!(app.browser_takeover("thread", None).await.is_err());
    stale.timeout_seconds += 1;
    assert!(matches!(
        app.update_execution_guardrails(stale).await,
        Err(AppError::Conflict(_))
    ));
    assert_eq!(
        app.get_execution_guardrails().await.unwrap().browser_policy,
        BrowserPolicy::Off
    );
    assert!(app.get_browser_session("thread").await.unwrap().is_none());
}

#[tokio::test]
async fn phase2_browser_approval_is_single_use_and_bound_to_navigation() {
    use crate::dto::BrowserMode;
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", std::path::Path::new("."));
    let url = "https://example.org/first";
    app.browser_navigate("thread", url).await.unwrap();
    let pend = |id: &str| {
        let approval = json!({"approval_id": id, "reason": "review", "target_url": url,
                              "waited_ms": 0, "created_at_ms": 1});
        app.db()
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE browser_sessions SET pending_approval_json=?1 WHERE thread_id='thread'",
                    [approval.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
    };
    pend("request-1");
    assert!(
        app.resolve_browser_approval("thread", "other", true)
            .await
            .is_err()
    );
    let denied = app
        .resolve_browser_approval("thread", "request-1", false)
        .await
        .unwrap();
    assert_eq!(denied.mode, BrowserMode::PausedHandoff);
    assert!(
        app.resolve_browser_approval("thread", "request-1", true)
            .await
            .is_err()
    );
    assert_eq!(
        app.get_browser_session("thread")
            .await
            .unwrap()
            .unwrap()
            .mode,
        BrowserMode::PausedHandoff
    );
    pend("request-2");
    assert!(
        app.browser_navigate("thread", url)
            .await
            .unwrap()
            .pending_approval
            .is_some()
    );
    let nav = app
        .browser_navigate("thread", "https://example.org/second")
        .await
        .unwrap();
    assert!(nav.pending_approval.is_none());
    assert!(
        app.resolve_browser_approval("thread", "request-2", true)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn phase2_archived_threads_cannot_recreate_browser_sessions() {
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "archived", std::path::Path::new("."));
    app.browser_navigate("archived", "https://example.org/archived")
        .await
        .unwrap();
    app.execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
        thread_ids: vec!["archived".into()],
        preserve_ledger: true,
    })
    .await
    .unwrap();
    assert!(matches!(
        app.browser_navigate("archived", "https://example.org/archived")
            .await,
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        app.browser_takeover("archived", None).await,
        Err(AppError::NotFound(_))
    ));
    assert!(app.get_browser_session("archived").await.unwrap().is_none());
}

#[tokio::test]
async fn archive_before_first_turn_write_rejects_stale_runtime_admission() {
    use os_runtime::AgentRuntime;

    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "ws", "first", std::path::Path::new("."));
    // The runtime has already observed the empty leaf when cleanup wins the write.
    assert!(
        app.runtime()
            .transcript("first")
            .unwrap()
            .messages
            .is_empty()
    );
    let cleaned = app
        .execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
            thread_ids: vec!["first".into()],
            preserve_ledger: true,
        })
        .await
        .unwrap();
    assert_eq!(cleaned.deleted_threads, 1);
    let input = TurnInput {
        text: "first turn".into(),
        image_paths: vec![],
        focus_json: None,
    };
    let mut events = app.runtime().subscribe();
    assert!(matches!(
        app.runtime().send_turn("first", input.clone()).await,
        Err(os_runtime::RuntimeError::Conflict(_))
    ));
    assert!(matches!(
        app.send_turn("first", input).await,
        Err(AppError::InvalidArgument(_))
    ));
    let thread = app.db().thread("first").unwrap().unwrap();
    assert!(thread.archived);
    assert_eq!(thread.status, "idle");
    assert!(thread.active_leaf_id.is_none());
    assert!(app.db().list_thread_nodes("first").unwrap().is_empty());
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
}

#[tokio::test]
async fn browser_navigate_rejects_non_http_urls_and_fails_honestly_without_binary() {
    let root = temp_dir("browser-honest");
    let missing_bin = root.join("missing-browser-exe");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(root.join("data")),
            browser_driver: Some(Arc::new(HostChromiumBrowserDriver::with_binary(
                missing_bin,
            ))),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thr_honest", &root);

    for bad_url in [
        "about:blank",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "",
    ] {
        assert!(matches!(
            app.browser_navigate("thr_honest", bad_url).await,
            Err(AppError::InvalidArgument(_))
        ));
    }

    let err = app
        .browser_navigate("thr_honest", "https://example.org/real")
        .await
        .expect_err("absent browser executable must return an honest runtime error");
    assert!(matches!(err, AppError::Runtime(_)));
    assert!(
        app.get_browser_session("thr_honest")
            .await
            .unwrap()
            .is_none(),
        "failed navigation must not persist a fake stub session"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn browser_driver_captures_frame_deterministically_into_thread_capture() {
    let root = temp_dir("browser-driver-capture");
    let data = root.join("data");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            browser_driver: Some(MockBrowserDriver::with_pixel()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thr_cap", &root);
    let snap = app
        .browser_navigate("thr_cap", "https://example.org/captured")
        .await
        .unwrap();
    assert!(!snap.loading);
    assert_eq!(snap.title, "Mock https://example.org/captured");
    assert!(snap.frame_data_url.is_some());

    let capture = app.browser_capture_to_thread("thr_cap").await.unwrap();
    assert_eq!((capture.width, capture.height), (1, 1));
    assert!(PathBuf::from(&capture.image_path).is_file());
    let _ = std::fs::remove_dir_all(&root);
}

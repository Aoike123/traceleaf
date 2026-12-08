use super::*;

#[tokio::test]
async fn hard_cleanup_deletes_only_the_selected_threads_billing_rows() {
    let app = MeridianApp::in_memory().unwrap();
    for id in ["delete", "keep"] {
        register_workspace_and_thread(&app, "ws", id, std::path::Path::new("."));
    }
    app.db().with_conn(|conn| {
        Ok(conn.execute_batch(
            "INSERT INTO telemetry_llm_calls (id,dedupe_key,workspace_id,studio_id,thread_id,purpose,track_kind,
                 pool_id,endpoint_id,model,input_tokens,output_tokens,cost_usd,cost_source,created_at_ms)
             SELECT id,id,'ws','video',id,'main','native','pool','ep','model',1,2,0.25,'reported',1 FROM threads;
             INSERT INTO telemetry_media_jobs (job_id,workspace_id,studio_id,thread_id,pack,operation,pool_id,
                 endpoint_id,driver_id,status,cost_usd,created_at_ms)
             SELECT id,'ws','video',id,'media','render','pool','ep','driver','done',1.5,1 FROM threads;"
        )?)
    }).unwrap();
    let result = app
        .execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
            thread_ids: vec!["delete".into()],
            preserve_ledger: false,
        })
        .await
        .unwrap();
    assert_eq!(result.deleted_threads, 1);
    assert!(app.db().thread("delete").unwrap().is_none());
    assert!(app.db().llm_call("delete").unwrap().is_none());
    assert!(app.db().media_job("delete").unwrap().is_none());
    assert!(app.db().llm_call("keep").unwrap().is_some());
    assert_eq!(
        app.db()
            .media_job("keep")
            .unwrap()
            .unwrap()
            .thread_id
            .as_deref(),
        Some("keep")
    );
}

#[tokio::test]
async fn phase2_cleanup_protects_attention_and_takeover_and_preserves_ledger_rows() {
    use crate::dto::ExecuteCleanupRequest;
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            browser_driver: Some(MockBrowserDriver::blank()),
            ..Default::default()
        },
    )
    .unwrap();
    let ids = ["review", "human", "done"];
    for id in ids {
        register_workspace_and_thread(&app, "ws", id, std::path::Path::new("."));
        app.browser_navigate(id, "https://example.org/cleanup")
            .await
            .unwrap();
    }
    app.browser_takeover("human", None).await.unwrap();
    app.db().with_conn(|conn| {
        conn.execute_batch(
            "INSERT INTO attention_queue (id,studio_id,workspace_id,thread_id,kind,summary,payload_json,status,created_at_ms)
             VALUES ('pending','video','ws','review','approval','review','{}','pending',1),
                    ('past','video','ws','done','approval','review','{}','resolved',1);
             INSERT INTO telemetry_llm_calls (id,dedupe_key,workspace_id,studio_id,thread_id,purpose,track_kind,
                    pool_id,endpoint_id,model,input_tokens,output_tokens,cost_usd,cost_source,created_at_ms)
             SELECT id,id,'ws','video',id,'review','native','pool','ep','model',1,2,0.25,'reported',1 FROM threads;
             INSERT INTO telemetry_media_jobs (job_id,workspace_id,studio_id,thread_id,pack,operation,pool_id,
                    endpoint_id,driver_id,status,cost_usd,created_at_ms)
             SELECT id,'ws','video',id,'media','render','pool','ep','driver','done',1.5,1 FROM threads;"
        )?;
        Ok(())
    }).unwrap();
    let rows = || {
        ids.map(|id| {
            (
                app.db().llm_call(id).unwrap().unwrap(),
                app.db().media_job(id).unwrap().unwrap(),
            )
        })
    };
    let ledger = rows();
    let listed = app.list_cleanup_candidates().await.unwrap();
    assert_eq!(listed.len(), 3);
    for row in listed {
        assert_eq!(row.is_active, row.thread_id != "done");
        assert_eq!(row.cost_usd, 1.75);
    }
    for preserve_ledger in [true, false] {
        let result = app
            .execute_session_cleanup(ExecuteCleanupRequest {
                thread_ids: ["review", "human", "done", "review", "unknown"]
                    .map(String::from)
                    .to_vec(),
                preserve_ledger,
            })
            .await
            .unwrap();
        assert_eq!(result.skipped_active_ids, ["review", "human"]);
        assert_eq!(result.deleted_threads, usize::from(preserve_ledger));
        assert_eq!(rows(), ledger);
        for id in ["review", "human"] {
            assert!(!app.db().thread(id).unwrap().unwrap().archived);
            assert!(app.get_browser_session(id).await.unwrap().is_some());
        }
        assert!(app.db().thread("done").unwrap().unwrap().archived);
        assert!(app.get_browser_session("done").await.unwrap().is_none());
    }
}

#[tokio::test]
async fn cleanup_evicts_runtime_cache_sticky_routes_worktree_and_captures() {
    use os_pool::{EndpointOutcome, PoolAcquireRequest, RoutingStrategy};
    use os_runtime::AgentRuntime;
    use os_studio_sdk::PrepareWorkspaceReq;

    let base = temp_dir("cleanup-eviction");
    let ws_root = base.join("workspace");
    let data_dir = base.join("data");
    let worktree_root = base.join("worktrees");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&worktree_root).unwrap();

    // Initialize a minimal git repo so CodeStudio::prepare_workspace creates a real worktree.
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&ws_root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "test@meridian.local"]);
    git(&["config", "user.name", "Meridian Test"]);
    std::fs::write(ws_root.join("README.md"), "init\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);

    let app = MeridianApp::open_at(
        data_dir.join("meridian.db"),
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(worktree_root.clone()),
            browser_driver: Some(MockBrowserDriver::with_pixel()),
            ..Default::default()
        },
    )
    .unwrap();

    let ws = app
        .register_workspace("code", ws_root.to_str().unwrap(), Some("Repo".into()))
        .await
        .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_sticky".into(),
        pool_id: "default".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid/v1".into(),
        },
        credential_ref: "cred_sticky".into(),
        models: vec!["gpt-5".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-sticky-secret".into()),
    })
    .await
    .unwrap();

    let thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "editor".into(),
            title: "cleanup target".into(),
            track: ExecutionTrack::Native {
                pool_id: "default".into(),
                model: "gpt-5".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let tid = thread.thread_id.clone();

    // Populate runtime cache, pool sticky route, code worktree, and browser capture artifact.
    assert!(app.runtime().transcript(&tid).unwrap().messages.is_empty());
    assert!(app.runtime().is_thread_cached(&tid));

    let lease = app
        .pool_router()
        .acquire(
            PoolAcquireRequest {
                pool_id: "default".into(),
                required_kind: None,
                model: Some("gpt-5".into()),
                thread_id: Some(tid.clone()),
                require_vision: false,
                strategy: RoutingStrategy::StickyPriority,
                exclude_endpoint_ids: Default::default(),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    app.pool_router()
        .report(lease.endpoint_id(), EndpointOutcome::Ok { latency_ms: 10 });
    drop(lease);
    assert!(app.pool_router().has_sticky_for_thread(&tid));

    let wt = app
        .code_studio()
        .prepare_workspace(PrepareWorkspaceReq {
            workspace_id: ws.id,
            root_path: ws_root.clone(),
            thread_id: tid.clone(),
            role_id: "editor".into(),
        })
        .await
        .unwrap();
    assert!(wt.effective_cwd.is_dir());

    app.browser_navigate(&tid, "https://example.org/evict")
        .await
        .unwrap();
    let capture = app.browser_capture_to_thread(&tid).await.unwrap();
    let capture_path = PathBuf::from(&capture.image_path);
    assert!(capture_path.is_file());

    let res = app
        .execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
            thread_ids: vec![tid.clone()],
            preserve_ledger: false,
        })
        .await
        .unwrap();
    assert_eq!(res.deleted_threads, 1);

    assert!(!app.runtime().is_thread_cached(&tid));
    assert!(!app.pool_router().has_sticky_for_thread(&tid));
    assert!(!wt.effective_cwd.exists());
    assert!(!capture_path.parent().unwrap().exists());
    assert!(matches!(
        app.runtime()
            .send_turn(
                &tid,
                TurnInput {
                    text: "after hard delete".into(),
                    image_paths: vec![],
                    focus_json: None,
                },
            )
            .await,
        Err(os_runtime::RuntimeError::ThreadNotFound(_))
    ));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn cleanup_skips_active_resource_lease_during_write_tool() {
    let data = temp_dir("cleanup-lease-guard-data");
    let ws_root = temp_dir("cleanup-lease-guard-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace(
            "code",
            &ws_root.to_string_lossy(),
            Some("Cleanup Guard".to_string()),
        )
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Busy Lease Thread".into(),
            track: ExecutionTrack::Native {
                pool_id: "default".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Hold a live DB resource lease on the thread (even if `threads.status` is idle).
    let lease = app
        .studio_leases
        .acquire("write:target", &thr.thread_id, "code", 30_000)
        .await
        .unwrap();

    let cleanup = app
        .execute_session_cleanup(crate::dto::ExecuteCleanupRequest {
            thread_ids: vec![thr.thread_id.clone()],
            preserve_ledger: true,
        })
        .await
        .unwrap();
    assert_eq!(cleanup.deleted_threads, 0);
    assert_eq!(cleanup.skipped_active_ids, vec![thr.thread_id.clone()]);

    let remaining: i64 = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = ?1 AND lease_key = ?2",
                [&thr.thread_id, &lease.lease_key],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(remaining, 1, "active resource_leases row must stay intact");

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

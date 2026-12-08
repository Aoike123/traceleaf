use super::*;

#[test]
fn open_at_read_only_preflight_rejects_overlap_before_creating_wal() {
    let base = temp_dir("ro-preflight");
    let data = base.join("data");
    let ws = base.join("ws");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let db_path = data.join("meridian.sqlite");

    let db = os_db::OsDb::open(&os_db::DbConfig::file(&db_path)).unwrap();
    let canonical_ws = os_core::path_guard::resolve_real_root(&ws).unwrap();
    db.insert_workspace(&os_db::Workspace {
        id: "ws_pre".into(),
        studio_id: "code".into(),
        root_path: canonical_ws.to_string_lossy().into_owned(),
        display_name: "Pre".into(),
        fingerprint: None,
        created_at_ms: 1,
        last_opened_ms: 1,
    })
    .unwrap();
    drop(db);

    let wal = data.join("meridian.sqlite-wal");
    let shm = data.join("meridian.sqlite-shm");
    let _ = std::fs::remove_file(&wal);
    let _ = std::fs::remove_file(&shm);

    let nested_data = ws.join("nested-data");
    assert!(!nested_data.exists());
    let err = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(nested_data.clone()),
            worktree_root: Some(base.join("worktrees")),
            ..Default::default()
        },
    )
    .err()
    .expect("overlapping workspace vs data_dir must fail in read-only preflight");
    assert!(matches!(err, AppError::InvalidArgument(_)));
    assert!(
        !nested_data.exists(),
        "read-only preflight must fail before creating overlapping data_dir"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn unknown_llm_protocol_preserved_on_load_and_rejected_on_probe() {
    let data = temp_dir("unknown-proto-app-data");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO pool_endpoints
                 (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                 VALUES ('ep_unk', 'pool_unk', 'llm_api', 'custom_wire_v2', 'https://example.invalid', '', '{\"models\":[\"m1\"]}', 100, 2, 1, 10, 10)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    // PoolEndpointStore preserves persisted unknown protocols; list/probe reject them explicitly.
    let loaded = os_pool::PoolEndpointStore::load_pool(app.db(), "pool_unk").unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(
        loaded[0].endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::Unknown("custom_wire_v2".into()),
            base_url: "https://example.invalid".into(),
        }
    );

    let listed = app.list_pool_endpoints().await.unwrap();
    let unk = listed
        .iter()
        .find(|ep| ep.endpoint.id == "ep_unk")
        .expect("unknown-protocol endpoint must remain visible in list_pool_endpoints");
    assert_eq!(
        unk.endpoint.endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::Unknown("custom_wire_v2".into()),
            base_url: "https://example.invalid".into(),
        }
    );
    let probe_err = app.probe_pool_endpoint("ep_unk").await.unwrap_err();
    assert!(matches!(probe_err, AppError::InvalidArgument(_)));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn media_job_telemetry_view_serialization_covers_all_status_values() {
    for status in [
        "queued",
        "running",
        "completed",
        "failed",
        "ambiguous",
        "resolved",
    ] {
        let view = MediaJobTelemetry {
            job_id: format!("job_{status}"),
            workspace_id: "ws_1".into(),
            studio_id: "video".into(),
            thread_id: None,
            deliverable_id: Some("deliv_1".into()),
            node_id: None,
            pack: "gen".into(),
            operation: "image".into(),
            pool_id: "pool_media".into(),
            endpoint_id: "ep_media".into(),
            driver_id: "ark".into(),
            model: Some("seedream".into()),
            status: status.into(),
            duration_ms: Some(12),
            cost_usd: Some(0.01),
            output_rel_path: Some("out.png".into()),
            created_at_ms: 100,
            finished_at_ms: Some(112),
        };
        let encoded = serde_json::to_value(&view).unwrap();
        assert_eq!(encoded["status"].as_str(), Some(status));
        assert_eq!(
            encoded["job_id"].as_str(),
            Some(format!("job_{status}").as_str())
        );
    }
}

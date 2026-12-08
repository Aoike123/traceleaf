// Rust guideline compliant 2026-10-09

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use os_core::CredentialVault;
use os_pool::{CliAuthMode, CliBackend, CliProtocol, EndpointKind, LlmProtocol, PoolEndpointStore};
use os_runtime::AgentRuntime;
use studio_video_bridge::VideoWorkerConfig;
use zeroize::Zeroizing;

use crate::{AppOptions, MeridianApp, dto::UpsertPoolEndpointRequest, error::AppError};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "meridian-ep-test-{prefix}-{}-{}",
        std::process::id(),
        TEST_SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

fn ensure_runtime_meta_table(db: &os_db::OsDb) {
    db.with_conn(|conn| {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS runtime_meta (
               key   TEXT PRIMARY KEY NOT NULL,
               value TEXT NOT NULL
             );
             INSERT OR IGNORE INTO runtime_meta (key, value) VALUES ('config_version', '1');",
        )?;
        Ok(())
    })
    .unwrap();
}

fn read_config_version(db: &os_db::OsDb) -> i64 {
    db.with_conn(|conn| {
        let raw: String = conn.query_row(
            "SELECT value FROM runtime_meta WHERE key = 'config_version'",
            [],
            |r| r.get(0),
        )?;
        Ok(raw.parse::<i64>().unwrap())
    })
    .unwrap()
}

#[tokio::test]
async fn startup_and_list_preserve_unknown_llm_protocol_while_probe_and_dispatch_fail_closed() {
    let base = temp_dir("unknown-proto");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("meridian.db");

    {
        let app = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig {
                data_dir: data_dir.clone(),
                ..Default::default()
            },
            AppOptions {
                data_dir: Some(data_dir.clone()),
                worktree_root: Some(base.join("worktrees")),
                ..Default::default()
            },
        )
        .unwrap();

        app.db()
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO pool_endpoints
                     (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                     VALUES ('ep_custom_v9', 'pool_custom', 'llm_api', 'custom_v9', 'https://custom.example.invalid', '', '{\"models\":[\"m1\"]}', 100, 2, 1, 10, 10)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let _ = app.shutdown().await;
    }

    // Reopening from disk must succeed despite pre-existing Unknown("custom_v9") row.
    let reopened = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(base.join("worktrees")),
            ..Default::default()
        },
    )
    .unwrap();

    let listed = reopened.list_pool_endpoints().await.unwrap();
    let found = listed
        .iter()
        .find(|v| v.endpoint.id == "ep_custom_v9")
        .expect("unknown protocol endpoint must be preserved in list");
    assert_eq!(
        found.endpoint.endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::Unknown("custom_v9".into()),
            base_url: "https://custom.example.invalid".into(),
        }
    );

    let probe_err = reopened
        .probe_pool_endpoint("ep_custom_v9")
        .await
        .unwrap_err();
    assert!(
        matches!(probe_err, AppError::InvalidArgument(ref msg) if msg.contains("custom_v9")),
        "expected InvalidArgument for unknown protocol probe, got: {probe_err:?}"
    );

    let dispatch_err = reopened
        .pool_router()
        .acquire(
            os_pool::PoolAcquireRequest {
                pool_id: "pool_custom".into(),
                required_kind: Some(os_pool::EndpointKindFilter::LlmApi),
                model: None,
                thread_id: None,
                require_vision: false,
                strategy: os_pool::RoutingStrategy::StickyPriority,
                exclude_endpoint_ids: Default::default(),
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(dispatch_err, os_pool::PoolError::UnsupportedProtocol(ref p) if p == "custom_v9"),
        "expected UnsupportedProtocol on dispatch, got: {dispatch_err:?}"
    );

    let _ = reopened.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn upsert_pool_endpoint_validates_before_mutating_sqlite_or_vault() {
    let vault = Arc::new(os_core::vault::MemoryCredentialVault::new());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            vault: Some(vault.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    // Saving an unknown LLM protocol must fail before touching SQLite or Vault.
    let err = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_invalid_new".into(),
            pool_id: "pool_api".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::Unknown("unregistered_wire".into()),
                base_url: "https://example.invalid".into(),
            },
            credential_ref: "vault:ep_invalid_new".into(),
            models: vec!["m1".into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("sk-should-not-write".into()),
        })
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::InvalidArgument(_)));
    assert!(
        PoolEndpointStore::load_endpoint(app.db(), "ep_invalid_new")
            .unwrap()
            .is_none()
    );
    assert!(
        vault
            .resolve("vault:ep_invalid_new")
            .await
            .unwrap()
            .is_none()
    );

    // Rejecting `agy` + `HostAuth` must also fail pre-commit without touching SQLite or Vault.
    let agy_err = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_agy_host".into(),
            pool_id: "pool_agy".into(),
            endpoint_kind: EndpointKind::CliDriver {
                driver_id: "agy".into(),
                protocol: CliProtocol::Acp,
                command: "agy".into(),
                args: vec!["acp".into()],
                auth_mode: CliAuthMode::HostAuth,
                isolated_home: None,
                account_id: None,
                api_key_env: None,
                base_url: None,
                api_protocol: None,
                extra_env: Default::default(),
                sandbox_args: vec![],
            },
            credential_ref: "vault:ep_agy_host".into(),
            models: vec![],
            weight: Some(100),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some("sk-should-not-write-agy".into()),
        })
        .await
        .unwrap_err();
    assert!(matches!(agy_err, AppError::InvalidArgument(_)));
    assert!(
        PoolEndpointStore::load_endpoint(app.db(), "ep_agy_host")
            .unwrap()
            .is_none()
    );
    assert!(vault.resolve("vault:ep_agy_host").await.unwrap().is_none());

    // Valid endpoint edited with invalid protocol preserves existing SQLite row & Vault secret.
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_keep".into(),
        pool_id: "pool_api".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: "https://valid.example.invalid".into(),
        },
        credential_ref: "vault:ep_keep".into(),
        models: vec!["gpt-5".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-original".into()),
    })
    .await
    .unwrap();

    let edit_err = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_keep".into(),
            pool_id: "pool_api".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::Unknown("broken_edit".into()),
                base_url: "https://broken.example.invalid".into(),
            },
            credential_ref: "vault:ep_keep".into(),
            models: vec!["gpt-5".into()],
            weight: Some(50),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some("sk-overwritten".into()),
        })
        .await
        .unwrap_err();
    assert!(matches!(edit_err, AppError::InvalidArgument(_)));

    let stored = PoolEndpointStore::load_endpoint(app.db(), "ep_keep")
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: "https://valid.example.invalid".into(),
        }
    );
    assert_eq!(
        vault.resolve("vault:ep_keep").await.unwrap(),
        Some(Zeroizing::new("sk-original".to_owned()))
    );
    let _ = app.shutdown().await;
}

#[tokio::test]
async fn upsert_pool_endpoint_updates_existing_account_isolated_home() {
    let base = temp_dir("sync-cli-home");
    let data_dir = base.join("data");
    let home_1 = base.join("homes").join("acc-v1");
    let home_2 = base.join("homes").join("acc-v2");
    std::fs::create_dir_all(&data_dir).unwrap();

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir),
            ..Default::default()
        },
    )
    .unwrap();

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_codex_1".into(),
        pool_id: "pool_codex".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: CliBackend::Codex,
            isolated_home: home_1.clone(),
            account_id: "acct_mutable".into(),
        },
        credential_ref: "vault:codex:v1".into(),
        models: vec!["gpt-5-codex".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    assert_eq!(
        app.accounts
            .verify_isolated_home_unique("acct_mutable")
            .unwrap()
            .canonicalize()
            .unwrap(),
        home_1.canonicalize().unwrap()
    );

    // Update isolated_home on the same account_id: registry must update to home_2.
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_codex_1".into(),
        pool_id: "pool_codex".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: CliBackend::Codex,
            isolated_home: home_2.clone(),
            account_id: "acct_mutable".into(),
        },
        credential_ref: "vault:codex:v2".into(),
        models: vec!["gpt-5-codex".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();

    assert_eq!(
        app.accounts
            .verify_isolated_home_unique("acct_mutable")
            .unwrap()
            .canonicalize()
            .unwrap(),
        home_2.canonicalize().unwrap()
    );
    assert_eq!(
        app.accounts.get("acct_mutable").unwrap().credential_ref,
        "vault:codex:v2"
    );

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn endpoint_mutations_bump_config_version_and_evict_idle_thread_cache() {
    let base = temp_dir("cfg-version");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();

    let app = MeridianApp::in_memory().unwrap();
    ensure_runtime_meta_table(app.db());
    assert_eq!(read_config_version(app.db()), 1);

    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_ep_cfg', 'code', ?1, 'WS', 1, 1)",
                [ws_root.to_string_lossy().as_ref()],
            )?;
            Ok(())
        })
        .unwrap();

    let thread = app
        .runtime()
        .create_thread(os_runtime::CreateThreadSpec {
            studio_id: "code".into(),
            workspace_id: "ws_ep_cfg".into(),
            role_id: "coder".into(),
            title: "cached-thread".into(),
            track: os_runtime::ExecutionTrack::Native {
                pool_id: "pool_cfg".into(),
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
    let _ = app.runtime().transcript(&thread.thread_id).unwrap();
    assert!(app.runtime().is_thread_cached(&thread.thread_id));

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cfg_1".into(),
        pool_id: "pool_cfg".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://cfg.example.invalid".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    assert_eq!(read_config_version(app.db()), 2);
    assert!(!app.runtime().is_thread_cached(&thread.thread_id));

    // Re-hydrate thread into cache, then toggle endpoint.
    let _ = app.runtime().transcript(&thread.thread_id).unwrap();
    assert!(app.runtime().is_thread_cached(&thread.thread_id));
    let (gate, mut controller) = crate::TestPauseGate::pair();
    *app.post_commit_pause.lock().unwrap() = Some(gate);
    let caller_app = app.clone();
    let caller =
        tokio::spawn(async move { caller_app.toggle_pool_endpoint("ep_cfg_1", false).await });
    controller.wait_entered().await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    controller.release();
    // The supervised task holds the mutation lock through publication and cache eviction.
    drop(app.endpoint_lock.lock().await);
    let statuses = app.pool_router.statuses().unwrap();
    assert!(
        !statuses
            .iter()
            .find(|s| s.endpoint.id == "ep_cfg_1")
            .unwrap()
            .endpoint
            .enabled
    );
    assert_eq!(read_config_version(app.db()), 3);
    assert!(!app.runtime().is_thread_cached(&thread.thread_id));

    // Re-hydrate thread into cache, then delete endpoint.
    let _ = app.runtime().transcript(&thread.thread_id).unwrap();
    assert!(app.runtime().is_thread_cached(&thread.thread_id));
    app.delete_pool_endpoint("ep_cfg_1").await.unwrap();
    assert_eq!(read_config_version(app.db()), 4);
    assert!(!app.runtime().is_thread_cached(&thread.thread_id));

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn busy_endpoint_write_preserves_retryability_and_database_source() {
    use std::error::Error;
    let base = temp_dir("busy");
    let path = base.join("meridian.db");
    let app = MeridianApp::open_at(
        path.clone(),
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(base.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    app.db()
        .with_conn(|conn| Ok(conn.busy_timeout(std::time::Duration::ZERO)?))
        .unwrap();
    let other = os_db::rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let err = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "busy".into(),
            pool_id: "pool".into(),
            credential_ref: String::new(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiResponses,
                base_url: "https://example.invalid".into(),
            },
            models: vec![],
            weight: None,
            max_concurrency: None,
            enabled: None,
            secret: None,
        })
        .await
        .unwrap_err();
    assert!(err.is_retryable() && err.to_string().contains("database_upsert"));
    assert!(
        matches!(err.source().and_then(|s| s.downcast_ref::<os_db::DbError>()),
        Some(os_db::DbError::Sqlite(os_db::rusqlite::Error::SqliteFailure(e,_))) if e.code == os_db::rusqlite::ErrorCode::DatabaseBusy)
    );
    drop(other);
    drop(app);
    std::fs::remove_dir_all(base).unwrap();
}

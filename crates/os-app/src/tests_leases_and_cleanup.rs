// Rust guideline compliant 2026-10-09

use super::*;
use crate::{
    dto::{ExecuteCleanupRequest, UpsertPoolEndpointRequest},
    error::ErrorCategory,
};
use async_trait::async_trait;
use os_core::{CredentialStatus, CredentialVault, OsError, time::now_ms};
use os_governance::{AttentionItem, AttentionKind, AttentionQueue};
use os_pool::{CliBackend, EndpointKind, LlmProtocol};
use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use zeroize::Zeroizing;

struct FailingVault {
    inner: StdMutex<HashMap<String, String>>,
    fail_on_value: StdMutex<Option<String>>,
}

impl FailingVault {
    fn with_secret(key: &str, secret: &str) -> Self {
        let mut map = HashMap::new();
        map.insert(key.to_owned(), secret.to_owned());
        Self {
            inner: StdMutex::new(map),
            fail_on_value: StdMutex::new(None),
        }
    }

    fn get_plain(&self, key: &str) -> Option<String> {
        self.inner.lock().unwrap().get(key).cloned()
    }
}

#[async_trait]
impl CredentialVault for FailingVault {
    async fn describe(&self, key: &str) -> Result<CredentialStatus, OsError> {
        let configured = self.inner.lock().unwrap().contains_key(key);
        Ok(CredentialStatus {
            key_ref: key.to_owned(),
            configured,
            source: "test".into(),
            masked_preview: None,
        })
    }

    async fn resolve(&self, key: &str) -> Result<Option<Zeroizing<String>>, OsError> {
        Ok(self
            .inner
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .map(Zeroizing::new))
    }

    async fn set(&self, key: &str, value: Zeroizing<String>) -> Result<(), OsError> {
        let should_fail = self
            .fail_on_value
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|target| target == value.as_str());
        if should_fail {
            return Err(OsError::Storage("injected vault rollback failure".into()));
        }
        self.inner
            .lock()
            .unwrap()
            .insert(key.to_owned(), value.as_str().to_owned());
        Ok(())
    }

    async fn unset(&self, key: &str) -> Result<bool, OsError> {
        Ok(self.inner.lock().unwrap().remove(key).is_some())
    }
}

struct HungShutdownStudio {
    id: String,
    shutdown_called: Option<Arc<AtomicBool>>,
    hang: bool,
}

#[async_trait]
impl StudioPlugin for HungShutdownStudio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: self.id.clone(),
            label: self.id.clone(),
            icon: "code".into(),
            concurrency_mode: ConcurrencyMode::ResourceLease,
            cost_unit_label: None,
        }
    }
    async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(vec![])
    }
    fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
        Vec::new()
    }
    async fn call_tool(
        &self,
        _: &StudioSessionCtx,
        _: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        unreachable!()
    }
    async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
        Ok(())
    }
    async fn render_context(
        &self,
        _: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        Ok(StudioContextBlock {
            guide: String::new(),
            state: String::new(),
            state_hash: "h".into(),
        })
    }
    async fn verify_edits(
        &self,
        _: &StudioSessionCtx,
        _: &[String],
    ) -> Result<Vec<String>, StudioError> {
        Ok(vec![])
    }
    async fn prepare_workspace(
        &self,
        _: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError> {
        unreachable!()
    }
    async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
        Ok(())
    }
    async fn shutdown(&self) -> Result<(), StudioError> {
        if let Some(flag) = &self.shutdown_called {
            flag.store(true, Ordering::SeqCst);
        }
        if self.hang {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

#[tokio::test]
async fn upsert_and_toggle_pool_endpoint_compensate_exact_snapshot_and_name_failed_phase() {
    let dir = temp_dir("ep-comp");
    let vault = Arc::new(FailingVault::with_secret("cred_ep", "old-secret"));
    let app = MeridianApp::open_at(
        dir.join("os.sqlite"),
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(dir.join("data")),
            worktree_root: Some(dir.join("wt")),
            vault: Some(vault.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    // Seed an existing endpoint in DB and router, plus an existing account taking isolated home.
    let home_one = dir.join("cli-home-one");
    let home_conflict = dir.join("cli-home-conflict");
    std::fs::create_dir_all(&home_one).unwrap();
    std::fs::create_dir_all(&home_conflict).unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cli_blocker".into(),
        pool_id: "codex".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: CliBackend::Codex,
            account_id: "acct_blocker".into(),
            isolated_home: home_conflict.clone(),
        },
        credential_ref: "cred_blocker".into(),
        models: vec!["gpt-5".into()],
        weight: Some(10),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();

    let orig = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_target".into(),
            pool_id: "api".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiResponses,
                base_url: "https://original.example.invalid".into(),
            },
            credential_ref: "cred_ep".into(),
            models: vec!["gpt-5".into()],
            weight: Some(50),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("old-secret".into()),
        })
        .await
        .unwrap();
    assert_eq!(orig.endpoint.weight, 50);

    // Trigger cli_account_sync failure (DuplicateHome) after vault & DB were mutated.
    let err = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_target".into(),
            pool_id: "codex".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: CliBackend::Codex,
                account_id: "acct_new".into(),
                isolated_home: home_conflict.clone(),
            },
            credential_ref: "cred_ep".into(),
            models: vec!["gpt-5".into()],
            weight: Some(99),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some("new-secret".into()),
        })
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("cli_account_sync"),
        "expected failed phase name in error, got: {msg}"
    );
    assert_eq!(
        vault.get_plain("cred_ep").as_deref(),
        Some("old-secret"),
        "vault secret must roll back to prior snapshot"
    );
    let restored = app
        .list_pool_endpoints()
        .await
        .unwrap()
        .into_iter()
        .find(|v| v.endpoint.id == "ep_target")
        .unwrap();
    assert_eq!(restored.endpoint.weight, 50);
    assert_eq!(restored.endpoint.pool_id, "api");

    // Verify dual-phase error names BOTH failed forward phase AND failed compensation phase.
    *vault.fail_on_value.lock().unwrap() = Some("old-secret".into());
    let dual_err = app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_target".into(),
            pool_id: "codex".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: CliBackend::Codex,
                account_id: "acct_new_2".into(),
                isolated_home: home_conflict,
            },
            credential_ref: "cred_ep".into(),
            models: vec!["gpt-5".into()],
            weight: Some(88),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some("new-secret-2".into()),
        })
        .await
        .unwrap_err();
    let dual_msg = dual_err.to_string();
    assert!(dual_msg.contains("cli_account_sync"), "got: {dual_msg}");
    assert!(dual_msg.contains("vault_rollback"), "got: {dual_msg}");
    *vault.fail_on_value.lock().unwrap() = None;

    // Insert a row with enabled=0 directly in DB (missing from router) to test toggle_pool_endpoint
    // reading real prev_enabled instead of `!enabled`.
    let now = now_ms();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO pool_endpoints (
                     id, pool_id, kind, protocol, base_url, credential_ref, config_json,
                     weight, max_concurrency, enabled, created_at_ms, updated_at_ms
                 ) VALUES ('ep_db_only', 'api', 'llm_api', 'openai_responses', 'https://db-only.example.invalid', '', '{}', 10, 1, 0, ?1, ?1)",
                [now],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let toggle_err = app
        .toggle_pool_endpoint("ep_db_only", false)
        .await
        .unwrap_err();
    assert!(toggle_err.to_string().contains("pool_router_toggle"));
    let enabled_after: i64 = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT enabled FROM pool_endpoints WHERE id = 'ep_db_only'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(
        enabled_after, 0,
        "rollback must restore actual prior enabled=0 instead of flipping !enabled"
    );

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cleanup_jobs_records_failures_and_retries_on_reinvoke_and_open_at() {
    let dir = temp_dir("cleanup-jobs");
    let data_dir = dir.join("data");
    let db_path = dir.join("os.sqlite");
    let app = MeridianApp::open_at(
        db_path.clone(),
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(dir.join("wt")),
            ..Default::default()
        },
    )
    .unwrap();

    let ws_root = dir.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let now = now_ms();
    let tid = "thr_cleanup_fail".to_owned();
    app.db()
        .write_async({
            let tid = tid.clone();
            let ws = ws_root.to_string_lossy().into_owned();
            move |tx| {
                tx.execute(
                    "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                     VALUES ('ws_cl', 'code', ?1, 'cl', ?2, ?2)",
                    os_db::rusqlite::params![ws, now],
                )?;
                tx.execute(
                    "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                     VALUES (?1, 'ws_cl', 'code', 'coder', 'cleanup', '{}', 'idle', ?2, ?2)",
                    os_db::rusqlite::params![tid, now],
                )?;
                Ok(())
            }
        })
        .await
        .unwrap();

    let capture_dir = data_dir.join("browser_captures").join(&tid);
    std::fs::create_dir_all(&capture_dir).unwrap();
    let locked_file_path = capture_dir.join("locked.bin");

    #[cfg(windows)]
    let lock_guard = {
        use std::os::windows::fs::OpenOptionsExt;
        Some(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&locked_file_path)
                .unwrap(),
        )
    };
    #[cfg(unix)]
    let lock_guard = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&locked_file_path, b"locked").unwrap();
        std::fs::set_permissions(&capture_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        Some(capture_dir.clone())
    };

    let res1 = app
        .execute_session_cleanup(ExecuteCleanupRequest {
            thread_ids: vec![tid.clone()],
            preserve_ledger: false,
        })
        .await
        .unwrap();
    assert_eq!(res1.deleted_threads, 1);
    assert_eq!(res1.failed_cleanup_thread_ids, vec![tid.clone()]);
    assert_eq!(res1.cleanup_errors.len(), 1);

    let (status1, attempts1, err1): (String, i64, Option<String>) = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT status, attempts, last_error FROM cleanup_jobs WHERE thread_id = ?1",
                [&tid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        })
        .unwrap();
    assert_eq!(status1, "failed");
    assert_eq!(attempts1, 1);
    assert!(err1.is_some());

    // Idempotent retry via execute_session_cleanup increments attempts while still locked.
    let res2 = app
        .execute_session_cleanup(ExecuteCleanupRequest {
            thread_ids: vec![tid.clone()],
            preserve_ledger: false,
        })
        .await
        .unwrap();
    assert_eq!(res2.failed_cleanup_thread_ids, vec![tid.clone()]);
    let attempts2: i64 = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT attempts FROM cleanup_jobs WHERE thread_id = ?1",
                [&tid],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(attempts2, 2);

    // Release the file lock and reopen via MeridianApp::open_at to trigger startup sweep.
    #[cfg(windows)]
    drop(lock_guard);
    #[cfg(unix)]
    if let Some(p) = lock_guard {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = app.shutdown().await;
    drop(app);

    let reopened = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(dir.join("wt")),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !capture_dir.exists(),
        "startup cleanup sweep must remove leftover capture directory once unlocked"
    );
    let (status3, attempts3, err3): (String, i64, Option<String>) = reopened
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT status, attempts, last_error FROM cleanup_jobs WHERE thread_id = ?1",
                [&tid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        })
        .unwrap();
    assert_eq!(status3, "completed");
    assert_eq!(attempts3, 3);
    assert!(err3.is_none());

    let _ = reopened.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn app_error_category_and_retryability_preserve_json_wire_parity() {
    let busy = AppError::from(os_db::rusqlite::Error::SqliteFailure(
        os_db::rusqlite::ffi::Error::new(os_db::rusqlite::ffi::SQLITE_BUSY),
        None,
    ));
    assert_eq!(busy.category(), ErrorCategory::TransientDatabase);
    assert!(busy.is_retryable());
    let busy_json = serde_json::to_value(&busy).unwrap();
    assert_eq!(busy_json["code"], "database");

    let locked = AppError::from(os_db::DbError::Sqlite(
        os_db::rusqlite::Error::SqliteFailure(
            os_db::rusqlite::ffi::Error::new(os_db::rusqlite::ffi::SQLITE_LOCKED),
            None,
        ),
    ));
    assert_eq!(locked.category(), ErrorCategory::TransientDatabase);
    assert!(locked.is_retryable());

    let constraint = AppError::from(os_db::rusqlite::Error::SqliteFailure(
        os_db::rusqlite::ffi::Error::new(os_db::rusqlite::ffi::SQLITE_CONSTRAINT),
        None,
    ));
    assert_eq!(constraint.category(), ErrorCategory::PermanentDatabase);
    assert!(!constraint.is_retryable());
    let constraint_json = serde_json::to_value(&constraint).unwrap();
    assert_eq!(constraint_json["code"], "database");

    let invalid = AppError::InvalidArgument("bad".into());
    assert_eq!(invalid.category(), ErrorCategory::Validation);
    assert!(!invalid.is_retryable());
    assert_eq!(
        serde_json::to_value(&invalid).unwrap(),
        json!({"code": "invalid_argument", "message": "bad"})
    );

    assert_eq!(
        AppError::NotFound("x".into()).category(),
        ErrorCategory::NotFound
    );
    assert_eq!(
        AppError::Unauthorized("x".into()).category(),
        ErrorCategory::Unauthorized
    );
    assert_eq!(
        AppError::Conflict("x".into()).category(),
        ErrorCategory::Conflict
    );
    assert_eq!(
        AppError::Studio("x".into()).category(),
        ErrorCategory::Studio
    );
    assert_eq!(
        AppError::Runtime("x".into()).category(),
        ErrorCategory::Runtime
    );
}

#[tokio::test]
async fn resolve_attention_item_with_proof_persists_proof_to_dispatch_ledger() {
    let app = MeridianApp::in_memory().unwrap();
    let now = now_ms();
    let dir = temp_dir("attn-proof");
    app.db()
        .write_async({
            let ws = dir.to_string_lossy().into_owned();
            move |tx| {
                tx.execute(
                    "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                     VALUES ('ws_ap', 'video', ?1, 'ap', ?2, ?2)",
                    os_db::rusqlite::params![ws, now],
                )?;
                tx.execute(
                    "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                     VALUES ('thr_ap', 'ws_ap', 'video', 'director', 'ap', '{}', 'idle', ?1, ?1)",
                    [now],
                )?;
                tx.execute(
                    "INSERT INTO job_dispatch_ledger (
                         job_id, request_key, dispatch_epoch, pool_id, endpoint_id, endpoint_generation, driver_id, status, created_at_ms, updated_at_ms
                     ) VALUES ('job_ap', 'req_ap#r0', 1, 'video_pool', 'ep_1', 1, 'remotion', 'ambiguous', ?1, ?1)",
                    [now],
                )?;
                Ok(())
            }
        })
        .await
        .unwrap();

    let queue = os_governance::SqliteAttentionQueue::new(app.db().clone());
    queue
        .enqueue(AttentionItem {
            id: "att_ap".into(),
            studio_id: "video".into(),
            workspace_id: "ws_ap".into(),
            thread_id: Some("thr_ap".into()),
            kind: AttentionKind::AmbiguousAlert,
            priority: 100,
            summary: "ambiguous job".into(),
            payload_json: json!({ "job_id": "job_ap" }),
            status: "pending".into(),
            created_at_ms: now,
        })
        .await
        .unwrap();

    // Unbilled claim without proof must fail validation.
    let err = app
        .resolve_attention_item_with_proof(
            "att_ap",
            json!({"decision": "confirmed_not_billed"}),
            Some("rem_42"),
            true,
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::InvalidArgument(_)), "got {err:?}");

    let item = app
        .resolve_attention_item_with_proof(
            "att_ap",
            json!({"decision": "confirmed_not_billed"}),
            Some("rem_42"),
            true,
            Some(json!({"receipt_id": "rcpt_77"})),
        )
        .await
        .unwrap();
    assert_eq!(item.status, "resolved");

    let (ledger_status, remote_id, unbilled, proof_json): (
        String,
        Option<String>,
        i64,
        Option<String>,
    ) = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT status, remote_job_id, upstream_unbilled_proof, resolution_proof_json
                     FROM job_dispatch_ledger WHERE job_id = 'job_ap'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?)
        })
        .unwrap();
    assert_eq!(ledger_status, "resolved");
    assert_eq!(remote_id.as_deref(), Some("rem_42"));
    assert_eq!(unbilled, 1);
    let parsed: Value = serde_json::from_str(proof_json.as_deref().unwrap()).unwrap();
    assert_eq!(parsed["receipt_id"], "rcpt_77");

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn meridian_app_shutdown_bounds_hung_studio_plugin() {
    let hung = Arc::new(HungShutdownStudio {
        id: "hung_studio".into(),
        shutdown_called: None,
        hang: true,
    });
    let sibling_done = Arc::new(AtomicBool::new(false));
    let sibling = Arc::new(HungShutdownStudio {
        id: "sibling_studio".into(),
        shutdown_called: Some(sibling_done.clone()),
        hang: false,
    });
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            extra_studios: vec![hung, sibling],
            ..Default::default()
        },
    )
    .unwrap();

    let errors = tokio::time::timeout(Duration::from_secs(7), app.shutdown())
        .await
        .expect("app.shutdown() must return within bounded per-plugin timeout");
    assert!(
        sibling_done.load(Ordering::SeqCst),
        "sibling plugin must still shut down after hung plugin times out"
    );
    assert!(
        errors.iter().any(|(id, _)| id == "hung_studio"),
        "timeout error for hung plugin must be reported: {errors:?}"
    );
    assert!(
        app.background_errors()
            .iter()
            .any(|e| e.source() == "studio_shutdown" && e.message().contains("hung_studio")),
        "hung plugin shutdown timeout must be recorded in background_errors"
    );
}

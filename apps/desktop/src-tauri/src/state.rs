use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, broadcast};

use crate::runtime::{RuntimeServices, ThreadSession};
use os_core::OsError;
use os_db::{DbConfig, OsDb};
use os_governance::{SqliteAttentionQueue, SqliteLeaseManager};
use os_pool::{ManagedPoolRouter, PoolEndpoint, PoolEndpointStore};
use os_runtime::AgentRuntimeImpl;
use studio_code::CodeStudio;
use studio_video_bridge::{VideoStudioBridge, VideoWorkerConfig};

pub const MERIDIAN_DIR_NAME: &str = ".meridian";
pub const MERIDIAN_DB_FILENAME: &str = "meridian.db";
const WORKER_ENTRY_REL: &str = "workers/video-node/src/index.ts";

#[derive(Clone)]
pub struct AppState {
    pub db: OsDb,
    pub scheduler: os_scheduler::SqliteScheduler,
    pub db_path: PathBuf,
    pub data_dir: PathBuf,
    pub pool_router: Arc<ManagedPoolRouter>,
    pub attention_queue: Arc<SqliteAttentionQueue>,
    pub lease_manager: Arc<SqliteLeaseManager>,
    pub runtime: Arc<AgentRuntimeImpl>,
    pub(crate) runtime_services: RuntimeServices,
    pub(crate) runtime_roots: HashMap<String, PathBuf>,
    pub(crate) sessions: Arc<Mutex<HashMap<String, ThreadSession>>>,
    pub(crate) attention_updates: broadcast::Sender<()>,
    pub code_studio: Arc<CodeStudio>,
    pub video_studio: Arc<VideoStudioBridge>,
}

fn load_initial_endpoints(db: &OsDb) -> Result<Vec<PoolEndpoint>, OsError> {
    let pool_ids: Vec<String> = db
        .with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT DISTINCT pool_id FROM pool_endpoints ORDER BY pool_id ASC")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .map_err(OsError::from)?;

    let mut endpoints = Vec::new();
    for pool_id in pool_ids {
        let mut loaded = PoolEndpointStore::load_pool(db, &pool_id)
            .map_err(|e| OsError::Storage(e.to_string()))?;
        endpoints.append(&mut loaded);
    }
    Ok(endpoints)
}

pub fn resolve_video_worker_config(
    resource_dir: Option<&Path>,
) -> Result<VideoWorkerConfig, OsError> {
    if let Some(dir) = resource_dir {
        if !dir.is_absolute() {
            return Err(OsError::InvalidArgument(
                "resource directory must be absolute".into(),
            ));
        }
        let entry = dir.join(WORKER_ENTRY_REL);
        let runner = entry.with_file_name("remotion-runner.ts");
        if runner.is_file() || entry.is_file() {
            let root = dir
                .canonicalize()
                .map_err(|e| OsError::Storage(e.to_string()))?;
            for file in [&runner, &entry].into_iter().filter(|p| p.is_file()) {
                let target = file
                    .canonicalize()
                    .map_err(|e| OsError::Storage(e.to_string()))?;
                if !target.starts_with(&root) {
                    return Err(OsError::InvalidArgument(
                        "bundled video script is outside the resource directory".into(),
                    ));
                }
            }
            return Ok(VideoWorkerConfig {
                worker_entry: entry.to_string_lossy().into_owned(),
                ..Default::default()
            });
        }
    }

    #[cfg(any(debug_assertions, test))]
    for dir in Path::new(env!("CARGO_MANIFEST_DIR")).ancestors() {
        let entry = dir.join(WORKER_ENTRY_REL);
        if entry.with_file_name("remotion-runner.ts").is_file() {
            return Ok(VideoWorkerConfig {
                worker_entry: entry.to_string_lossy().into_owned(),
                ..Default::default()
            });
        }
    }

    // Local tools still work when the optional renderer is absent. An export
    // reports the missing script against its job at the point of use.
    let entry = resource_dir.unwrap_or(Path::new("")).join(WORKER_ENTRY_REL);
    Ok(VideoWorkerConfig {
        worker_entry: entry.to_string_lossy().into_owned(),
        ..Default::default()
    })
}

fn watch_attention(db: &OsDb) -> Result<broadcast::Sender<()>, OsError> {
    let (updates, _) = broadcast::channel(1);
    let notify = updates.clone();
    db.with_conn(|conn| {
        // These IDs commit or roll back with the producer. The hook only wakes the
        // forwarder, which reads them after the shared connection is released.
        conn.execute_batch(
            "CREATE TEMP TABLE desktop_attention_changes(id TEXT PRIMARY KEY);
            CREATE TEMP TRIGGER desktop_attention_insert AFTER INSERT ON main.attention_queue BEGIN
                INSERT OR IGNORE INTO desktop_attention_changes VALUES (NEW.id);
            END;
            CREATE TEMP TRIGGER desktop_attention_update AFTER UPDATE ON main.attention_queue BEGIN
                INSERT OR IGNORE INTO desktop_attention_changes VALUES (NEW.id);
            END;",
        )?;
        conn.update_hook(Some(move |action, _: &str, table: &str, _: i64| {
            if action == rusqlite::hooks::Action::SQLITE_INSERT
                && table == "desktop_attention_changes"
            {
                let _ = notify.send(());
            }
        }));
        Ok(())
    })?;
    Ok(updates)
}

impl AppState {
    fn build(
        db: OsDb,
        db_path: PathBuf,
        data_dir: PathBuf,
        video_config: VideoWorkerConfig,
    ) -> Result<Self, OsError> {
        let endpoints = load_initial_endpoints(&db)?;
        let accounts = crate::runtime::cli_accounts(&endpoints);
        let vault: Arc<dyn os_core::CredentialVault> = if db_path == Path::new(":memory:") {
            Arc::new(os_core::vault::MemoryCredentialVault::new())
        } else {
            Arc::new(os_core::vault::FileCredentialVault::new(
                data_dir.join("vault"),
            ))
        };
        let pool_router = Arc::new(ManagedPoolRouter::with_vault(endpoints, vault));
        pool_router
            .attach_db(db.clone())
            .map_err(|e| OsError::Storage(e.to_string()))?;
        let attention_queue = Arc::new(SqliteAttentionQueue::new(db.clone()));
        let attention_updates = watch_attention(&db)?;
        let code_studio = Arc::new(
            CodeStudio::new().with_attention(Arc::new(crate::runtime::CodeAttention(db.clone()))),
        );
        let video_studio = Arc::new(VideoStudioBridge::new(VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..video_config
        }));
        let lease_manager = Arc::new(SqliteLeaseManager::new(db.clone()));
        let runtime_services = RuntimeServices::new(
            db.clone(),
            pool_router.clone(),
            accounts,
            lease_manager.clone(),
            code_studio.clone(),
            video_studio.clone(),
        )?;
        let runtime_roots = db.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT id, root_path FROM workspaces")?;
            Ok(stmt
                .query_map([], |row| {
                    Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?)))
                })?
                .collect::<rusqlite::Result<HashMap<_, _>>>()?)
        })?;
        let runtime = runtime_services.build(runtime_roots.clone());

        Ok(Self {
            scheduler: os_scheduler::SqliteScheduler::new(db.clone()),
            db,
            db_path,
            data_dir,
            pool_router,
            attention_queue,
            attention_updates,
            lease_manager,
            code_studio,
            video_studio,
            runtime,
            runtime_services,
            runtime_roots,
            sessions: Default::default(),
        })
    }

    /// Resolves the OS-level Meridian data directory (`~/.meridian`), falling back to
    /// Tauri's `app_data_dir` if neither `HOME` nor `USERPROFILE` is set.
    /// Never stores OS state inside user workspace directories (Exit Gate #4).
    pub fn resolve_data_dir(fallback_app_data: Option<PathBuf>) -> Result<PathBuf, OsError> {
        if let Some(home) = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|v| !v.is_empty())
        {
            return Ok(PathBuf::from(home).join(MERIDIAN_DIR_NAME));
        }
        if let Some(app_data) = fallback_app_data {
            return Ok(app_data);
        }
        Err(OsError::Storage(
            "unable to determine ~/.meridian or OS app data directory".to_string(),
        ))
    }

    pub fn default_db_path(fallback_app_data: Option<PathBuf>) -> Result<PathBuf, OsError> {
        Ok(Self::resolve_data_dir(fallback_app_data)?.join(MERIDIAN_DB_FILENAME))
    }

    pub fn open_default(
        fallback_app_data: Option<PathBuf>,
        resource_dir: &Path,
    ) -> Result<Self, OsError> {
        let data_dir = Self::resolve_data_dir(fallback_app_data)?;
        std::fs::create_dir_all(&data_dir).map_err(|e| OsError::Storage(e.to_string()))?;
        let db_path = data_dir.join(MERIDIAN_DB_FILENAME);
        let db = OsDb::open(&DbConfig::file(&db_path)).map_err(OsError::from)?;
        Self::build(
            db,
            db_path,
            data_dir,
            resolve_video_worker_config(Some(resource_dir))?,
        )
    }

    pub fn open_at(db_path: PathBuf) -> Result<Self, OsError> {
        let db_path = std::path::absolute(db_path).map_err(|e| OsError::Storage(e.to_string()))?;
        let data_dir = db_path.parent().map(PathBuf::from).ok_or_else(|| {
            OsError::InvalidArgument("db_path must have a parent directory".to_string())
        })?;
        std::fs::create_dir_all(&data_dir).map_err(|e| OsError::Storage(e.to_string()))?;
        let db = OsDb::open(&DbConfig::file(&db_path)).map_err(OsError::from)?;
        Self::build(db, db_path, data_dir, resolve_video_worker_config(None)?)
    }

    pub fn in_memory() -> Result<Self, OsError> {
        let db = OsDb::open_in_memory().map_err(OsError::from)?;
        Self::build(
            db,
            PathBuf::from(":memory:"),
            std::env::temp_dir().join(format!("meridian-memory-{}", uuid::Uuid::new_v4())),
            resolve_video_worker_config(None)?,
        )
    }
}

#[cfg(test)]
mod video_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_meridian_data_dir_outside_workspace() {
        let dir = AppState::resolve_data_dir(Some(PathBuf::from("C:\\fallback"))).unwrap();
        assert!(
            dir.ends_with(MERIDIAN_DIR_NAME) || dir == PathBuf::from("C:\\fallback"),
            "unexpected data dir: {}",
            dir.display()
        );
    }

    #[test]
    fn app_state_open_at_initializes_wal_db_tables() {
        let temp_dir = std::env::temp_dir().join(format!("meridian_test_{}", uuid::Uuid::new_v4()));
        let db_path = temp_dir.join(MERIDIAN_DB_FILENAME);

        let state = AppState::open_at(db_path.clone()).expect("AppState::open_at should succeed");
        assert_eq!(state.video_studio.config.data_dir, state.data_dir);
        assert_eq!(
            state.video_studio.execution_mode(),
            studio_video_bridge::ExecutionMode::Native
        );
        assert!(db_path.exists());

        let tables: Vec<String> = state
            .db
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' ORDER BY name ASC",
                )?;
                let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                Ok(out)
            })
            .expect("query sqlite_master");

        for expected in [
            "workspaces",
            "threads",
            "thread_nodes",
            "pool_endpoints",
            "role_routes",
            "telemetry_llm_calls",
            "telemetry_media_jobs",
            "quota_cycles",
            "attention_queue",
        ] {
            assert!(
                tables.iter().any(|t| t == expected),
                "missing table {expected} in {tables:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn resolve_video_worker_config_finds_repo_worker_entry() {
        let cfg = resolve_video_worker_config(None).unwrap();
        assert!(
            Path::new(&cfg.worker_entry).is_file(),
            "expected resolved worker_entry `{}` to exist",
            cfg.worker_entry
        );
        assert!(
            cfg.worker_entry
                .ends_with("workers\\video-node\\src\\index.ts")
                || cfg
                    .worker_entry
                    .ends_with("workers/video-node/src/index.ts")
        );
    }

    #[test]
    fn resource_directory_takes_precedence_over_development_sources() {
        let resources =
            std::env::temp_dir().join(format!("meridian_resources_{}", uuid::Uuid::new_v4()));
        let entry = resources.join(WORKER_ENTRY_REL);
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(&entry, "").unwrap();
        let cfg = resolve_video_worker_config(Some(&resources)).unwrap();
        assert_eq!(Path::new(&cfg.worker_entry), entry);
        assert!(resolve_video_worker_config(Some(Path::new("."))).is_err());
        std::fs::remove_dir_all(resources).unwrap();
    }

    #[test]
    fn pool_router_reloads_durable_ambiguous_breaker_across_reopen() {
        use os_pool::{EndpointKind, EndpointOutcome};

        let temp_dir =
            std::env::temp_dir().join(format!("meridian_reopen_{}", uuid::Uuid::new_v4()));
        let db_path = temp_dir.join(MERIDIAN_DB_FILENAME);

        {
            let state = AppState::open_at(db_path.clone()).expect("open_at #1");
            let ep = PoolEndpoint {
                id: "ep_media_ark".to_string(),
                pool_id: "pool_media".to_string(),
                endpoint_kind: EndpointKind::MediaDriver {
                    driver_id: "ark".to_string(),
                    base_url: None,
                },
                credential_ref: "keychain:ark".to_string(),
                models: vec!["doubao-seedance".to_string()],
                weight: 100,
                max_concurrency: 2,
                enabled: true,
            };
            PoolEndpointStore::upsert_endpoint(&state.db, &ep).expect("persist endpoint");
            assert!(state.pool_router.add_endpoint(ep));
            state.pool_router.record_outcome(
                "ep_media_ark",
                EndpointOutcome::Ambiguous {
                    job_id: "job_restart_1".to_string(),
                    detail: "connection reset".to_string(),
                },
            );
            assert!(state.pool_router.is_job_fail_closed("job_restart_1"));
        }

        {
            let reopened = AppState::open_at(db_path.clone()).expect("open_at #2");
            assert!(
                reopened.pool_router.is_job_fail_closed("job_restart_1"),
                "ambiguous job breaker must survive restart"
            );
            assert!(reopened.pool_router.is_pool_fail_closed("pool_media"));
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}

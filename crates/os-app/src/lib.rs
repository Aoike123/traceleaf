//! Application service facade and composition root for Meridian OS.
//!
//! Host shells (desktop Tauri, future headless daemon/HTTP server) depend only on
//! `MeridianApp` and typed DTOs/errors here without duplicating runtime wiring or SQLite queries.

mod assets_service;
mod browser_service;
mod catalog_service;
mod cleanup_service;
mod delegation;
pub mod dto;
pub mod error;
mod governance;
mod guardrails_service;
mod leases;
mod methods_service;
mod tool_service;
mod turn_service;

use std::{path::PathBuf, sync::Arc};

use os_core::{
    CredentialVault,
    time::now_ms,
    vault::{FileCredentialVault, MemoryCredentialVault},
};
use os_db::{DbConfig, OsDb};
use os_governance::{SqliteAttentionQueue, SqliteLeaseManager};
use os_pool::{CodexAccountRegistry, ManagedPoolRouter};
use os_runtime::{
    AgentRuntimeImpl, RuntimeConfig,
    cli_orchestrator::{CliLauncher, CliOrchestrator, ProcessCliLauncher},
    native_loop::{ByteEstimator, NativeLoopDriver},
    wire::{ReqwestWireTransport, WireTransport},
};
use os_scheduler::SqliteScheduler;
use os_studio_sdk::{StudioPlugin, StudioRegistry};
use os_telemetry::{MediaJobTelemetry, SqliteTelemetryStore};
use studio_code::{
    CodeStudio,
    git::GitRunner,
    worktree::{WorktreeConfig, default_worktree_root},
};
use studio_video_bridge::{
    RenderJobRecord, RenderJobStatus, RenderRunner, VideoStudioBridge, VideoWorkerConfig,
};

use crate::{
    catalog_service::{ensure_workspace_non_overlapping, load_pool_endpoints},
    delegation::{AppDelegationResolver, AppTelemetry, CodeAttention, cli_accounts},
    error::AppError,
    leases::StudioLeases,
};

pub use browser_service::{BrowserDriver, BrowserNavigationOutput, HostChromiumBrowserDriver};
pub use error::AppError as Error;

/// Optional host overrides for wiring custom transports, render runners, CLI launchers, or vaults.
#[derive(Default)]
pub struct AppOptions {
    pub app_version: Option<String>,
    pub data_dir: Option<PathBuf>,
    pub worktree_root: Option<PathBuf>,
    pub vault: Option<Arc<dyn CredentialVault>>,
    pub transport: Option<Arc<dyn WireTransport>>,
    pub render_runner: Option<Arc<dyn RenderRunner>>,
    pub cli_launcher: Option<Arc<dyn CliLauncher>>,
    pub browser_driver: Option<Arc<dyn BrowserDriver>>,
    /// Additional plugins registered after the built-in studios.
    pub extra_studios: Vec<Arc<dyn StudioPlugin>>,
}

/// Core Meridian application state shared across UI/RPC hosts.
#[derive(Clone)]
pub struct MeridianApp {
    pub(crate) app_version: String,
    pub(crate) db_path: String,
    pub(crate) db: OsDb,
    pub(crate) data_dir: PathBuf,
    pub(crate) vault: Arc<dyn CredentialVault>,
    pub(crate) pool_router: Arc<ManagedPoolRouter>,
    pub(crate) accounts: Arc<CodexAccountRegistry>,
    pub(crate) endpoint_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) pending_telemetry: Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    pub(crate) attention_queue: Arc<SqliteAttentionQueue>,
    pub(crate) scheduler: SqliteScheduler,
    pub(crate) studio_leases: Arc<StudioLeases>,
    pub(crate) studios: Arc<StudioRegistry>,
    pub(crate) video_studio: Arc<VideoStudioBridge>,
    pub(crate) code_studio: Arc<CodeStudio>,
    pub(crate) browser_driver: Arc<dyn BrowserDriver>,
    pub(crate) runtime: AgentRuntimeImpl,
}

impl MeridianApp {
    pub fn open_at(
        db_path: PathBuf,
        video_config: VideoWorkerConfig,
        options: AppOptions,
    ) -> Result<Self, AppError> {
        let db_path_display = db_path.to_string_lossy().into_owned();
        let db = OsDb::open(&DbConfig::file(db_path))?;
        let data_dir = options
            .data_dir
            .clone()
            .unwrap_or_else(|| video_config.data_dir.clone());
        let worktree_root = options
            .worktree_root
            .clone()
            .unwrap_or_else(default_worktree_root);
        if os_core::path_guard::has_tilde_prefix(&data_dir) {
            return Err(AppError::InvalidArgument(
                "data_dir cannot use unexpanded `~`".into(),
            ));
        }
        if os_core::path_guard::has_tilde_prefix(&worktree_root) {
            return Err(AppError::InvalidArgument(
                "worktree_root cannot use unexpanded `~`".into(),
            ));
        }
        let endpoints = load_pool_endpoints(&db, &data_dir)?;
        let workspace_roots: Vec<String> = db.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT root_path FROM workspaces")?;
            Ok(stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?)
        })?;
        for root in &workspace_roots {
            ensure_workspace_non_overlapping(
                std::path::Path::new(root),
                &data_dir,
                &worktree_root,
                &endpoints,
            )?;
        }
        let vault = options
            .vault
            .clone()
            .unwrap_or_else(|| Arc::new(FileCredentialVault::new(data_dir.join("vault"))));
        Self::build(db_path_display, db, data_dir, video_config, vault, options)
    }

    pub fn in_memory() -> Result<Self, AppError> {
        Self::in_memory_with_options(VideoWorkerConfig::default(), AppOptions::default())
    }

    pub fn in_memory_with_options(
        mut video_config: VideoWorkerConfig,
        options: AppOptions,
    ) -> Result<Self, AppError> {
        let db = OsDb::open_in_memory()?;
        let data_dir = options
            .data_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("meridian-test"));
        video_config.data_dir = data_dir.clone();
        let vault = options
            .vault
            .clone()
            .unwrap_or_else(|| Arc::new(MemoryCredentialVault::new()));
        Self::build(
            ":memory:".into(),
            db,
            data_dir,
            video_config,
            vault,
            options,
        )
    }

    fn build(
        db_path: String,
        db: OsDb,
        data_dir: PathBuf,
        mut video_config: VideoWorkerConfig,
        vault: Arc<dyn CredentialVault>,
        options: AppOptions,
    ) -> Result<Self, AppError> {
        video_config.data_dir = data_dir.clone();
        let app_version = options
            .app_version
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

        let endpoints = load_pool_endpoints(&db, &data_dir)?;
        let pool_router = Arc::new(ManagedPoolRouter::with_vault(
            endpoints.clone(),
            vault.clone(),
        ));
        pool_router.attach_db(db.clone())?;
        let accounts = cli_accounts(&endpoints, &data_dir);

        let attention_queue = Arc::new(SqliteAttentionQueue::new(db.clone()));
        let scheduler = SqliteScheduler::new(db.clone());
        let sqlite_leases = Arc::new(SqliteLeaseManager::new(db.clone()));

        let telemetry_store = SqliteTelemetryStore::new(db.clone());
        let recorder_store = telemetry_store.clone();
        let pending_telemetry: Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder_pending = pending_telemetry.clone();
        let recorder = Arc::new(move |record: RenderJobRecord| {
            let status = match record.status {
                RenderJobStatus::Completed => "completed",
                RenderJobStatus::Failed => "failed",
                RenderJobStatus::Cancelled => "cancelled",
                RenderJobStatus::Queued | RenderJobStatus::Running => return,
            };
            let duration_ms = match (record.started_at_ms, record.finished_at_ms) {
                (Some(s), Some(e)) => Some(u64::try_from((e - s).max(0)).unwrap_or(0)),
                _ => None,
            };
            let telemetry = MediaJobTelemetry {
                job_id: record.job_id,
                workspace_id: record.workspace_id,
                studio_id: "video".into(),
                thread_id: None,
                deliverable_id: record.deliverable_id,
                node_id: None,
                pack: "remotion".into(),
                operation: "export_render".into(),
                pool_id: "local".into(),
                endpoint_id: "remotion-local".into(),
                driver_id: "remotion".into(),
                model: None,
                status: status.into(),
                duration_ms,
                cost_usd: None,
                output_rel_path: Some(record.output_rel_path),
                created_at_ms: record.created_at_ms,
                finished_at_ms: Some(record.finished_at_ms.unwrap_or_else(now_ms)),
            };
            let store = recorder_store.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let join = handle.spawn_blocking(move || {
                    if let Err(err) = store.record_media_job_sync(&telemetry) {
                        eprintln!("Recording media job telemetry failed: {err}");
                    }
                });
                if let Ok(mut pending) = recorder_pending.lock() {
                    pending.retain(|h| !h.is_finished());
                    pending.push(join);
                }
            } else if let Err(err) = store.record_media_job_sync(&telemetry) {
                eprintln!("Recording media job telemetry failed: {err}");
            }
        });

        let video_bridge = match options.render_runner {
            Some(runner) => VideoStudioBridge::with_runner(video_config, runner),
            None => VideoStudioBridge::new(video_config),
        }
        .with_media_job_recorder(recorder);
        let video_studio = Arc::new(video_bridge);

        let worktree_root = options.worktree_root.unwrap_or_else(default_worktree_root);
        let code_studio = Arc::new(
            CodeStudio::with_config(
                GitRunner::new("git"),
                WorktreeConfig {
                    root: worktree_root,
                    ..WorktreeConfig::default()
                },
            )
            .with_attention(Arc::new(CodeAttention { db: db.clone() })),
        );

        let mut registry = StudioRegistry::new();
        registry.register(video_studio.clone());
        registry.register(code_studio.clone());
        for plugin in options.extra_studios {
            registry.register(plugin);
        }
        let studios = Arc::new(registry);
        let studio_leases = Arc::new(StudioLeases::new(sqlite_leases, studios.clone()));

        let transport: Arc<dyn WireTransport> = match options.transport {
            Some(transport) => transport,
            None => Arc::new(ReqwestWireTransport::new()?),
        };
        let launcher: Arc<dyn CliLauncher> = options
            .cli_launcher
            .unwrap_or_else(|| Arc::new(ProcessCliLauncher));

        let telemetry: Arc<dyn os_telemetry::TelemetryStore> = Arc::new(AppTelemetry {
            store: telemetry_store,
        });
        let native = NativeLoopDriver {
            pool: pool_router.clone(),
            transport,
            telemetry,
            estimator: Arc::new(ByteEstimator {
                context_window: 128_000,
            }),
            max_steps: 12,
        };
        let cli = CliOrchestrator {
            pool: pool_router.clone(),
            launcher,
            leases: studio_leases.clone(),
            accounts: accounts.clone(),
            max_steps: 12,
            max_verify_steer_retries: 2,
        };
        let browser_driver: Arc<dyn BrowserDriver> = options
            .browser_driver
            .unwrap_or_else(|| Arc::new(HostChromiumBrowserDriver::default()));
        let config = RuntimeConfig {
            studios: studios.as_map().clone(),
            delegation_resolver: Some(Arc::new(AppDelegationResolver { db: db.clone() })),
            data_dir: Some(data_dir.clone()),
            ..Default::default()
        };
        let runtime = AgentRuntimeImpl::new(config, native, cli, db.clone());

        Ok(Self {
            app_version,
            db_path,
            db,
            data_dir,
            vault,
            pool_router,
            accounts,
            endpoint_lock: Arc::new(tokio::sync::Mutex::new(())),
            pending_telemetry,
            attention_queue,
            scheduler,
            studio_leases,
            studios,
            video_studio,
            code_studio,
            browser_driver,
            runtime,
        })
    }

    pub fn db(&self) -> &OsDb {
        &self.db
    }

    pub fn db_path(&self) -> &str {
        &self.db_path
    }

    pub fn data_dir(&self) -> &PathBuf {
        &self.data_dir
    }

    pub fn runtime(&self) -> &AgentRuntimeImpl {
        &self.runtime
    }

    pub fn studios(&self) -> &StudioRegistry {
        &self.studios
    }

    pub fn studio(&self, studio_id: &str) -> Option<Arc<dyn StudioPlugin>> {
        self.studios.get(studio_id)
    }

    pub fn video_studio(&self) -> &Arc<VideoStudioBridge> {
        &self.video_studio
    }

    pub fn code_studio(&self) -> &Arc<CodeStudio> {
        &self.code_studio
    }

    pub fn pool_router(&self) -> &Arc<ManagedPoolRouter> {
        &self.pool_router
    }

    pub fn attention_queue(&self) -> &Arc<SqliteAttentionQueue> {
        &self.attention_queue
    }

    pub fn scheduler(&self) -> &SqliteScheduler {
        &self.scheduler
    }

    pub async fn shutdown(&self) -> Vec<(String, os_studio_sdk::StudioError)> {
        self.runtime.shutdown().await;
        let errors = self.studios.shutdown_all().await;
        let pending = self
            .pending_telemetry
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();
        for handle in pending {
            let _ = handle.await;
        }
        errors
    }
}

#[cfg(test)]
mod tests;

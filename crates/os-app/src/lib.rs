//! Application service facade and composition root for Meridian OS.
//!
//! Host shells (desktop Tauri, future headless daemon/HTTP server) depend only on
//! `MeridianApp` and typed DTOs/errors here without duplicating runtime wiring or SQLite queries.

mod assets;
mod browser_service;
mod catalog;
mod cleanup_service;
pub mod config_resolver;
mod delegation;
pub mod dto;
pub mod error;
mod governance;
mod guardrails_service;
mod leases;
mod methods_service;
mod org_service;
mod tool_service;
mod turn_service;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use base64::Engine as _;
use os_core::{
    CredentialVault,
    path_guard::assert_within_root,
    time::now_ms,
    vault::{FileCredentialVault, MemoryCredentialVault},
};
use os_db::{DbConfig, OsDb};
use os_governance::{SqliteAttentionQueue, SqliteLeaseManager};
use os_pool::{CodexAccountRegistry, ManagedPoolRouter, QuotaGuardRegistry};
use os_runtime::{
    AgentRuntimeImpl, DelegationPolicy, ExecutionTrack, RuntimeConfig,
    cli_orchestrator::{
        CliDriverRegistry, CliFrameDriver, CliLauncher, CliOrchestrator, ProcessCliLauncher,
    },
    native_loop::{ByteEstimator, NativeLoopDriver},
    wire::{ReqwestWireTransport, WireFamily, WireProtocolRegistry, WireTransport},
};
use os_scheduler::SqliteScheduler;
use os_studio_sdk::{StudioError, StudioPlugin, StudioRegistry};
use os_telemetry::{MediaJobTelemetry, SqliteTelemetryStore};
use studio_code::{
    CodeStudio,
    git::GitRunner,
    worktree::{WorktreeConfig, default_worktree_root},
};
use studio_video_bridge::{
    RenderJobRecord, RenderJobStatus, RenderRunner, VideoStudioBridge, VideoWorkerConfig,
    VoiceAssetResolver, VoiceAssetSample,
};

use crate::{
    catalog::{ensure_workspace_non_overlapping, load_pool_endpoints, load_pool_endpoints_conn},
    delegation::{AppDelegationResolver, AppTelemetry, CodeAttention, cli_accounts},
    error::AppError,
    leases::StudioLeases,
};

const MAX_BACKGROUND_ERRORS: usize = 64;

pub(crate) fn register_fallback_guard(
    quota_guards: &QuotaGuardRegistry,
    primary_pool_id: &str,
    fallback_pool_ids: &[String],
) {
    let primary = primary_pool_id.trim();
    if let Some(fallback) = fallback_pool_ids
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .find(|fb| !fb.is_empty() && *fb != primary)
    {
        quota_guards.register_if_absent(primary, fallback);
    }
}

pub(crate) fn sync_track_quota_guard(quota_guards: &QuotaGuardRegistry, track: &ExecutionTrack) {
    if let ExecutionTrack::Adaptive { pool_chain, .. } = track {
        quota_guards.sync_pool_chain(pool_chain);
    }
}

fn seed_quota_guards(db: &OsDb, quota_guards: &QuotaGuardRegistry) -> Result<(), AppError> {
    for view in crate::catalog::list_role_routes_sync(db)? {
        register_fallback_guard(
            quota_guards,
            &view.route.primary_pool_id,
            &view.route.fallback_pool_ids,
        );
        if let Some(track) = view.primary_track.as_ref() {
            sync_track_quota_guard(quota_guards, track);
        }
    }
    for row in db.list_combo_hubs()? {
        let hub = crate::org_service::combo_hub_to_record(row)?;
        if let Some(track) = hub.primary_track.as_ref() {
            sync_track_quota_guard(quota_guards, track);
        }
        for slot in &hub.step_assignments {
            register_fallback_guard(quota_guards, &slot.primary_pool_id, &slot.fallback_pool_ids);
        }
    }
    Ok(())
}

/// Structured background error captured from async telemetry or lifecycle tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackgroundError {
    source: String,
    message: String,
    timestamp_ms: i64,
}

impl BackgroundError {
    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn timestamp_ms(&self) -> i64 {
        self.timestamp_ms
    }
}

#[derive(Clone, Default)]
struct BackgroundErrorStore {
    entries: Arc<StdMutex<VecDeque<BackgroundError>>>,
}

impl BackgroundErrorStore {
    fn record(&self, source: &str, message: impl Into<String>) {
        let mut entries = self
            .entries
            .lock()
            .expect("background error store lock poisoned");
        if entries.len() >= MAX_BACKGROUND_ERRORS {
            entries.pop_front();
        }
        entries.push_back(BackgroundError {
            source: source.to_owned(),
            message: message.into(),
            timestamp_ms: now_ms(),
        });
    }

    fn snapshot(&self) -> Vec<BackgroundError> {
        self.entries
            .lock()
            .expect("background error store lock poisoned")
            .iter()
            .cloned()
            .collect()
    }
}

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
    /// Allows loopback (`127.0.0.1` / `localhost` / `::1`) targets when probing endpoints in test harnesses.
    pub allow_local_test_endpoint: bool,
    /// Additional plugins registered after the built-in studios.
    pub extra_studios: Vec<Arc<dyn StudioPlugin>>,
    /// Host-authorized `(studio_id, role_id) -> tool_names` entries for extra studios.
    pub extra_role_tools: HashMap<(String, String), HashSet<String>>,
    /// Additional media drivers registered after the built-in media drivers.
    pub extra_media_drivers: Vec<Arc<dyn studio_video_drivers::MediaDriver>>,
    /// Additional custom LLM wire protocol adapters registered alongside built-ins.
    pub extra_llm_protocols: Vec<(String, WireFamily)>,
    /// Additional custom LLM protocol descriptors exposed in `BootstrapState`.
    pub extra_llm_protocol_descriptors: Vec<os_pool::LlmProtocolDescriptor>,
    /// Additional custom CLI frame drivers registered by `driver_id`.
    pub extra_cli_protocols: Vec<(String, Arc<CliFrameDriver>)>,
    /// Additional custom CLI protocol descriptors exposed in `BootstrapState`.
    pub extra_cli_protocol_descriptors: Vec<os_pool::CliProtocolDescriptor>,
}

pub(crate) fn default_role_tools() -> HashMap<(String, String), HashSet<String>> {
    let mut map = HashMap::new();
    let delegation = DelegationPolicy::default();

    let code_read: HashSet<String> = ["code_read", "code_diff"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let code_all: HashSet<String> = studio_code::tools::TOOL_NAMES
        .into_iter()
        .map(str::to_owned)
        .collect();
    let code_writer: HashSet<String> = ["code_read", "code_diff", "code_write", "code_edit"]
        .into_iter()
        .map(str::to_owned)
        .collect();

    let video_read: HashSet<String> = [
        "vw_drivers_list",
        "vw_workspace_scan",
        "vw_list_dir",
        "vw_canvas_read",
        "vw_legacy_scan",
        "vw_export_status",
        "vw_node_read",
        "vw_scan_legacy_library",
        "vw_probe_qa_metrics",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let video_all: HashSet<String> = studio_video_bridge::tools::TOOL_NAMES
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut video_writer = video_read.clone();
    video_writer.extend(
        [
            "vw_node_write",
            "vw_voice_update",
            "vw_composition_write",
            "vw_file_ops",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    let mut video_voice_actor = video_read.clone();
    video_voice_actor.extend(
        ["vw_voice_update", "vw_synthesize_voice"]
            .into_iter()
            .map(str::to_owned),
    );

    let read_only_roles = [
        "researcher",
        "reviewer",
        "code_reviewer",
        "auditor",
        "qa",
        "qa_auditor",
    ];
    for role in read_only_roles {
        map.insert(("code".to_owned(), role.to_owned()), code_read.clone());
        map.insert(("video".to_owned(), role.to_owned()), video_read.clone());
    }

    for role in [
        "coder",
        "director",
        "rust_architect",
        "dept_head",
        "lead",
        "orchestrator",
    ] {
        let mut tools = code_all.clone();
        if delegation.role_allowed(role) {
            tools.insert("os_delegate".to_owned());
        }
        map.insert(("code".to_owned(), role.to_owned()), tools);
    }
    map.insert(("code".to_owned(), "writer".to_owned()), code_writer);

    for role in [
        "director",
        "video_director",
        "media_producer",
        "dept_head",
        "lead",
        "orchestrator",
    ] {
        let mut tools = video_all.clone();
        if delegation.role_allowed(role) {
            tools.insert("os_delegate".to_owned());
        }
        map.insert(("video".to_owned(), role.to_owned()), tools);
    }
    map.insert(("video".to_owned(), "writer".to_owned()), video_writer);
    if delegation.role_allowed("voice_actor") {
        video_voice_actor.insert("os_delegate".to_owned());
    }
    map.insert(
        ("video".to_owned(), "voice_actor".to_owned()),
        video_voice_actor,
    );

    map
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
    pub(crate) quota_guards: Arc<QuotaGuardRegistry>,
    pub(crate) accounts: Arc<CodexAccountRegistry>,
    pub(crate) endpoint_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) allow_local_test_endpoint: bool,
    pub(crate) pending_telemetry: Arc<StdMutex<Vec<tokio::task::JoinHandle<()>>>>,
    background_errors: BackgroundErrorStore,
    pub(crate) attention_queue: Arc<SqliteAttentionQueue>,
    pub(crate) scheduler: SqliteScheduler,
    pub(crate) studio_leases: Arc<StudioLeases>,
    pub(crate) studios: Arc<StudioRegistry>,
    pub(crate) role_tools: HashMap<(String, String), HashSet<String>>,
    pub(crate) media_drivers: Arc<studio_video_drivers::MediaDriverRegistry>,
    pub(crate) llm_protocol_registry: os_pool::LlmProtocolRegistry,
    pub(crate) cli_protocol_registry: os_pool::CliProtocolRegistry,
    pub(crate) thread_config_locks: Arc<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    pub(crate) video_studio: Arc<VideoStudioBridge>,
    pub(crate) code_studio: Arc<CodeStudio>,
    pub(crate) browser_driver: Arc<dyn BrowserDriver>,
    pub(crate) runtime: AgentRuntimeImpl,
    #[cfg(test)]
    pub(crate) post_commit_pause: Arc<StdMutex<Option<TestPauseGate>>>,
    #[cfg(test)]
    pub(crate) pre_create_thread_pause: Arc<StdMutex<Option<TestPauseGate>>>,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestPauseGate {
    entered_tx: Arc<tokio::sync::watch::Sender<bool>>,
    release_rx: tokio::sync::watch::Receiver<bool>,
}

#[cfg(test)]
impl TestPauseGate {
    pub(crate) fn pair() -> (Self, TestPauseController) {
        let (entered_tx, entered_rx) = tokio::sync::watch::channel(false);
        let (release_tx, release_rx) = tokio::sync::watch::channel(false);
        (
            Self {
                entered_tx: Arc::new(entered_tx),
                release_rx,
            },
            TestPauseController {
                entered_rx,
                release_tx: Arc::new(release_tx),
            },
        )
    }

    pub(crate) async fn pause(&self) {
        let _ = self.entered_tx.send(true);
        let mut rx = self.release_rx.clone();
        let _ = rx.wait_for(|released| *released).await;
    }
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestPauseController {
    entered_rx: tokio::sync::watch::Receiver<bool>,
    release_tx: Arc<tokio::sync::watch::Sender<bool>>,
}

#[cfg(test)]
impl TestPauseController {
    pub(crate) async fn wait_entered(&mut self) {
        let _ = self.entered_rx.wait_for(|entered| *entered).await;
    }

    pub(crate) fn release(&self) {
        let _ = self.release_tx.send(true);
    }
}

impl MeridianApp {
    pub fn open_at(
        db_path: PathBuf,
        video_config: VideoWorkerConfig,
        options: AppOptions,
    ) -> Result<Self, AppError> {
        let db_path_display = db_path.to_string_lossy().into_owned();
        let data_dir = options
            .data_dir
            .clone()
            .unwrap_or_else(|| video_config.data_dir.clone());
        let worktree_root = options
            .worktree_root
            .clone()
            .unwrap_or_else(default_worktree_root);
        if os_core::path_guard::has_tilde_prefix(&db_path) {
            return Err(AppError::InvalidArgument(
                "db_path cannot use unexpanded `~`".into(),
            ));
        }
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
        Self::validate_startup_paths(&db_path, &data_dir, &worktree_root)?;

        // Read-only preflight on preexisting DBs before OsDb::open creates dirs/WAL or migrates.
        if let Some(ro_conn) = OsDb::open_read_only_existing(&db_path)? {
            let ignore_missing_table = |err: &os_db::rusqlite::Error| {
                !matches!(
                    err,
                    os_db::rusqlite::Error::SqliteFailure(_, Some(msg))
                        if msg.contains("no such table")
                )
            };
            let endpoints = match load_pool_endpoints_conn(&ro_conn, &data_dir) {
                Ok(eps) => eps,
                Err(AppError::Database(ref msg)) if msg.contains("no such table") => Vec::new(),
                Err(other) => return Err(other),
            };
            let workspace_roots: Vec<String> =
                match ro_conn.prepare("SELECT root_path FROM workspaces") {
                    Ok(mut stmt) => stmt
                        .query_map([], |r| r.get::<_, String>(0))?
                        .collect::<Result<Vec<_>, _>>()?,
                    Err(err) if !ignore_missing_table(&err) => Vec::new(),
                    Err(err) => return Err(AppError::from(err)),
                };
            for root in &workspace_roots {
                ensure_workspace_non_overlapping(
                    std::path::Path::new(root),
                    &data_dir,
                    &worktree_root,
                    &endpoints,
                )?;
            }
        }

        let db = OsDb::open(&DbConfig::file(db_path))?;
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
        let app = Self::build(db_path_display, db, data_dir, video_config, vault, options)?;
        app.run_startup_cleanup_sweep();
        Ok(app)
    }

    fn run_startup_cleanup_sweep(&self) {
        let has_pending = match self.db.with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM cleanup_jobs WHERE status IN ('pending', 'failed')",
                [],
                |r| r.get(0),
            )?;
            Ok(count > 0)
        }) {
            Ok(pending) => pending,
            Err(err) => {
                self.record_background_error(
                    "startup_cleanup",
                    format!("query pending cleanup_jobs failed: {err}"),
                );
                return;
            }
        };
        if !has_pending {
            return;
        }

        let app_clone = self.clone();
        let sweep_res = std::thread::Builder::new()
            .name("meridian-startup-cleanup".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| {
                        AppError::Runtime(format!("startup cleanup runtime failed: {e}"))
                    })?;
                rt.block_on(app_clone.sweep_pending_cleanup_jobs())
            })
            .map_err(|e| AppError::Runtime(format!("spawn startup cleanup thread failed: {e}")));

        match sweep_res {
            Ok(handle) => match handle.join() {
                Ok(Ok((_failed_ids, errors))) => {
                    for err in errors {
                        self.record_background_error("startup_cleanup", err);
                    }
                }
                Ok(Err(err)) => {
                    self.record_background_error(
                        "startup_cleanup",
                        format!("startup cleanup sweep failed: {err}"),
                    );
                }
                Err(_) => {
                    self.record_background_error(
                        "startup_cleanup",
                        "startup cleanup thread panicked",
                    );
                }
            },
            Err(err) => {
                self.record_background_error("startup_cleanup", err.to_string());
            }
        }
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
        let quota_guards = Arc::new(QuotaGuardRegistry::new());
        seed_quota_guards(&db, &quota_guards)?;
        let (accounts, account_errors) = cli_accounts(&endpoints, &data_dir);
        let background_errors = BackgroundErrorStore::default();
        for err in account_errors {
            background_errors.record("cli_account_import", err);
        }

        let attention_queue = Arc::new(SqliteAttentionQueue::new(db.clone()));
        let scheduler = SqliteScheduler::new(db.clone());
        let sqlite_leases = Arc::new(SqliteLeaseManager::new(db.clone()));

        let telemetry_store = SqliteTelemetryStore::new(db.clone());
        let recorder_store = telemetry_store.clone();
        let pending_telemetry: Arc<StdMutex<Vec<tokio::task::JoinHandle<()>>>> =
            Arc::new(StdMutex::new(Vec::new()));
        let recorder_pending = pending_telemetry.clone();
        let recorder_errors = background_errors.clone();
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
            let errors = recorder_errors.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let join = handle.spawn_blocking(move || {
                    if let Err(err) = store.record_media_job_sync(&telemetry) {
                        errors.record("media_job_telemetry", err.to_string());
                    }
                });
                let mut pending = recorder_pending
                    .lock()
                    .expect("pending telemetry lock poisoned");
                pending.retain(|h| !h.is_finished());
                pending.push(join);
            } else if let Err(err) = store.record_media_job_sync(&telemetry) {
                errors.record("media_job_telemetry", err.to_string());
            }
        });

        let telemetry: Arc<dyn os_telemetry::TelemetryStore> = Arc::new(AppTelemetry {
            store: telemetry_store,
        });
        let voice_resolver: Arc<dyn VoiceAssetResolver> = Arc::new(AppVoiceAssetResolver {
            db: db.clone(),
            data_dir: data_dir.clone(),
        });
        let mut media_registry = studio_video_drivers::MediaDriverRegistry::with_builtins();
        for driver in options.extra_media_drivers {
            media_registry
                .try_register(driver)
                .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        }
        let media_drivers = Arc::new(media_registry);

        let video_bridge = match options.render_runner {
            Some(runner) => VideoStudioBridge::with_runner(video_config, runner),
            None => VideoStudioBridge::new(video_config),
        }
        .with_media_job_recorder(recorder)
        .with_pool_router(pool_router.clone())
        .with_telemetry_store(telemetry.clone())
        .with_voice_resolver(voice_resolver)
        .with_driver_registry(media_drivers.clone())
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: options.allow_local_test_endpoint,
            ..Default::default()
        });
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
        let thread_config_locks = Arc::new(StdMutex::new(HashMap::new()));
        let studio_leases = Arc::new(StudioLeases::new(sqlite_leases, studios.clone()));

        let transport: Arc<dyn WireTransport> = match options.transport {
            Some(transport) => transport,
            None => Arc::new(ReqwestWireTransport::new()?),
        };
        let launcher: Arc<dyn CliLauncher> = options
            .cli_launcher
            .unwrap_or_else(|| Arc::new(ProcessCliLauncher));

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
        let allow_local_test_endpoint = options.allow_local_test_endpoint;
        let mut role_tools = default_role_tools();
        for (key, tools) in options.extra_role_tools {
            role_tools.entry(key).or_default().extend(tools);
        }
        let mut wire_protocols = WireProtocolRegistry::new();
        let mut llm_protocol_registry = os_pool::LlmProtocolRegistry::with_builtins();
        for desc in options.extra_llm_protocol_descriptors {
            llm_protocol_registry
                .try_register(desc)
                .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        }
        for (name, family) in options.extra_llm_protocols {
            wire_protocols.register(name.clone(), family);
            let trimmed = name.trim();
            if !trimmed.is_empty() && !llm_protocol_registry.contains(trimmed) {
                let wire_family = match family {
                    WireFamily::OpenaiCompletions => "openai_completions",
                    WireFamily::OpenaiResponses => "openai_responses",
                    WireFamily::AnthropicMessages => "anthropic_messages",
                    WireFamily::GoogleGenerativeAi => "google_generative_ai",
                };
                llm_protocol_registry
                    .try_register(os_pool::LlmProtocolDescriptor {
                        id: trimmed.to_owned(),
                        display_name: trimmed.to_owned(),
                        wire_family: wire_family.to_owned(),
                        supports_responses: family == WireFamily::OpenaiResponses,
                        is_builtin: false,
                    })
                    .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
            }
        }
        let mut cli_drivers = CliDriverRegistry::default();
        for (driver_id, frame_driver) in options.extra_cli_protocols {
            cli_drivers.register_for_driver_id(driver_id, frame_driver);
        }
        let mut cli_protocol_registry = os_pool::CliProtocolRegistry::with_builtins();
        for desc in options.extra_cli_protocol_descriptors {
            cli_protocol_registry
                .try_register(desc)
                .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        }
        let config = RuntimeConfig {
            studios: studios.as_map().clone(),
            cli_drivers,
            role_tools: role_tools.clone(),
            delegation_resolver: Some(Arc::new(AppDelegationResolver {
                db: db.clone(),
                pool_router: pool_router.clone(),
                quota_guards: quota_guards.clone(),
            })),
            quota_guards: Some(quota_guards.clone()),
            data_dir: Some(data_dir.clone()),
            ..Default::default()
        };
        let runtime = AgentRuntimeImpl::new(config, native, cli, db.clone())
            .with_wire_protocols(wire_protocols);

        Ok(Self {
            app_version,
            db_path,
            db,
            data_dir,
            vault,
            pool_router,
            quota_guards,
            accounts,
            endpoint_lock: Arc::new(tokio::sync::Mutex::new(())),
            allow_local_test_endpoint,
            pending_telemetry,
            background_errors,
            attention_queue,
            scheduler,
            studio_leases,
            studios,
            role_tools,
            media_drivers,
            llm_protocol_registry,
            cli_protocol_registry,
            thread_config_locks,
            video_studio,
            code_studio,
            browser_driver,
            runtime,
            #[cfg(test)]
            post_commit_pause: Arc::new(StdMutex::new(None)),
            #[cfg(test)]
            pre_create_thread_pause: Arc::new(StdMutex::new(None)),
        })
    }

    pub fn db(&self) -> &OsDb {
        &self.db
    }

    pub fn db_path(&self) -> &str {
        &self.db_path
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn runtime(&self) -> &AgentRuntimeImpl {
        &self.runtime
    }

    pub fn studios(&self) -> &StudioRegistry {
        &self.studios
    }

    pub fn media_drivers(&self) -> &studio_video_drivers::MediaDriverRegistry {
        &self.media_drivers
    }

    pub(crate) async fn lock_thread_config(
        &self,
        thread_id: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut map = self
                .thread_config_locks
                .lock()
                .expect("thread_config_locks poisoned");
            map.entry(thread_id.to_owned())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        lock.lock_owned().await
    }

    #[cfg(test)]
    pub(crate) async fn maybe_pause_after_commit(&self) {
        let gate = self
            .post_commit_pause
            .lock()
            .expect("post_commit_pause poisoned")
            .take();
        if let Some(gate) = gate {
            gate.pause().await;
        }
    }

    #[cfg(test)]
    pub(crate) async fn maybe_pause_before_create_thread(&self) {
        let gate = self
            .pre_create_thread_pause
            .lock()
            .expect("pre_create_thread_pause poisoned")
            .take();
        if let Some(gate) = gate {
            gate.pause().await;
        }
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

    pub fn quota_guards(&self) -> &Arc<QuotaGuardRegistry> {
        &self.quota_guards
    }

    pub fn attention_queue(&self) -> &Arc<SqliteAttentionQueue> {
        &self.attention_queue
    }

    pub fn scheduler(&self) -> &SqliteScheduler {
        &self.scheduler
    }

    pub fn record_background_error(&self, source: &str, message: impl Into<String>) {
        self.background_errors.record(source, message);
    }

    pub fn background_errors(&self) -> Vec<BackgroundError> {
        self.background_errors.snapshot()
    }

    pub async fn shutdown(&self) -> Vec<(String, os_studio_sdk::StudioError)> {
        const APP_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(6);
        self.shutdown_with_timeout(APP_SHUTDOWN_TIMEOUT).await
    }

    pub async fn shutdown_with_timeout(
        &self,
        total_timeout: Duration,
    ) -> Vec<(String, os_studio_sdk::StudioError)> {
        // Enforce a single bounded remaining deadline across runtime, studio plugins, and telemetry.
        let deadline = tokio::time::Instant::now() + total_timeout;
        let rem_rt = deadline.saturating_duration_since(tokio::time::Instant::now());
        self.runtime.shutdown_with_timeout(rem_rt).await;

        let rem_studios = deadline.saturating_duration_since(tokio::time::Instant::now());
        let studios = self.studios.clone();
        let mut studio_task =
            tokio::spawn(async move { studios.shutdown_all_with_timeout(rem_studios).await });
        let outer_grace = rem_studios.saturating_add(Duration::from_millis(250));
        let errors = match tokio::time::timeout(outer_grace, &mut studio_task).await {
            Ok(Ok(report)) => {
                for (plugin_id, err) in &report.errors {
                    self.record_background_error("studio_shutdown", format!("{plugin_id}: {err}"));
                }
                let mut errors = report.errors;
                for plugin_id in &report.timed_out_plugins {
                    let msg = format!("studio `{plugin_id}` shutdown timed out");
                    self.record_background_error("studio_shutdown", msg.clone());
                    errors.push((plugin_id.clone(), os_studio_sdk::StudioError::Message(msg)));
                }
                errors
            }
            Ok(Err(join_err)) => {
                self.record_background_error("studio_shutdown", format!("join failed: {join_err}"));
                Vec::new()
            }
            Err(_) => {
                studio_task.abort();
                self.record_background_error(
                    "studio_shutdown",
                    format!(
                        "studio registry shutdown timed out after {}ms",
                        rem_studios.as_millis()
                    ),
                );
                Vec::new()
            }
        };

        let mut pending = std::mem::take(
            &mut *self
                .pending_telemetry
                .lock()
                .expect("pending telemetry lock poisoned"),
        );
        if !pending.is_empty() {
            let rem_tel = deadline.saturating_duration_since(tokio::time::Instant::now());
            let timed_out = if rem_tel.is_zero() {
                true
            } else {
                let handles = &mut pending;
                tokio::time::timeout(rem_tel, async {
                    for handle in handles.iter_mut() {
                        let _ = handle.await;
                    }
                })
                .await
                .is_err()
            };
            if timed_out {
                for handle in pending {
                    handle.abort();
                }
                self.record_background_error(
                    "telemetry_shutdown",
                    format!(
                        "pending telemetry drain timed out after {}ms",
                        rem_tel.as_millis()
                    ),
                );
            }
        }
        errors
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_extensibility;

struct AppVoiceAssetResolver {
    db: OsDb,
    data_dir: PathBuf,
}

#[async_trait::async_trait]
impl VoiceAssetResolver for AppVoiceAssetResolver {
    async fn resolve_voice_timbre(
        &self,
        voice_timbre_id: &str,
    ) -> Result<VoiceAssetSample, StudioError> {
        let tid = voice_timbre_id.trim().to_string();
        if tid.is_empty() {
            return Err(StudioError::Validation(
                "voice_timbre_id must not be empty".into(),
            ));
        }
        let db = self.db.clone();
        let data_dir = self.data_dir.clone();
        tokio::task::spawn_blocking(move || {
            let row: Option<(Option<String>, String)> = db
                .with_conn(|conn| {
                    use os_db::rusqlite::OptionalExtension;
                    Ok(conn
                        .query_row(
                            "SELECT source_rel_path, metadata_json
                             FROM global_assets
                             WHERE trashed = 0
                               AND (id = ?1
                                 OR json_extract(metadata_json, '$.voice_timbre_id') = ?1
                                 OR json_extract(metadata_json, '$.voiceId') = ?1)
                             LIMIT 1",
                            [&tid],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()?)
                })
                .map_err(|e| StudioError::Message(e.to_string()))?;

            let (source_rel_path, meta_raw) = row.ok_or_else(|| {
                StudioError::Message(format!("voice timbre `{tid}` not found in global_assets"))
            })?;
            let meta: serde_json::Value =
                serde_json::from_str(&meta_raw).unwrap_or(serde_json::Value::Null);
            let transcript = meta
                .get("transcript")
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string);
            let preset_id = meta
                .get("preset_id")
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string);

            if let Some(rel) = source_rel_path.filter(|s| !s.trim().is_empty()) {
                let verified = assert_within_root(&data_dir, rel.trim_start_matches(['/', '\\']))
                    .map_err(|e| StudioError::Validation(e.to_string()))?;
                let data = std::fs::read(&verified).map_err(|e| {
                    StudioError::Message(format!(
                        "failed reading voice sample {}: {e}",
                        verified.display()
                    ))
                })?;
                let mime = match verified.extension().and_then(|e| e.to_str()) {
                    Some("mp3") => "audio/mpeg",
                    Some("ogg") => "audio/ogg",
                    Some("flac") => "audio/flac",
                    _ => "audio/wav",
                }
                .to_string();
                return Ok(VoiceAssetSample {
                    mime,
                    data,
                    transcript,
                    preset_id,
                });
            }

            if let Some(b64) = meta
                .get("sample_base64")
                .and_then(serde_json::Value::as_str)
            {
                let data = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|e| {
                        StudioError::Message(format!("invalid voice sample_base64: {e}"))
                    })?;
                let mime = meta
                    .get("mime")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("audio/wav")
                    .to_string();
                return Ok(VoiceAssetSample {
                    mime,
                    data,
                    transcript,
                    preset_id,
                });
            }

            if let Some(preset) = preset_id {
                return Ok(VoiceAssetSample {
                    mime: "audio/wav".into(),
                    data: Vec::new(),
                    transcript,
                    preset_id: Some(preset),
                });
            }

            Err(StudioError::Message(format!(
                "voice timbre `{tid}` has neither source_rel_path nor sample_base64"
            )))
        })
        .await
        .map_err(|e| StudioError::Message(format!("voice resolver join error: {e}")))?
    }
}

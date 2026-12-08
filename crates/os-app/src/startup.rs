use super::*;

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

        let mut wire_protocols = WireProtocolRegistry::new();
        let mut llm_protocol_registry = os_pool::LlmProtocolRegistry::with_builtins();
        for desc in options.extra_llm_protocol_descriptors {
            llm_protocol_registry
                .try_register(desc)
                .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        }
        for (name, family) in options.extra_llm_protocols {
            let trimmed = name.trim();
            let wire_family = match family {
                WireFamily::OpenaiCompletions => "openai_completions",
                WireFamily::OpenaiResponses => "openai_responses",
                WireFamily::AnthropicMessages => "anthropic_messages",
                WireFamily::GoogleGenerativeAi => "google_generative_ai",
            };
            if let Some(existing) = llm_protocol_registry.get(trimmed) {
                if existing.wire_family != wire_family {
                    return Err(AppError::InvalidArgument(format!(
                        "conflicting wire family for `{trimmed}`"
                    )));
                }
            } else {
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
        for desc in llm_protocol_registry.descriptors() {
            let family = WireFamily::from_wire_family_str(&desc.wire_family).ok_or_else(|| {
                AppError::InvalidArgument(format!("unsupported wire family `{}`", desc.wire_family))
            })?;
            wire_protocols.register(&desc.id, family);
        }
        let mut endpoints = load_pool_endpoints(&db, &data_dir)?;
        for endpoint in &mut endpoints {
            llm_protocol_registry.resolve_endpoint_kind(&mut endpoint.endpoint_kind);
        }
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
        registry.try_register(video_studio.clone())?;
        registry.try_register(code_studio.clone())?;
        for plugin in options.extra_studios {
            registry.try_register(plugin)?;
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
}

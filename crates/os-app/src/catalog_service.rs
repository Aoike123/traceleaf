use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
};

use os_core::{
    path_guard::{
        has_tilde_prefix, paths_overlap, resolve_canonical_or_ancestor, resolve_real_root,
    },
    time::now_ms,
};
use os_db::{
    OsDb, Workspace,
    rusqlite::{Connection, OptionalExtension, params},
};
use os_governance::{RoleRoute, SqliteRoleRouteTable};
use os_pool::{
    CliAuthMode, CliBackend, CliProtocol, EndpointKind, LlmProtocol, PoolEndpoint,
    PoolEndpointStore, RoutingStrategy, builtin_cli_presets,
};
use os_runtime::ExecutionTrack;
use os_telemetry::QuotaCycleSnapshot;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::{
    MeridianApp,
    delegation::sync_cli_account,
    dto::{
        BootstrapState, CliDriverPresetView, PoolEndpointView, RenderJobView, RoleRouteView,
        SessionTelemetry, SetRoleRouteRequest, TelemetryOverview, UpsertPoolEndpointRequest,
        WorkspaceSummary,
    },
    error::AppError,
    turn_service::thread_summary_from_db,
};

fn parse_llm_protocol(raw: &str) -> LlmProtocol {
    match raw {
        "openai_responses" => LlmProtocol::OpenaiResponses,
        "anthropic_messages" => LlmProtocol::AnthropicMessages,
        "google_generative_ai" => LlmProtocol::GoogleGenerativeAi,
        _ => LlmProtocol::OpenaiCompletions,
    }
}

fn parse_cli_backend(raw: &str) -> CliBackend {
    CliBackend::from_driver_id(raw)
}

fn parse_cli_protocol(raw: &str) -> CliProtocol {
    match raw {
        "codex_app_server" => CliProtocol::CodexAppServer,
        "dsh_headless_json" => CliProtocol::DshHeadlessJson,
        "dsh_rpc" => CliProtocol::DshRpc,
        _ => CliProtocol::Acp,
    }
}

fn parse_cli_auth_mode(raw: &str) -> CliAuthMode {
    match raw {
        "api_key_isolated" => CliAuthMode::ApiKeyIsolated,
        "host_auth" => CliAuthMode::HostAuth,
        _ => CliAuthMode::IsolatedHome,
    }
}

fn parse_string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn parse_endpoint_kind(
    kind: &str,
    protocol: &str,
    base_url: Option<String>,
    config: &Value,
    data_dir: &Path,
    endpoint_id: &str,
) -> EndpointKind {
    match kind {
        "cli_oauth" => EndpointKind::CliOAuth {
            backend: parse_cli_backend(protocol),
            isolated_home: config
                .get("isolated_home")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    data_dir
                        .join("cli-homes")
                        .join(crate::delegation::safe_endpoint_dir_segment(endpoint_id))
                }),
            account_id: config
                .get("account_id")
                .and_then(Value::as_str)
                .unwrap_or("default")
                .to_string(),
        },
        "cli_driver" => {
            let driver_id = config
                .get("driver_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(protocol)
                .to_string();
            let command = config
                .get("command")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&driver_id)
                .to_string();
            let extra_env = config
                .get("extra_env")
                .and_then(Value::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            EndpointKind::CliDriver {
                driver_id,
                protocol: config
                    .get("protocol")
                    .and_then(Value::as_str)
                    .map(parse_cli_protocol)
                    .unwrap_or(CliProtocol::Acp),
                command,
                args: parse_string_vec(config.get("args")),
                auth_mode: config
                    .get("auth_mode")
                    .and_then(Value::as_str)
                    .map(parse_cli_auth_mode)
                    .unwrap_or(CliAuthMode::IsolatedHome),
                isolated_home: config
                    .get("isolated_home")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from),
                account_id: config
                    .get("account_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                api_key_env: config
                    .get("api_key_env")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                base_url: config
                    .get("base_url")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .or(base_url),
                api_protocol: config
                    .get("api_protocol")
                    .and_then(Value::as_str)
                    .map(parse_llm_protocol),
                extra_env,
                sandbox_args: parse_string_vec(config.get("sandbox_args")),
            }
        }
        "media_driver" => EndpointKind::MediaDriver {
            driver_id: config
                .get("driver_id")
                .and_then(Value::as_str)
                .unwrap_or(protocol)
                .to_string(),
            base_url,
        },
        _ => EndpointKind::LlmApi {
            protocol: parse_llm_protocol(protocol),
            base_url: base_url.unwrap_or_default(),
        },
    }
}

pub(crate) fn load_pool_endpoints(
    db: &OsDb,
    data_dir: &Path,
) -> Result<Vec<PoolEndpoint>, AppError> {
    Ok(load_pool_endpoint_views_sync(db, data_dir)?
        .into_iter()
        .map(|view| view.endpoint)
        .collect())
}

fn load_pool_endpoint_views_sync(
    db: &OsDb,
    data_dir: &Path,
) -> Result<Vec<PoolEndpointView>, os_db::DbError> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, pool_id, kind, protocol, base_url, credential_ref, config_json,
                    weight, max_concurrency, enabled, cooldown_until_ms, cooldown_reason, auth_invalid_at_ms
             FROM pool_endpoints ORDER BY pool_id ASC, weight DESC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let endpoint_id: String = row.get(0)?;
            let kind: String = row.get(2)?;
            let protocol: String = row.get(3)?;
            let base_url: Option<String> = row.get(4)?;
            let config_raw: String = row.get(6)?;
            let config: Value = serde_json::from_str(&config_raw).unwrap_or_else(|_| json!({}));
            let models = parse_string_vec(config.get("models"));
            let weight: i64 = row.get(7)?;
            let max_concurrency: i64 = row.get(8)?;
            let enabled_i: i64 = row.get(9)?;

            Ok(PoolEndpointView {
                endpoint: PoolEndpoint {
                    endpoint_kind: parse_endpoint_kind(
                        &kind,
                        &protocol,
                        base_url,
                        &config,
                        data_dir,
                        &endpoint_id,
                    ),
                    id: endpoint_id,
                    pool_id: row.get(1)?,
                    credential_ref: row.get(5)?,
                    models,
                    weight: weight.max(0) as u32,
                    max_concurrency: max_concurrency.max(1) as u32,
                    enabled: enabled_i != 0,
                },
                cooldown_until_ms: row.get(10)?,
                cooldown_reason: row.get(11)?,
                auth_invalid_at_ms: row.get(12)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

fn row_to_role_route_view(
    row: &os_db::rusqlite::Row<'_>,
) -> os_db::rusqlite::Result<RoleRouteView> {
    let primary_raw: String = row.get("primary_track_json")?;
    let fallback_raw: String = row.get("fallback_chain_json")?;
    let primary_val: Value = serde_json::from_str(&primary_raw).unwrap_or(Value::Null);
    let primary_track: Option<ExecutionTrack> = serde_json::from_value(primary_val.clone()).ok();
    let primary_pool_id = primary_track
        .as_ref()
        .map(|t| match t {
            ExecutionTrack::Native { pool_id, .. }
            | ExecutionTrack::ExternalCli { pool_id, .. } => pool_id.clone(),
        })
        .or_else(|| {
            primary_val
                .get("pool_id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .or_else(|| primary_val.as_str().map(ToString::to_string))
        .unwrap_or_default();
    let fallback_pool_ids: Vec<String> = serde_json::from_str(&fallback_raw).unwrap_or_default();

    Ok(RoleRouteView {
        route: RoleRoute {
            role_id: row.get("role_id")?,
            studio_id: row.get("studio_id")?,
            primary_pool_id,
            fallback_pool_ids,
        },
        primary_track,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

pub(crate) fn list_role_routes_sync(db: &OsDb) -> Result<Vec<RoleRouteView>, os_db::DbError> {
    db.with_conn(|conn| {
        let mut stmt =
            conn.prepare("SELECT * FROM role_routes ORDER BY studio_id ASC, role_id ASC")?;
        let rows = stmt.query_map([], row_to_role_route_view)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

fn ledger_totals(
    conn: &Connection,
    thread_id: Option<&str>,
) -> os_db::rusqlite::Result<(SessionTelemetry, u64)> {
    conn.query_row(
        "SELECT * FROM
            (SELECT COUNT(*), COALESCE(SUM(input_tokens),0), COALESCE(SUM(cache_read_tokens),0),
                    COALESCE(SUM(cache_write_tokens),0), COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(reasoning_tokens),0), COALESCE(SUM(cost_usd),0.0)
             FROM telemetry_llm_calls WHERE ?1 IS NULL OR thread_id=?1)
         CROSS JOIN
            (SELECT COUNT(*), COALESCE(SUM(cost_usd),0.0), COUNT(*) FILTER (WHERE status='ambiguous')
             FROM telemetry_media_jobs WHERE ?1 IS NULL OR thread_id=?1)",
        [thread_id],
        |row| {
            let count = |col| row.get::<_, i64>(col).map(|n| n.max(0) as u64);
            let llm_cost = row.get(6)?;
            let media_cost = row.get(8)?;
            Ok((
                SessionTelemetry {
                    session_llm_call_count: count(0)?,
                    session_media_job_count: count(7)?,
                    session_input_tokens: count(1)?,
                    session_cache_read_tokens: count(2)?,
                    session_cache_write_tokens: count(3)?,
                    session_output_tokens: count(4)?,
                    session_reasoning_tokens: count(5)?,
                    session_llm_cost_usd: llm_cost,
                    session_media_cost_usd: media_cost,
                    session_cost_usd: llm_cost + media_cost,
                },
                count(9)?,
            ))
        },
    )
}

fn telemetry_overview_sync(
    db: &OsDb,
    thread_id: Option<&str>,
) -> Result<TelemetryOverview, os_db::DbError> {
    db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let (company, ambiguous_media_jobs) = ledger_totals(&tx, None)?;
        let session = thread_id
            .map(|id| ledger_totals(&tx, Some(id)).map(|t| t.0))
            .transpose()?;

        let cycles = tx
            .prepare(
                "SELECT id, pool_id, endpoint_id, window_kind, cycle_start_ms, resets_at_ms, ended_at_ms,
                        peak_used_fraction, external_used_fraction, implied_value_usd, frozen
                 FROM quota_cycles ORDER BY resets_at_ms DESC",
            )?
            .query_map([], |row| {
                let frozen_i: i64 = row.get(10)?;
                Ok(QuotaCycleSnapshot {
                    id: row.get(0)?,
                    pool_id: row.get(1)?,
                    endpoint_id: row.get(2)?,
                    window_kind: row.get(3)?,
                    cycle_start_ms: row.get(4)?,
                    resets_at_ms: row.get(5)?,
                    ended_at_ms: row.get(6)?,
                    peak_used_fraction: row.get(7)?,
                    external_used_fraction: row.get(8)?,
                    implied_value_usd: row.get(9)?,
                    frozen: frozen_i != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit()?;

        Ok(TelemetryOverview {
            llm_call_count: company.session_llm_call_count,
            media_job_count: company.session_media_job_count,
            total_input_tokens: company.session_input_tokens,
            total_cache_read_tokens: company.session_cache_read_tokens,
            total_cache_write_tokens: company.session_cache_write_tokens,
            total_output_tokens: company.session_output_tokens,
            total_reasoning_tokens: company.session_reasoning_tokens,
            total_llm_cost_usd: company.session_llm_cost_usd,
            total_media_cost_usd: company.session_media_cost_usd,
            total_cost_usd: company.session_cost_usd,
            ambiguous_media_jobs,
            session_thread_id: thread_id.map(str::to_owned),
            session,
            quota_cycles: cycles,
        })
    })
}

fn detect_cli_binary(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.is_file() {
        return Some(direct.to_string_lossy().into_owned());
    }
    #[cfg(windows)]
    if trimmed == "agy"
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
    {
        let candidate = PathBuf::from(local).join("agy").join("bin").join("agy.exe");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{trimmed}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext.to_string_lossy().into_owned());
                }
            }
        }
    }
    None
}

fn check_non_overlapping(label: &str, a: &Path, b_label: &str, b: &Path) -> Result<(), AppError> {
    let resolved_a = resolve_canonical_or_ancestor(a)?;
    let resolved_b = resolve_canonical_or_ancestor(b)?;
    if paths_overlap(&resolved_a, &resolved_b)? {
        return Err(AppError::InvalidArgument(format!(
            "{label} `{}` cannot overlap {b_label} `{}`",
            a.display(),
            b.display()
        )));
    }
    Ok(())
}

pub(crate) fn ensure_workspace_non_overlapping(
    workspace_root: &Path,
    data_dir: &Path,
    worktree_root: &Path,
    endpoints: &[PoolEndpoint],
) -> Result<(), AppError> {
    check_non_overlapping("workspace root", workspace_root, "data_dir", data_dir)?;
    check_non_overlapping(
        "workspace root",
        workspace_root,
        "worktree_root",
        worktree_root,
    )?;
    for ep in endpoints {
        let home = match &ep.endpoint_kind {
            EndpointKind::CliOAuth { isolated_home, .. } => Some(isolated_home.as_path()),
            EndpointKind::CliDriver {
                isolated_home: Some(isolated_home),
                ..
            } => Some(isolated_home.as_path()),
            _ => None,
        };
        if let Some(home) = home {
            if has_tilde_prefix(home) {
                return Err(AppError::InvalidArgument(format!(
                    "cli isolated_home for endpoint `{}` cannot use unexpanded `~`: {}",
                    ep.id,
                    home.display()
                )));
            }
            check_non_overlapping(
                "workspace root",
                workspace_root,
                &format!("cli isolated_home `{}`", ep.id),
                home,
            )?;
        }
    }
    Ok(())
}

fn validate_cli_home_path(db: &OsDb, home: &Path) -> Result<(), AppError> {
    if home.as_os_str().is_empty() {
        return Err(AppError::InvalidArgument(
            "cli isolated_home must not be empty".into(),
        ));
    }
    if has_tilde_prefix(home) {
        return Err(AppError::InvalidArgument(format!(
            "cli isolated_home cannot use unexpanded `~`: {}",
            home.display()
        )));
    }
    if !home.is_absolute() {
        return Err(AppError::InvalidArgument(format!(
            "cli isolated_home must be an absolute path: {}",
            home.display()
        )));
    }
    if home.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(AppError::InvalidArgument(format!(
            "cli isolated_home cannot contain `..`: {}",
            home.display()
        )));
    }
    let resolved_home = resolve_canonical_or_ancestor(home)?;
    let roots: Vec<String> = db.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT root_path FROM workspaces")?;
        Ok(stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?)
    })?;
    for root in roots {
        let root_path = Path::new(&root);
        let resolved_root = resolve_canonical_or_ancestor(root_path)?;
        if paths_overlap(&resolved_root, &resolved_home)? {
            return Err(AppError::InvalidArgument(format!(
                "cli isolated_home cannot overlap workspace root `{root}`"
            )));
        }
    }
    Ok(())
}

impl WorkspaceSummary {
    /// Revalidate a stored registration before granting filesystem access to it.
    pub fn canonical_root(&self) -> Result<PathBuf, AppError> {
        let stored = Path::new(&self.root_path);
        let root = resolve_real_root(stored)?;
        if root != stored {
            return Err(AppError::InvalidArgument(
                "workspace root is no longer canonical".into(),
            ));
        }
        Ok(root)
    }
}

impl MeridianApp {
    pub async fn get_bootstrap_state(&self) -> Result<BootstrapState, AppError> {
        let db = self.db.clone();
        let (workspaces, threads) = tokio::task::spawn_blocking(move || {
            let workspaces = db.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, studio_id, root_path, display_name, fingerprint, created_at_ms, last_opened_ms
                     FROM workspaces ORDER BY last_opened_ms DESC",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok(WorkspaceSummary {
                        id: row.get(0)?,
                        studio_id: row.get(1)?,
                        root_path: row.get(2)?,
                        display_name: row.get(3)?,
                        fingerprint: row.get(4)?,
                        created_at_ms: row.get(5)?,
                        last_opened_ms: row.get(6)?,
                    })
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })?;
            let threads = db.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, workspace_id, studio_id, parent_thread_id, role_id, title, active_leaf_id,
                            track_json, ext_session_id, isolation_ref, status, archived, created_at_ms, updated_at_ms
                     FROM threads WHERE archived = 0 ORDER BY updated_at_ms DESC",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok(os_db::Thread {
                        id: row.get(0)?,
                        workspace_id: row.get(1)?,
                        studio_id: row.get(2)?,
                        parent_thread_id: row.get(3)?,
                        role_id: row.get(4)?,
                        title: row.get(5)?,
                        active_leaf_id: row.get(6)?,
                        track_json: row.get(7)?,
                        ext_session_id: row.get(8)?,
                        isolation_ref: row.get(9)?,
                        status: row.get(10)?,
                        archived: row.get(11)?,
                        created_at_ms: row.get(12)?,
                        updated_at_ms: row.get(13)?,
                    })
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })?;
            let threads = threads.into_iter().map(thread_summary_from_db).collect::<Result<_, _>>()?;
            Ok::<_, AppError>((workspaces, threads))
        })
        .await
        .map_err(|e| AppError::Runtime(format!("bootstrap query failed: {e}")))??;

        let attention_pending = self.list_attention_queue(Some(false)).await?;
        let pool_endpoints = self.list_pool_endpoints().await?;
        let role_routes = self.list_role_routes().await?;
        let telemetry = self.get_telemetry_overview(None).await?;

        Ok(BootstrapState {
            app_version: self.app_version.clone(),
            db_path: self.db_path.clone(),
            studios: self.studios.manifests(),
            workspaces,
            threads,
            attention_pending_count: attention_pending.len(),
            pool_endpoints,
            role_routes,
            telemetry,
        })
    }

    pub async fn register_workspace(
        &self,
        studio_id: &str,
        root_path: &str,
        display_name: Option<String>,
    ) -> Result<WorkspaceSummary, AppError> {
        let studio_id = studio_id.trim().to_owned();
        if studio_id.is_empty() || root_path.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "studio_id and root_path must not be empty".into(),
            ));
        }
        if self.studios.get(&studio_id).is_none() {
            return Err(AppError::NotFound(format!("unknown studio `{studio_id}`")));
        }

        let raw_root = PathBuf::from(root_path);
        let db = self.db.clone();
        let data_dir = self.data_dir.clone();
        let worktree_root = self.code_studio.supervisor().config().root.clone();
        tokio::task::spawn_blocking(move || {
            let canonical = resolve_real_root(&raw_root)?;
            let endpoints = load_pool_endpoints(&db, &data_dir)?;
            ensure_workspace_non_overlapping(&canonical, &data_dir, &worktree_root, &endpoints)?;
            let canonical_root = canonical.to_string_lossy().into_owned();
            let now = now_ms();

            let existing = db.with_conn(|conn| {
                conn.query_row(
                    "SELECT id, studio_id, root_path, display_name, fingerprint, created_at_ms, last_opened_ms
                     FROM workspaces WHERE root_path = ?1",
                    [&canonical_root],
                    |row| {
                        Ok(Workspace {
                            id: row.get(0)?,
                            studio_id: row.get(1)?,
                            root_path: row.get(2)?,
                            display_name: row.get(3)?,
                            fingerprint: row.get(4)?,
                            created_at_ms: row.get(5)?,
                            last_opened_ms: row.get(6)?,
                        })
                    },
                )
                .optional()
                .map_err(os_db::DbError::from)
            })?;

            if let Some(existing) = existing {
                if existing.studio_id != studio_id {
                    return Err(AppError::Conflict(format!(
                        "workspace root `{canonical_root}` is already registered to studio `{}`",
                        existing.studio_id
                    )));
                }
                db.relink_workspace(&existing.id, &canonical_root, now)?;
                return Ok(WorkspaceSummary {
                    id: existing.id,
                    studio_id: existing.studio_id,
                    root_path: canonical_root,
                    display_name: existing.display_name,
                    fingerprint: existing.fingerprint,
                    created_at_ms: existing.created_at_ms,
                    last_opened_ms: now,
                });
            }

            let resolved_name = display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    canonical
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| canonical_root.clone());

            let ws = Workspace {
                id: os_core::id::next_id("ws"),
                studio_id,
                root_path: canonical_root,
                display_name: resolved_name,
                fingerprint: None,
                created_at_ms: now,
                last_opened_ms: now,
            };
            db.insert_workspace(&ws)?;
            Ok(WorkspaceSummary {
                id: ws.id,
                studio_id: ws.studio_id,
                root_path: ws.root_path,
                display_name: ws.display_name,
                fingerprint: ws.fingerprint,
                created_at_ms: ws.created_at_ms,
                last_opened_ms: ws.last_opened_ms,
            })
        })
        .await
        .map_err(|e| AppError::Runtime(format!("register workspace failed: {e}")))?
    }

    pub async fn list_pool_endpoints(&self) -> Result<Vec<PoolEndpointView>, AppError> {
        let db = self.db.clone();
        let data_dir = self.data_dir.clone();
        tokio::task::spawn_blocking(move || load_pool_endpoint_views_sync(&db, &data_dir))
            .await
            .map_err(|e| AppError::Runtime(format!("list pool endpoints failed: {e}")))?
            .map_err(AppError::from)
    }

    pub fn list_pool_strategies(&self) -> Result<HashMap<String, RoutingStrategy>, AppError> {
        Ok(self.pool_router.list_pool_strategies())
    }

    pub fn set_pool_strategy(
        &self,
        pool_id: &str,
        strategy: RoutingStrategy,
    ) -> Result<HashMap<String, RoutingStrategy>, AppError> {
        self.pool_router.set_pool_strategy(pool_id, strategy)?;
        self.list_pool_strategies()
    }

    pub fn list_cli_driver_presets(&self) -> Vec<CliDriverPresetView> {
        builtin_cli_presets()
            .into_iter()
            .map(|spec| {
                let detected_path = detect_cli_binary(&spec.command);
                CliDriverPresetView {
                    spec,
                    detected_path,
                }
            })
            .collect()
    }

    pub async fn upsert_pool_endpoint(
        &self,
        req: UpsertPoolEndpointRequest,
    ) -> Result<PoolEndpointView, AppError> {
        if req.id.trim().is_empty() || req.pool_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "endpoint id and pool_id must not be empty".to_string(),
            ));
        }
        if let EndpointKind::CliDriver {
            driver_id, command, ..
        } = &req.endpoint_kind
            && (driver_id.trim().is_empty() || command.trim().is_empty())
        {
            return Err(AppError::InvalidArgument(
                "cli_driver requires non-empty driver_id and command".to_string(),
            ));
        }

        if let Some(isolated_home) = match &req.endpoint_kind {
            EndpointKind::CliOAuth { isolated_home, .. } => Some(isolated_home),
            EndpointKind::CliDriver {
                isolated_home: Some(isolated_home),
                ..
            } => Some(isolated_home),
            _ => None,
        } {
            let db_for_check = self.db.clone();
            let home_for_check = isolated_home.clone();
            tokio::task::spawn_blocking(move || {
                validate_cli_home_path(&db_for_check, &home_for_check)
            })
            .await
            .map_err(|e| AppError::Runtime(format!("validate cli home failed: {e}")))??;
        }

        if let Some(secret) = req.secret.as_ref().filter(|s| !s.trim().is_empty())
            && !req.credential_ref.trim().is_empty()
        {
            self.vault
                .set(&req.credential_ref, Zeroizing::new(secret.clone()))
                .await?;
        }

        let endpoint = PoolEndpoint {
            id: req.id.trim().to_string(),
            pool_id: req.pool_id.trim().to_string(),
            endpoint_kind: req.endpoint_kind,
            credential_ref: req.credential_ref,
            models: req.models,
            weight: req.weight.unwrap_or(100).max(1),
            max_concurrency: req.max_concurrency.unwrap_or(2).max(1),
            enabled: req.enabled.unwrap_or(true),
        };
        let _guard = self.endpoint_lock.lock().await;
        let ep_for_db = endpoint.clone();
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || PoolEndpointStore::upsert_endpoint(&db, &ep_for_db))
            .await
            .map_err(|e| AppError::Runtime(format!("upsert endpoint failed: {e}")))?
            .map_err(|e| AppError::Database(e.to_string()))?;

        // Update in-place so existing semaphore permits remain intact.
        self.pool_router.upsert_endpoint(endpoint.clone());
        if endpoint.enabled {
            sync_cli_account(&self.accounts, &endpoint, &self.data_dir);
        }

        let id = endpoint.id;
        self.list_pool_endpoints()
            .await?
            .into_iter()
            .find(|view| view.endpoint.id == id)
            .ok_or_else(|| AppError::NotFound(format!("endpoint `{id}` not found")))
    }

    pub async fn toggle_pool_endpoint(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<PoolEndpointView, AppError> {
        if id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "endpoint id must not be empty".to_string(),
            ));
        }
        let _guard = self.endpoint_lock.lock().await;
        let ep_id = id.to_owned();
        let now = now_ms();
        let changed = self
            .db
            .run(move |conn| {
                Ok(conn.execute(
                    "UPDATE pool_endpoints SET enabled=?1, updated_at_ms=?2 WHERE id=?3",
                    params![if enabled { 1i64 } else { 0i64 }, now, &ep_id],
                )?)
            })
            .await?;
        if changed == 0 {
            return Err(AppError::NotFound(format!("endpoint `{id}` not found")));
        }
        let _ = self.pool_router.set_endpoint_enabled(id, enabled);
        self.list_pool_endpoints()
            .await?
            .into_iter()
            .find(|view| view.endpoint.id == id)
            .ok_or_else(|| AppError::NotFound(format!("endpoint `{id}` not found")))
    }

    pub async fn list_role_routes(&self) -> Result<Vec<RoleRouteView>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || list_role_routes_sync(&db))
            .await
            .map_err(|e| AppError::Runtime(format!("list role routes failed: {e}")))?
            .map_err(AppError::from)
    }

    pub async fn set_role_route(
        &self,
        req: SetRoleRouteRequest,
    ) -> Result<RoleRouteView, AppError> {
        let route = RoleRoute {
            role_id: req.role_id,
            studio_id: req.studio_id,
            primary_pool_id: req.primary_pool_id,
            fallback_pool_ids: req.fallback_pool_ids,
        };
        let track = req
            .primary_track
            .map(serde_json::to_value)
            .transpose()
            .map_err(|err| AppError::InvalidArgument(err.to_string()))?;
        let table = SqliteRoleRouteTable::new(self.db.clone());
        tokio::task::spawn_blocking(move || {
            table.upsert_with_track(&route, track.as_ref())?;
            Ok(table.db().with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT * FROM role_routes WHERE role_id = ?1 AND studio_id = ?2",
                    params![route.role_id, route.studio_id],
                    row_to_role_route_view,
                )?)
            })?)
        })
        .await
        .map_err(|err| AppError::Runtime(format!("set role route failed: {err}")))?
    }

    pub async fn get_telemetry_overview(
        &self,
        thread_id: Option<&str>,
    ) -> Result<TelemetryOverview, AppError> {
        let db = self.db.clone();
        let tid = thread_id.map(str::to_owned);
        tokio::task::spawn_blocking(move || telemetry_overview_sync(&db, tid.as_deref()))
            .await
            .map_err(|e| AppError::Runtime(format!("telemetry query failed: {e}")))?
            .map_err(AppError::from)
    }

    pub async fn cancel_queued_render(&self, id: &str) -> Result<Vec<RenderJobView>, AppError> {
        if id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "render job id must not be empty".into(),
            ));
        }
        let cancelled = self.video_studio.cancel_render(id).await.map_err(|e| {
            let msg = e.to_string();
            if msg.contains("unknown render job") {
                AppError::NotFound(msg)
            } else {
                AppError::Studio(msg)
            }
        })?;
        let status = self.video_studio.queue_status(None).await?;
        let jobs = status
            .jobs
            .unwrap_or_default()
            .into_iter()
            .filter(|job| job.workspace_id == cancelled.workspace_id)
            .map(|job| RenderJobView {
                id: job.job_id,
                project_id: job.deliverable_id.unwrap_or(job.workspace_id),
                state: job.status.as_str().to_owned(),
            })
            .collect();
        Ok(jobs)
    }
}

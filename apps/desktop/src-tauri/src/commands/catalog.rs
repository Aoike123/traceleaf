//! Bootstrap, endpoint and role route queries used by the desktop shell.

use super::{
    AppState, BootstrapState, CommandError, PoolEndpointView, RoleRouteView, SetRoleRouteRequest,
    ThreadSummary, WorkspaceSummary, get_telemetry_overview_impl, list_attention_queue_impl,
    now_ms,
};
use os_governance::RoleRoute;
use os_pool::{
    CliAuthMode, CliBackend, CliDriverSpec, CliProtocol, CodexAccount, EndpointKind, LlmProtocol,
    PoolEndpoint, PoolEndpointStore, builtin_cli_presets,
};
use os_runtime::ExecutionTrack;
use os_studio_sdk::StudioPlugin;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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

fn parse_endpoint_kind(
    kind: &str,
    protocol: &str,
    base_url: Option<String>,
    config: &Value,
) -> EndpointKind {
    match kind {
        "cli_oauth" => EndpointKind::CliOAuth {
            backend: parse_cli_backend(protocol),
            isolated_home: config
                .get("isolated_home")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("~/.meridian/homes/default")),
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
                .unwrap_or_else(BTreeMap::new);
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

pub fn get_bootstrap_state_impl(state: &AppState) -> Result<BootstrapState, CommandError> {
    let workspaces = state.db.with_conn(|conn| {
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
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    })?;

    let threads = state.db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, workspace_id, studio_id, parent_thread_id, role_id, title, active_leaf_id,
                    track_json, ext_session_id, isolation_ref, status, archived, created_at_ms, updated_at_ms
             FROM threads WHERE archived = 0 ORDER BY updated_at_ms DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let track_raw: String = row.get(7)?;
            let track: ExecutionTrack = serde_json::from_str(&track_raw).unwrap_or(ExecutionTrack::Native {
                pool_id: "pool_api_sticky".to_string(),
                model: "gpt-5.4".to_string(),
                reasoning_effort: None,
            });
            let archived_i: i64 = row.get(11)?;
            Ok(ThreadSummary {
                id: row.get(0)?,
                workspace_id: row.get(1)?,
                studio_id: row.get(2)?,
                parent_thread_id: row.get(3)?,
                role_id: row.get(4)?,
                title: row.get(5)?,
                active_leaf_id: row.get(6)?,
                track,
                ext_session_id: row.get(8)?,
                isolation_ref: row.get(9)?,
                status: row.get(10)?,
                archived: archived_i != 0,
                created_at_ms: row.get(12)?,
                updated_at_ms: row.get(13)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    })?;

    let attention_pending = list_attention_queue_impl(state, Some(false))?;
    let pool_endpoints = list_pool_endpoints_impl(state)?;
    let role_routes = list_role_routes_impl(state)?;
    let telemetry = get_telemetry_overview_impl(state, None)?;

    Ok(BootstrapState {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        db_path: state.db_path.to_string_lossy().into_owned(),
        studios: vec![state.video_studio.manifest(), state.code_studio.manifest()],
        workspaces,
        threads,
        attention_pending_count: attention_pending.len(),
        pool_endpoints,
        role_routes,
        telemetry,
    })
}

pub fn list_pool_endpoints_impl(state: &AppState) -> Result<Vec<PoolEndpointView>, CommandError> {
    state
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, pool_id, kind, protocol, base_url, credential_ref, config_json,
                        weight, max_concurrency, enabled, cooldown_until_ms, cooldown_reason, auth_invalid_at_ms
                 FROM pool_endpoints ORDER BY pool_id ASC, weight DESC, id ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let kind: String = row.get(2)?;
                let protocol: String = row.get(3)?;
                let base_url: Option<String> = row.get(4)?;
                let config_raw: String = row.get(6)?;
                let config: Value = serde_json::from_str(&config_raw).unwrap_or_else(|_| json!({}));
                let models = config
                    .get("models")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let weight: i64 = row.get(7)?;
                let max_concurrency: i64 = row.get(8)?;
                let enabled_i: i64 = row.get(9)?;

                Ok(PoolEndpointView {
                    endpoint: PoolEndpoint {
                        id: row.get(0)?,
                        pool_id: row.get(1)?,
                        endpoint_kind: parse_endpoint_kind(&kind, &protocol, base_url, &config),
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
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .map_err(Into::into)
}

pub fn list_role_routes_impl(state: &AppState) -> Result<Vec<RoleRouteView>, CommandError> {
    state
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT role_id, studio_id, primary_track_json, fallback_chain_json, updated_at_ms
                 FROM role_routes ORDER BY studio_id ASC, role_id ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let primary_raw: String = row.get(2)?;
                let fallback_raw: String = row.get(3)?;
                let primary_val: Value = serde_json::from_str(&primary_raw).unwrap_or(Value::Null);
                let primary_track: Option<ExecutionTrack> =
                    serde_json::from_value(primary_val.clone()).ok();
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

                let fallback_pool_ids: Vec<String> =
                    serde_json::from_str(&fallback_raw).unwrap_or_default();

                Ok(RoleRouteView {
                    route: RoleRoute {
                        role_id: row.get(0)?,
                        studio_id: row.get(1)?,
                        primary_pool_id,
                        fallback_pool_ids,
                    },
                    primary_track,
                    updated_at_ms: row.get(4)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .map_err(Into::into)
}

pub fn set_role_route_impl(
    state: &AppState,
    req: SetRoleRouteRequest,
) -> Result<RoleRouteView, CommandError> {
    if req.role_id.trim().is_empty() || req.studio_id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "role_id and studio_id must not be empty".to_string(),
        ));
    }
    if req.primary_pool_id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "primary_pool_id must not be empty".to_string(),
        ));
    }

    let updated_at = now_ms();
    let primary_track_json = match &req.primary_track {
        Some(track) => serde_json::to_string(track)
            .map_err(|e| CommandError::InvalidArgument(e.to_string()))?,
        None => json!({ "pool_id": req.primary_pool_id }).to_string(),
    };
    let fallback_json = serde_json::to_string(&req.fallback_pool_ids)
        .map_err(|e| CommandError::InvalidArgument(e.to_string()))?;

    state.db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO role_routes (role_id, studio_id, primary_track_json, fallback_chain_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(role_id, studio_id) DO UPDATE SET
               primary_track_json = excluded.primary_track_json,
               fallback_chain_json = excluded.fallback_chain_json,
               updated_at_ms = excluded.updated_at_ms",
            params![
                req.role_id,
                req.studio_id,
                primary_track_json,
                fallback_json,
                updated_at
            ],
        )?;
        Ok(())
    })?;

    Ok(RoleRouteView {
        route: RoleRoute {
            role_id: req.role_id,
            studio_id: req.studio_id,
            primary_pool_id: req.primary_pool_id,
            fallback_pool_ids: req.fallback_pool_ids,
        },
        primary_track: req.primary_track,
        updated_at_ms: updated_at,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CliDriverPresetView {
    #[serde(flatten)]
    pub spec: CliDriverSpec,
    pub detected_path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertPoolEndpointRequest {
    pub id: String,
    pub pool_id: String,
    pub endpoint_kind: EndpointKind,
    #[serde(default)]
    pub credential_ref: String,
    #[serde(default)]
    pub models: Vec<String>,
    pub weight: Option<u32>,
    pub max_concurrency: Option<u32>,
    pub enabled: Option<bool>,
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

pub fn list_cli_driver_presets_impl() -> Vec<CliDriverPresetView> {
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

pub fn upsert_pool_endpoint_impl(
    state: &AppState,
    req: UpsertPoolEndpointRequest,
) -> Result<PoolEndpointView, CommandError> {
    if req.id.trim().is_empty() || req.pool_id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "endpoint id and pool_id must not be empty".to_string(),
        ));
    }
    if let EndpointKind::CliDriver {
        driver_id, command, ..
    } = &req.endpoint_kind
        && (driver_id.trim().is_empty() || command.trim().is_empty())
    {
        return Err(CommandError::InvalidArgument(
            "cli_driver requires non-empty driver_id and command".to_string(),
        ));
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
    PoolEndpointStore::upsert_endpoint(&state.db, &endpoint)
        .map_err(|e| CommandError::Database(e.to_string()))?;

    state.pool_router.remove_endpoint(&endpoint.id);
    state.pool_router.add_endpoint(endpoint.clone());

    if endpoint.enabled {
        match &endpoint.endpoint_kind {
            EndpointKind::CliOAuth {
                isolated_home,
                account_id,
                ..
            } => {
                if !state.runtime_services.accounts.contains(account_id) {
                    let _ = state.runtime_services.accounts.register_account(
                        CodexAccount::new(account_id, isolated_home)
                            .with_credential_ref(&endpoint.credential_ref),
                    );
                }
            }
            EndpointKind::CliDriver {
                auth_mode: CliAuthMode::IsolatedHome,
                isolated_home: Some(isolated_home),
                account_id,
                ..
            } => {
                let acct_id = account_id.as_deref().unwrap_or(&endpoint.id);
                if !state.runtime_services.accounts.contains(acct_id) {
                    let _ = state.runtime_services.accounts.register_account(
                        CodexAccount::new(acct_id, isolated_home)
                            .with_credential_ref(&endpoint.credential_ref),
                    );
                }
            }
            _ => {}
        }
    }

    list_pool_endpoints_impl(state)?
        .into_iter()
        .find(|view| view.endpoint.id == endpoint.id)
        .ok_or_else(|| CommandError::NotFound(format!("endpoint `{}` not found", endpoint.id)))
}

pub fn toggle_pool_endpoint_impl(
    state: &AppState,
    id: &str,
    enabled: bool,
) -> Result<PoolEndpointView, CommandError> {
    if id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "endpoint id must not be empty".to_string(),
        ));
    }
    let changed = state.db.with_conn(|conn| {
        conn.execute(
            "UPDATE pool_endpoints SET enabled=?1, updated_at_ms=?2 WHERE id=?3",
            params![if enabled { 1i64 } else { 0i64 }, now_ms(), id],
        )
        .map_err(Into::into)
    })?;
    if changed == 0 {
        return Err(CommandError::NotFound(format!("endpoint `{id}` not found")));
    }
    state.pool_router.set_endpoint_enabled(id, enabled);
    list_pool_endpoints_impl(state)?
        .into_iter()
        .find(|view| view.endpoint.id == id)
        .ok_or_else(|| CommandError::NotFound(format!("endpoint `{id}` not found")))
}

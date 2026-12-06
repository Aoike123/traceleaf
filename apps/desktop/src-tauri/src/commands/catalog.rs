//! Bootstrap, endpoint and role route queries used by the desktop shell.

use super::{
    AppState, BootstrapState, CommandError, PoolEndpointView, RoleRouteView, SetRoleRouteRequest,
    ThreadSummary, WorkspaceSummary, get_telemetry_overview_impl, list_attention_queue_impl,
    now_ms,
};
use os_governance::RoleRoute;
use os_pool::{CliBackend, EndpointKind, LlmProtocol, PoolEndpoint};
use os_runtime::ExecutionTrack;
use os_studio_sdk::StudioPlugin;
use rusqlite::params;
use serde_json::{Value, json};
use std::path::PathBuf;

fn parse_llm_protocol(raw: &str) -> LlmProtocol {
    match raw {
        "openai_responses" => LlmProtocol::OpenaiResponses,
        "anthropic_messages" => LlmProtocol::AnthropicMessages,
        "google_generative_ai" => LlmProtocol::GoogleGenerativeAi,
        _ => LlmProtocol::OpenaiCompletions,
    }
}

fn parse_cli_backend(raw: &str) -> CliBackend {
    match raw {
        "gemini" => CliBackend::Gemini,
        "dsh" => CliBackend::Dsh,
        _ => CliBackend::Codex,
    }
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

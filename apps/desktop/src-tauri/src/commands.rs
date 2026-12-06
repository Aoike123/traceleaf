use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use os_governance::{AttentionItem, AttentionKind, RoleRoute};
use os_pool::{CliBackend, EndpointKind, LlmProtocol, PoolEndpoint};
use os_runtime::{
    AgentRuntime, CreateThreadSpec, ExecutionTrack, RuntimeEvent, ThreadHandle, TurnInput,
};
use os_studio_sdk::{StudioManifest, StudioPlugin, StudioSessionCtx, ToolCall, ToolResult};
use os_telemetry::QuotaCycleSnapshot;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, State};

use crate::runtime::ThreadSession;
use crate::state::AppState;

pub(crate) mod mcn;
pub(crate) mod playbooks;
pub use mcn::{AccountView, DepartmentDigest, QaReportView, TicketView};
pub use playbooks::{ProfileTier, ResolveRoleRequest, ResolvedBinding, UnifiedMethod};

pub const EVENT_ATTENTION_UPDATED: &str = "os://attention-updated";
pub const EVENT_RUNTIME_EVENT: &str = "os://runtime-event";
pub const EVENT_TELEMETRY_UPDATED: &str = "os://telemetry-updated";

#[derive(Debug, thiserror::Error, Serialize)]
#[serde(tag = "code", content = "message", rename_all = "snake_case")]
pub enum CommandError {
    #[error("database error: {0}")]
    Database(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("studio error: {0}")]
    Studio(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("runtime error: {0}")]
    Runtime(String),
}

impl From<os_db::DbError> for CommandError {
    fn from(value: os_db::DbError) -> Self {
        match value {
            os_db::DbError::Conflict(message) => Self::Conflict(message),
            other => Self::Database(other.to_string()),
        }
    }
}

impl From<rusqlite::Error> for CommandError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Database(value.to_string())
    }
}

impl From<os_core::OsError> for CommandError {
    fn from(value: os_core::OsError) -> Self {
        match value {
            os_core::OsError::Conflict(message) => Self::Conflict(message),
            os_core::OsError::InvalidArgument(message) => Self::InvalidArgument(message),
            os_core::OsError::NotFound(message) => Self::NotFound(message),
            other => Self::Database(other.to_string()),
        }
    }
}

impl From<os_studio_sdk::StudioError> for CommandError {
    fn from(value: os_studio_sdk::StudioError) -> Self {
        Self::Studio(value.to_string())
    }
}

impl From<os_runtime::RuntimeError> for CommandError {
    fn from(value: os_runtime::RuntimeError) -> Self {
        Self::Runtime(value.to_string())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub id: String,
    pub studio_id: String,
    pub root_path: String,
    pub display_name: String,
    pub fingerprint: Option<String>,
    pub created_at_ms: i64,
    pub last_opened_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub id: String,
    pub workspace_id: String,
    pub studio_id: String,
    pub parent_thread_id: Option<String>,
    pub role_id: String,
    pub title: String,
    pub active_leaf_id: Option<String>,
    pub track: ExecutionTrack,
    pub ext_session_id: Option<String>,
    pub isolation_ref: Option<String>,
    pub status: String,
    pub archived: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PoolEndpointView {
    #[serde(flatten)]
    pub endpoint: PoolEndpoint,
    pub cooldown_until_ms: Option<i64>,
    pub cooldown_reason: Option<String>,
    pub auth_invalid_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleRouteView {
    #[serde(flatten)]
    pub route: RoleRoute,
    pub primary_track: Option<ExecutionTrack>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetRoleRouteRequest {
    pub role_id: String,
    pub studio_id: String,
    pub primary_pool_id: String,
    #[serde(default)]
    pub fallback_pool_ids: Vec<String>,
    #[serde(default)]
    pub primary_track: Option<ExecutionTrack>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetryOverview {
    pub llm_call_count: u64,
    pub media_job_count: u64,
    pub total_input_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_cache_write_tokens: u64,
    pub total_output_tokens: u64,
    /// Tracked separately from `total_output_tokens` (never double-counted).
    pub total_reasoning_tokens: u64,
    pub total_llm_cost_usd: f64,
    pub total_media_cost_usd: f64,
    pub total_cost_usd: f64,
    pub ambiguous_media_jobs: u64,
    pub quota_cycles: Vec<QuotaCycleSnapshot>,
    pub session_thread_id: Option<String>,
    #[serde(flatten)]
    pub session: Option<SessionTelemetry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionTelemetry {
    pub session_llm_call_count: u64,
    pub session_media_job_count: u64,
    pub session_input_tokens: u64,
    pub session_cache_read_tokens: u64,
    pub session_cache_write_tokens: u64,
    pub session_output_tokens: u64,
    pub session_reasoning_tokens: u64,
    pub session_llm_cost_usd: f64,
    pub session_media_cost_usd: f64,
    pub session_cost_usd: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BootstrapState {
    pub app_version: String,
    pub db_path: String,
    pub studios: Vec<StudioManifest>,
    pub workspaces: Vec<WorkspaceSummary>,
    pub threads: Vec<ThreadSummary>,
    pub attention_pending_count: usize,
    pub pool_endpoints: Vec<PoolEndpointView>,
    pub role_routes: Vec<RoleRouteView>,
    pub telemetry: TelemetryOverview,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SendTurnResult {
    pub thread_id: String,
    pub turn_id: String,
    pub user_node_id: String,
    pub turn_seq: i64,
    pub event: RuntimeEvent,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn parse_attention_kind(raw: &str) -> AttentionKind {
    match raw {
        "approval" => AttentionKind::Approval,
        "ask_user" => AttentionKind::AskUser,
        "phase_gate" => AttentionKind::PhaseGate,
        "ambiguous_alert" => AttentionKind::AmbiguousAlert,
        "merge_conflict" => AttentionKind::MergeConflict,
        _ => AttentionKind::Approval,
    }
}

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

pub fn list_attention_queue_impl(
    state: &AppState,
    include_resolved: Option<bool>,
) -> Result<Vec<AttentionItem>, CommandError> {
    let include_all = include_resolved.unwrap_or(false);
    state
        .db
        .with_conn(|conn| {
            let sql = if include_all {
                "SELECT id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms
                 FROM attention_queue ORDER BY CASE status WHEN 'pending' THEN 0 ELSE 1 END, priority DESC, created_at_ms ASC"
            } else {
                "SELECT id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms
                 FROM attention_queue WHERE status = 'pending' ORDER BY priority DESC, created_at_ms ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], read_attention_item)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .map_err(Into::into)
}

fn read_attention_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<AttentionItem> {
    let kind: String = row.get("kind")?;
    let payload: String = row.get("payload_json")?;
    Ok(AttentionItem {
        id: row.get("id")?,
        studio_id: row.get("studio_id")?,
        workspace_id: row.get("workspace_id")?,
        thread_id: row.get("thread_id")?,
        kind: parse_attention_kind(&kind),
        priority: row.get("priority")?,
        summary: row.get("summary")?,
        payload_json: serde_json::from_str(&payload).unwrap_or(Value::Null),
        status: row.get("status")?,
        created_at_ms: row.get("created_at_ms")?,
    })
}

pub(crate) fn take_attention_updates(
    db: &os_db::OsDb,
) -> Result<Vec<AttentionItem>, os_db::DbError> {
    db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let items = tx
            .prepare(
                "SELECT a.* FROM desktop_attention_changes d JOIN attention_queue a ON a.id=d.id
             ORDER BY d.rowid",
            )?
            .query_map([], read_attention_item)?
            .collect::<rusqlite::Result<_>>()?;
        tx.execute("DELETE FROM desktop_attention_changes", [])?;
        tx.commit()?;
        Ok(items)
    })
}

pub fn resolve_attention_item_impl(
    state: &AppState,
    id: &str,
    resolution: Value,
) -> Result<AttentionItem, CommandError> {
    if id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "attention id must not be empty".into(),
        ));
    }
    let (item, job_id) = state.db.with_conn(|conn| {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let Some(mut item) = tx
            .query_row(
                "SELECT * FROM attention_queue WHERE id=?1",
                [id],
                read_attention_item,
            )
            .optional()?
        else {
            return Ok(Err(CommandError::NotFound(format!(
                "attention item `{id}` not found"
            ))));
        };

        let mut job_id = None;
        if item.kind == AttentionKind::AmbiguousAlert {
            let confirmed = resolution["approved"].is_boolean()
                || matches!(
                    resolution["decision"].as_str(),
                    Some("confirmed_succeeded" | "confirmed_failed" | "confirmed_not_billed")
                );
            if !confirmed {
                return Ok(Err(CommandError::InvalidArgument(
                    "ambiguous alert requires a human decision".into(),
                )));
            }
            if item.status == "pending" {
                let Some(job) = item.payload_json["job_id"]
                    .as_str()
                    .filter(|id| !id.trim().is_empty())
                else {
                    return Ok(Err(CommandError::InvalidArgument(
                        "ambiguous alert is missing its job_id".into(),
                    )));
                };
                job_id = Some(job.to_owned());
            }
        }

        if item.status == "pending" {
            if !item.payload_json.is_object() {
                item.payload_json = json!({"original": item.payload_json});
            }
            item.payload_json["resolution"] = resolution;
            item.status = "resolved".into();
            tx.execute(
                "UPDATE attention_queue SET status='resolved', resolved_at_ms=?2, payload_json=?3
                 WHERE id=?1 AND status='pending'",
                params![id, now_ms(), item.payload_json.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(Ok((item, job_id)))
    })??;

    if let Some(job_id) = job_id {
        state.pool_router.resolve_ambiguous(&job_id);
    }
    Ok(item)
}

fn ledger_totals(
    conn: &rusqlite::Connection,
    thread_id: Option<&str>,
) -> rusqlite::Result<(SessionTelemetry, u64)> {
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
            Ok((SessionTelemetry {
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
            }, count(9)?))
        },
    )
}

pub fn get_telemetry_overview_impl(
    state: &AppState,
    thread_id: Option<&str>,
) -> Result<TelemetryOverview, CommandError> {
    state
        .db
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let (company, ambiguous_media_jobs) = ledger_totals(&tx, None)?;
            let session = thread_id.map(|id| ledger_totals(&tx, Some(id)).map(|t| t.0)).transpose()?;

            let cycles = tx.prepare(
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
        .map_err(Into::into)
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

fn registered_root(
    state: &AppState,
    workspace_id: &str,
    studio_id: &str,
) -> Result<PathBuf, CommandError> {
    let workspace = state
        .db
        .workspace(workspace_id)?
        .ok_or_else(|| CommandError::NotFound(format!("workspace `{workspace_id}` not found")))?;
    if workspace.studio_id != studio_id {
        return Err(CommandError::InvalidArgument(
            "workspace belongs to a different studio".into(),
        ));
    }
    Ok(PathBuf::from(workspace.root_path))
}

pub async fn create_thread_impl(
    state: &AppState,
    spec: CreateThreadSpec,
) -> Result<ThreadHandle, CommandError> {
    if spec.workspace_id.trim().is_empty() || spec.studio_id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "workspace_id and studio_id must not be empty".into(),
        ));
    }
    let root = registered_root(state, &spec.workspace_id, &spec.studio_id)?;
    let mut sessions = state.sessions.lock().await;
    let workspace_id = spec.workspace_id.clone();
    let runtime = state.workspace_runtime(&workspace_id, &root, &sessions);
    let handle = runtime.create_thread(spec).await?;
    state.db.with_conn(|conn| {
        conn.execute(
            "UPDATE threads SET status='idle' WHERE id=?1",
            [&handle.thread_id],
        )?;
        Ok(())
    })?;
    sessions.insert(
        handle.thread_id.clone(),
        ThreadSession {
            runtime,
            runtime_id: handle.thread_id.clone(),
            workspace_id,
            root,
        },
    );
    Ok(handle)
}

pub fn fork_thread_impl(
    state: &AppState,
    thread_id: &str,
    from_node_id: &str,
    title: Option<String>,
) -> Result<ThreadHandle, CommandError> {
    if thread_id.trim().is_empty() || from_node_id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "thread_id and from_node_id must not be empty".into(),
        ));
    }
    if state
        .db
        .thread_node(from_node_id)?
        .is_none_or(|node| node.thread_id != thread_id)
    {
        return Err(CommandError::NotFound(format!(
            "node `{from_node_id}` not found in thread `{thread_id}`"
        )));
    }
    let id = format!("thr_{}", uuid::Uuid::new_v4().simple());
    let fork = state
        .db
        .fork_thread(thread_id, from_node_id, &id, title.as_deref(), now_ms())?;
    state.db.with_conn(|conn| {
        conn.execute("UPDATE threads SET status='idle' WHERE id=?1", [&fork.id])?;
        Ok(())
    })?;
    let track =
        serde_json::from_str(&fork.track_json).map_err(|e| CommandError::Runtime(e.to_string()))?;
    Ok(ThreadHandle {
        thread_id: id,
        active_leaf_id: fork.active_leaf_id,
        track,
    })
}

pub async fn send_turn_impl(
    state: &AppState,
    thread_id: &str,
    input: TurnInput,
) -> Result<SendTurnResult, CommandError> {
    if input.text.trim().is_empty() && input.image_paths.is_empty() {
        return Err(CommandError::InvalidArgument(
            "turn input must contain text or image_paths".into(),
        ));
    }
    let mut sessions = state.sessions.lock().await;
    let thread = state
        .db
        .thread(thread_id)?
        .filter(|t| !t.archived)
        .ok_or_else(|| CommandError::NotFound(format!("thread `{thread_id}` not found")))?;
    let root = registered_root(state, &thread.workspace_id, &thread.studio_id)?;
    let track: ExecutionTrack = serde_json::from_str(&thread.track_json)
        .map_err(|e| CommandError::Runtime(e.to_string()))?;
    let mut dispatch = input.clone();
    let session = if let Some(session) = sessions.get(thread_id).filter(|s| s.root == root) {
        session.clone()
    } else {
        let runtime = state.workspace_runtime(&thread.workspace_id, &root, &sessions);
        // The public kernel API creates in-memory sessions. Restore committed
        // history as context on first use, without executing historical turns.
        if let Some(leaf) = &thread.active_leaf_id {
            let history = state
                .db
                .trace_ancestry(leaf)?
                .into_iter()
                .map(|node| serde_json::from_str::<Value>(&node.payload_json))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| CommandError::Database(e.to_string()))?;
            dispatch.text = format!(
                "Previous conversation (JSON):\n{}\n\n{}",
                json!(history),
                dispatch.text
            );
        }
        let handle = runtime
            .create_thread(CreateThreadSpec {
                workspace_id: thread.workspace_id.clone(),
                studio_id: thread.studio_id.clone(),
                role_id: thread.role_id.clone(),
                title: thread.title.clone(),
                track: track.clone(),
                parent_thread_id: thread.parent_thread_id.clone(),
            })
            .await?;
        state.db.with_conn(|conn| {
            conn.execute("UPDATE threads SET archived=1, status='runtime_session', parent_thread_id=?2 WHERE id=?1",
                params![handle.thread_id, thread_id])?;
            Ok(())
        })?;
        let session = ThreadSession {
            runtime,
            runtime_id: handle.thread_id,
            workspace_id: thread.workspace_id,
            root,
        };
        sessions.insert(thread_id.into(), session.clone());
        session
    };

    // Serialize admission with TurnStarted so even an immediately completed
    // turn has its durable user node and public correlation ID before delivery.
    let mut submitted = state.runtime_services.submitted.lock().await;
    let user_node_id = format!("node_{}", uuid::Uuid::new_v4().simple());
    let (parent_node_id, turn_seq) = state.db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let parent: Option<String> = tx.query_row("SELECT active_leaf_id FROM threads WHERE id=?1", [thread_id], |r| r.get(0))?;
        let seq: i64 = tx.query_row("SELECT COALESCE(MAX(turn_seq),0)+1 FROM thread_nodes WHERE thread_id=?1",
            [thread_id], |r| r.get(0))?;
        let now = now_ms();
        let payload = json!({"role":"user", "text":input.text, "image_paths":input.image_paths, "focus_json":input.focus_json});
        tx.execute("INSERT INTO thread_nodes(id,thread_id,parent_node_id,turn_seq,kind,payload_json,created_at_ms)
                VALUES (?1,?2,?3,?4,'message',?5,?6)",
            params![user_node_id, thread_id, parent, seq, payload.to_string(), now])?;
        tx.execute("UPDATE threads SET active_leaf_id=?2, status='running', updated_at_ms=?3 WHERE id=?1",
            params![thread_id, user_node_id, now])?;
        tx.commit()?;
        Ok((parent, seq))
    })?;
    let turn_id = match session
        .runtime
        .send_turn(&session.runtime_id, dispatch)
        .await
    {
        Ok(id) => id,
        Err(error) => {
            state.db.with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                tx.execute("UPDATE threads SET active_leaf_id=(SELECT parent_node_id FROM thread_nodes WHERE id=?2),
                    status=?3 WHERE id=?1 AND active_leaf_id=?2", params![thread_id, user_node_id, thread.status])?;
                tx.execute("DELETE FROM thread_nodes WHERE id=?1", [&user_node_id])?;
                tx.commit()?;
                Ok(())
            })?;
            return Err(error.into());
        }
    };
    let result = SendTurnResult {
        thread_id: thread_id.into(),
        turn_id: turn_id.clone(),
        user_node_id,
        turn_seq,
        event: RuntimeEvent::TurnStarted {
            thread_id: thread_id.into(),
            turn_id: turn_id.clone(),
            parent_node_id,
            track,
        },
    };
    submitted.insert(turn_id, result.clone());
    Ok(result)
}

pub async fn video_call_tool_impl(
    state: &AppState,
    ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    call_studio_tool(state, &*state.video_studio, ctx, call).await
}

pub async fn code_call_tool_impl(
    state: &AppState,
    ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    call_studio_tool(state, &*state.code_studio, ctx, call).await
}

async fn call_studio_tool(
    state: &AppState,
    studio: &dyn StudioPlugin,
    mut ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    let studio_id = studio.manifest().id;
    let root = registered_root(state, &ctx.workspace_id, &studio_id)?;
    if ctx.studio_id != studio_id || ctx.root_path != root {
        return Err(CommandError::InvalidArgument(
            "session studio or root_path differs from the registered workspace".into(),
        ));
    }
    ctx.root_path = root;
    let thread = state.db.thread(&ctx.thread_id)?;
    if let Some(t) = &thread
        && (t.workspace_id != ctx.workspace_id
            || t.studio_id != ctx.studio_id
            || t.role_id != ctx.role_id
            || t.archived)
    {
        return Err(CommandError::InvalidArgument(
            "session scope differs from the registered thread".into(),
        ));
    }
    let def = studio
        .list_tools(&ctx)
        .await?
        .into_iter()
        .find(|t| t.name == call.name)
        .ok_or_else(|| {
            CommandError::InvalidArgument(format!("unknown studio tool {}", call.name))
        })?;
    if def.is_write {
        if thread.is_none() {
            return Err(CommandError::NotFound(format!(
                "write requires registered thread {}",
                ctx.thread_id
            )));
        }
        // Undisclosed arguments must not override the resource selected by the schema.
        let args = call.arguments.as_object().ok_or_else(|| {
            CommandError::InvalidArgument("expected tool arguments object".into())
        })?;
        if def.parameters_schema["additionalProperties"] == false
            && args
                .keys()
                .any(|k| def.parameters_schema["properties"].get(k).is_none())
        {
            return Err(CommandError::InvalidArgument(
                "unknown write tool argument".into(),
            ));
        }
        return state
            .runtime_services
            .leases
            .call_write(studio, &ctx, call)
            .await;
    }
    Ok(studio.call_tool(&ctx, call).await?)
}

#[tauri::command]
pub fn get_bootstrap_state(state: State<'_, AppState>) -> Result<BootstrapState, CommandError> {
    get_bootstrap_state_impl(&state)
}

#[tauri::command]
pub fn list_attention_queue(
    state: State<'_, AppState>,
    include_resolved: Option<bool>,
) -> Result<Vec<AttentionItem>, CommandError> {
    list_attention_queue_impl(&state, include_resolved)
}

#[tauri::command]
pub fn resolve_attention_item(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    resolution: Value,
) -> Result<AttentionItem, CommandError> {
    let item = resolve_attention_item_impl(&state, &id, resolution)?;
    if item.kind == AttentionKind::AmbiguousAlert {
        if let Ok(overview) = get_telemetry_overview_impl(&state, None) {
            let _ = app.emit(EVENT_TELEMETRY_UPDATED, &overview);
        }
    }
    Ok(item)
}

#[tauri::command]
pub fn get_telemetry_overview(
    state: State<'_, AppState>,
    thread_id: Option<String>,
) -> Result<TelemetryOverview, CommandError> {
    get_telemetry_overview_impl(&state, thread_id.as_deref())
}

#[tauri::command]
pub fn list_pool_endpoints(
    state: State<'_, AppState>,
) -> Result<Vec<PoolEndpointView>, CommandError> {
    list_pool_endpoints_impl(&state)
}

#[tauri::command]
pub fn list_role_routes(state: State<'_, AppState>) -> Result<Vec<RoleRouteView>, CommandError> {
    list_role_routes_impl(&state)
}

#[tauri::command]
pub fn set_role_route(
    state: State<'_, AppState>,
    route: SetRoleRouteRequest,
) -> Result<RoleRouteView, CommandError> {
    set_role_route_impl(&state, route)
}

#[tauri::command]
pub async fn create_thread(
    state: State<'_, AppState>,
    spec: CreateThreadSpec,
) -> Result<ThreadHandle, CommandError> {
    create_thread_impl(&state, spec).await
}

#[tauri::command]
pub fn fork_thread(
    state: State<'_, AppState>,
    thread_id: String,
    from_node_id: String,
    title: Option<String>,
) -> Result<ThreadHandle, CommandError> {
    fork_thread_impl(&state, &thread_id, &from_node_id, title)
}

#[tauri::command]
pub async fn send_turn(
    state: State<'_, AppState>,
    thread_id: String,
    input: TurnInput,
) -> Result<SendTurnResult, CommandError> {
    send_turn_impl(&state, &thread_id, input).await
}

#[tauri::command]
pub async fn video_call_tool(
    state: State<'_, AppState>,
    ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    video_call_tool_impl(&state, ctx, call).await
}

#[tauri::command]
pub async fn code_call_tool(
    state: State<'_, AppState>,
    ctx: StudioSessionCtx,
    call: ToolCall,
) -> Result<ToolResult, CommandError> {
    code_call_tool_impl(&state, ctx, call).await
}

#[tauri::command]
pub fn list_role_profiles(state: State<'_, AppState>) -> Result<Vec<ProfileTier>, CommandError> {
    playbooks::profiles(&state)
}

#[tauri::command]
pub fn list_unified_methods(
    state: State<'_, AppState>,
) -> Result<Vec<UnifiedMethod>, CommandError> {
    playbooks::methods(&state)
}

#[tauri::command]
pub fn resolve_role_binding(
    state: State<'_, AppState>,
    request: ResolveRoleRequest,
) -> Result<ResolvedBinding, CommandError> {
    playbooks::resolve(&state, request)
}

#[tauri::command]
pub fn list_accounts(state: State<'_, AppState>) -> Result<Vec<AccountView>, CommandError> {
    mcn::accounts(&state)
}

#[tauri::command]
pub fn list_dept_tickets(state: State<'_, AppState>) -> Result<Vec<TicketView>, CommandError> {
    mcn::tickets(&state)
}

#[tauri::command]
pub fn evaluate_qa_gate(
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<QaReportView, CommandError> {
    // The bridge sends flat named arguments. Decode the body as one typed request
    // so both projectId/methodId and project_id/method_id work over Tauri v2.
    let tauri::ipc::InvokeBody::Json(body) = request.body() else {
        return Err(CommandError::InvalidArgument(
            "QA expects JSON arguments".into(),
        ));
    };
    let args = mcn::EvaluateQaRequest::deserialize(body)
        .map_err(|e| CommandError::InvalidArgument(e.to_string()))?;
    mcn::evaluate(&state, args)
}

#[tauri::command]
pub fn list_ceo_digest(state: State<'_, AppState>) -> Result<Vec<DepartmentDigest>, CommandError> {
    mcn::digest(&state)
}

#[cfg(test)]
mod ipc_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_workspace(state: &AppState, workspace_id: &str, studio_id: &str) {
        state
            .db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO workspaces (id, studio_id, root_path, display_name, fingerprint, created_at_ms, last_opened_ms)
                     VALUES (?1, ?2, ?3, 'demo', 'fp_1', 1000, 1000)",
                    params![workspace_id, studio_id, format!("D:\\work\\{workspace_id}")],
                )?;
                Ok(())
            })
            .expect("seed workspace");
    }

    #[test]
    fn bootstrap_state_and_studio_manifests_serialize() {
        let state = AppState::in_memory().expect("in_memory AppState");
        let boot = get_bootstrap_state_impl(&state).expect("bootstrap");

        assert_eq!(boot.studios.len(), 2);
        assert_eq!(boot.studios[0].id, "video");
        assert_eq!(boot.studios[1].id, "code");
        assert_eq!(boot.attention_pending_count, 0);

        let serialized = serde_json::to_string(&boot).expect("serialize BootstrapState");
        let roundtrip: BootstrapState =
            serde_json::from_str(&serialized).expect("deserialize BootstrapState");
        assert_eq!(roundtrip.studios.len(), 2);
        assert_eq!(roundtrip.db_path, ":memory:");
    }

    #[tokio::test]
    async fn attention_queue_list_and_resolve_roundtrip() {
        let state = AppState::in_memory().expect("in_memory");
        seed_workspace(&state, "ws_1", "video");
        let thr = create_thread_impl(
            &state,
            CreateThreadSpec {
                workspace_id: "ws_1".to_string(),
                studio_id: "video".to_string(),
                role_id: "video_director".to_string(),
                title: "Main".to_string(),
                track: ExecutionTrack::Native {
                    pool_id: "pool_api".to_string(),
                    model: "gpt-5.4".to_string(),
                    reasoning_effort: None,
                },
                parent_thread_id: None,
            },
        )
        .await
        .expect("create thread");

        state
            .db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO attention_queue (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                     VALUES ('att_1', 'video', 'ws_1', ?1, 'ambiguous_alert', 10, 'Ark ambiguous job', '{\"job_id\":\"j1\"}', 'pending', 2000)",
                    params![thr.thread_id],
                )?;
                Ok(())
            })
            .expect("insert attention");

        let pending = list_attention_queue_impl(&state, Some(false)).expect("list pending");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].kind, AttentionKind::AmbiguousAlert);

        let resolved = resolve_attention_item_impl(&state, "att_1", json!({ "approved": false }))
            .expect("resolve attention");
        assert_eq!(resolved.status, "resolved");
        assert_eq!(resolved.payload_json["resolution"]["approved"], false);

        let remaining = list_attention_queue_impl(&state, Some(false)).expect("list pending after");
        assert!(remaining.is_empty());

        let all = list_attention_queue_impl(&state, Some(true)).expect("list all");
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn role_route_set_and_list_roundtrip() {
        let state = AppState::in_memory().expect("in_memory");
        let saved = set_role_route_impl(
            &state,
            SetRoleRouteRequest {
                role_id: "rust_architect".to_string(),
                studio_id: "code".to_string(),
                primary_pool_id: "pool_codex_oauth".to_string(),
                fallback_pool_ids: vec!["pool_api_sticky".to_string()],
                primary_track: Some(ExecutionTrack::ExternalCli {
                    backend: CliBackend::Codex,
                    pool_id: "pool_codex_oauth".to_string(),
                    model: Some("gpt-6.2-astra".to_string()),
                    reasoning_effort: Some("max".to_string()),
                }),
            },
        )
        .expect("set role route");
        assert_eq!(saved.route.primary_pool_id, "pool_codex_oauth");

        let routes = list_role_routes_impl(&state).expect("list role routes");
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].route.fallback_pool_ids, vec!["pool_api_sticky"]);
        assert!(routes[0].primary_track.is_some());
    }

    #[tokio::test]
    async fn create_send_turn_and_fork_thread_preserve_lineage() {
        let state = AppState::in_memory().expect("in_memory");
        seed_workspace(&state, "ws_code", "code");

        let thr = create_thread_impl(
            &state,
            CreateThreadSpec {
                workspace_id: "ws_code".to_string(),
                studio_id: "code".to_string(),
                role_id: "rust_architect".to_string(),
                title: "Refactor pool".to_string(),
                track: ExecutionTrack::Native {
                    pool_id: "pool_api_sticky".to_string(),
                    model: "gpt-5.4".to_string(),
                    reasoning_effort: Some("high".to_string()),
                },
                parent_thread_id: None,
            },
        )
        .await
        .expect("create thread");

        let turn1 = send_turn_impl(
            &state,
            &thr.thread_id,
            TurnInput {
                text: "First turn".to_string(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .expect("turn 1");
        assert_eq!(turn1.turn_seq, 1);

        let turn2 = send_turn_impl(
            &state,
            &thr.thread_id,
            TurnInput {
                text: "Second turn".to_string(),
                image_paths: vec![],
                focus_json: Some(json!({ "file": "lib.rs" })),
            },
        )
        .await
        .expect("turn 2");
        assert_eq!(turn2.turn_seq, 2);

        let forked = fork_thread_impl(
            &state,
            &thr.thread_id,
            &turn1.user_node_id,
            Some("Forked at turn 1".to_string()),
        )
        .expect("fork");
        assert_ne!(forked.thread_id, thr.thread_id);
        assert!(forked.active_leaf_id.is_some());

        let forked_count: i64 = state
            .db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM thread_nodes WHERE thread_id = ?1",
                    params![forked.thread_id],
                    |r| r.get(0),
                )
                .map_err(Into::into)
            })
            .expect("count forked nodes");
        assert_eq!(forked_count, 1);
    }

    #[tokio::test]
    async fn telemetry_overview_separates_output_and_reasoning_and_lists_endpoints() {
        let state = AppState::in_memory().expect("in_memory");
        seed_workspace(&state, "ws_v", "video");
        let thr = create_thread_impl(
            &state,
            CreateThreadSpec {
                workspace_id: "ws_v".to_string(),
                studio_id: "video".to_string(),
                role_id: "video_director".to_string(),
                title: "Telemetry".to_string(),
                track: ExecutionTrack::Native {
                    pool_id: "pool_api_sticky".to_string(),
                    model: "gpt-5.4".to_string(),
                    reasoning_effort: None,
                },
                parent_thread_id: None,
            },
        )
        .await
        .expect("create thread");

        let other = create_thread_impl(&state, spec("ws_v", "video"))
            .await
            .unwrap();
        state
            .db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO pool_endpoints (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                     VALUES ('ep_1', 'pool_api_sticky', 'llm_api', 'openai_responses', 'https://api.openai.com/v1', 'keychain:meridian/oai', '{\"models\":[\"gpt-5.4\"]}', 100, 4, 1, 1000, 1000)",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO telemetry_llm_calls (id, dedupe_key, workspace_id, studio_id, thread_id, purpose, track_kind, pool_id, endpoint_id, model, input_tokens, output_tokens, reasoning_tokens, cost_usd, cost_source, created_at_ms)
                     VALUES ('c_1', 'resp_1', 'ws_v', 'video', ?1, 'main', 'native', 'pool_api_sticky', 'ep_1', 'gpt-5.4', 1000, 200, 500, 0.05, 'list_price', 1500)",
                    params![thr.thread_id],
                )?;
                conn.execute(
                    "INSERT INTO telemetry_media_jobs (job_id, workspace_id, studio_id, thread_id, pack, operation, pool_id, endpoint_id, driver_id, status, cost_usd, created_at_ms)
                     VALUES ('m_1', 'ws_v', 'video', ?1, 'generation', 'gen_video', 'pool_media', 'ep_ark', 'ark', 'ambiguous', 0.0, 1600)",
                    params![thr.thread_id],
                )?;
                conn.execute("INSERT INTO telemetry_llm_calls
                    SELECT 'c_2','resp_2',workspace_id,studio_id,?1,parent_thread_id,deliverable_id,workflow_phase,
                           purpose,track_kind,pool_id,endpoint_id,model,300,42,10,7,11,ttft_ms,stream_duration_ms,
                           stream_tok_per_sec,context_json,1.0,cost_source,created_at_ms FROM telemetry_llm_calls WHERE id='c_1'",
                    [&other.thread_id])?;
                conn.execute("UPDATE telemetry_media_jobs SET cost_usd=0.25 WHERE job_id='m_1'", [])?;
                Ok(())
            })
            .expect("seed telemetry & endpoint");

        let endpoints = list_pool_endpoints_impl(&state).expect("list endpoints");
        assert_eq!(endpoints.len(), 1);
        assert_eq!(endpoints[0].endpoint.models, vec!["gpt-5.4"]);

        let overview = get_telemetry_overview_impl(&state, None).expect("telemetry overview");
        assert_eq!(overview.llm_call_count, 2);
        assert_eq!(overview.total_output_tokens, 207);
        assert_eq!(overview.total_reasoning_tokens, 511);
        assert!(overview.session.is_none());
        assert!(
            serde_json::to_value(&overview)
                .unwrap()
                .get("session_llm_call_count")
                .is_none()
        );
        let scoped = get_telemetry_overview_impl(&state, Some(&other.thread_id)).unwrap();
        assert_eq!(scoped.total_cost_usd, overview.total_cost_usd);
        let view = serde_json::to_value(scoped).unwrap();
        assert_eq!(view["session_thread_id"], other.thread_id);
        assert_eq!(view["session_llm_call_count"], 1);
        assert_eq!(view["session_input_tokens"], 300);
        assert_eq!(view["session_cache_read_tokens"], 42);
        assert_eq!(view["session_output_tokens"], 7);
        assert_eq!(view["session_reasoning_tokens"], 11);
        assert_eq!(view["session_cost_usd"], 1.0);
        let first = get_telemetry_overview_impl(&state, Some(&thr.thread_id))
            .unwrap()
            .session
            .unwrap();
        assert_eq!(first.session_cost_usd, 0.30);
        let empty = get_telemetry_overview_impl(&state, Some("no-calls"))
            .unwrap()
            .session
            .unwrap();
        assert_eq!(empty.session_llm_call_count, 0);
        assert_eq!(empty.session_cost_usd, 0.0);
        assert_eq!(overview.ambiguous_media_jobs, 1);
    }

    fn spec(ws: &str, studio: &str) -> CreateThreadSpec {
        CreateThreadSpec {
            workspace_id: ws.into(),
            studio_id: studio.into(),
            role_id: "director".into(),
            title: "Review".into(),
            parent_thread_id: None,
            track: ExecutionTrack::Native {
                pool_id: "pool_api".into(),
                model: "model".into(),
                reasoning_effort: None,
            },
        }
    }

    #[tokio::test]
    async fn studio_commands_check_workspace_root_thread_and_role_before_dispatch() {
        let state = AppState::in_memory().unwrap();
        for studio in ["video", "code"] {
            let ws = format!("ws_{studio}");
            seed_workspace(&state, &ws, studio);
            let thr = create_thread_impl(&state, spec(&ws, studio)).await.unwrap();
            let registered = StudioSessionCtx {
                studio_id: studio.into(),
                workspace_id: ws.clone(),
                root_path: registered_root(&state, &ws, studio).unwrap(),
                thread_id: thr.thread_id,
                role_id: "director".into(),
                focus_json: None,
            };
            let call = ToolCall {
                call_id: "read".into(),
                name: (if studio == "video" {
                    "vw_node_read"
                } else {
                    "code_read"
                })
                .into(),
                arguments: json!({"path":"notes.txt"}),
            };
            for ctx in [
                StudioSessionCtx {
                    workspace_id: "absent".into(),
                    ..registered.clone()
                },
                StudioSessionCtx {
                    root_path: std::env::temp_dir(),
                    ..registered.clone()
                },
                StudioSessionCtx {
                    role_id: "other".into(),
                    ..registered.clone()
                },
                StudioSessionCtx {
                    studio_id: "other".into(),
                    ..registered.clone()
                },
            ] {
                let result = if studio == "video" {
                    video_call_tool_impl(&state, ctx, call.clone()).await
                } else {
                    code_call_tool_impl(&state, ctx, call.clone()).await
                };
                assert!(matches!(
                    result,
                    Err(CommandError::NotFound(_) | CommandError::InvalidArgument(_))
                ));
            }
        }
    }

    #[tokio::test]
    async fn write_conflict_precedes_worker_call_and_completion_releases_the_lease() {
        use os_governance::LeaseManager;
        use studio_video_bridge::{MockTransport, VideoStudioBridge, VideoWorkerConfig};
        let mut state = AppState::in_memory().unwrap();
        seed_workspace(&state, "ws", "video");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        state
            .db
            .relink_workspace("ws", root.to_str().unwrap(), now_ms())
            .unwrap();
        let t1 = create_thread_impl(&state, spec("ws", "video"))
            .await
            .unwrap();
        let t2 = create_thread_impl(&state, spec("ws", "video"))
            .await
            .unwrap();
        let mock = MockTransport::new().with_result(
            "studio/call_tool",
            json!({"ok":true, "content":[{"hash":"x"}], "wrote_targets":["notes.txt"]}),
        );
        state.video_studio = std::sync::Arc::new(VideoStudioBridge::with_mock(
            VideoWorkerConfig::default(),
            mock.clone(),
        ));
        let ctx = StudioSessionCtx {
            studio_id: "video".into(),
            workspace_id: "ws".into(),
            root_path: registered_root(&state, "ws", "video").unwrap(),
            thread_id: t2.thread_id,
            role_id: "director".into(),
            focus_json: None,
        };
        let call = ToolCall {
            call_id: "write".into(),
            name: "vw_node_write".into(),
            arguments: json!({"path":"notes.txt","text":"hello"}),
        };
        let key = "video:file:notes.txt";
        state
            .lease_manager
            .acquire(key, &t1.thread_id, "video", 30_000)
            .await
            .unwrap();
        let error = video_call_tool_impl(&state, ctx.clone(), call.clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("LEASE_CONFLICT"));
        let alias = ToolCall {
            arguments: json!({"path":"./notes.txt","text":"hello"}),
            ..call.clone()
        };
        assert!(matches!(
            video_call_tool_impl(&state, ctx.clone(), alias).await,
            Err(CommandError::Conflict(_))
        ));
        assert_eq!(mock.call_count().await, 0);
        assert_eq!(
            state.lease_manager.get(key).unwrap().unwrap().holder_thread,
            t1.thread_id
        );
        state
            .lease_manager
            .release(key, &t1.thread_id)
            .await
            .unwrap();

        assert!(
            video_call_tool_impl(&state, ctx.clone(), call.clone())
                .await
                .unwrap()
                .ok
        );
        assert_eq!(mock.call_count().await, 1);
        assert!(state.lease_manager.get(key).unwrap().is_none());
        mock.with_error("studio/call_tool", -32602, "stale revision");
        assert!(!video_call_tool_impl(&state, ctx, call).await.unwrap().ok);
        assert!(state.lease_manager.get(key).unwrap().is_none());
    }

    #[tokio::test]
    async fn code_write_respects_an_existing_file_lease() {
        use os_governance::LeaseManager;
        let state = AppState::in_memory().unwrap();
        seed_workspace(&state, "repo", "code");
        let holder = create_thread_impl(&state, spec("repo", "code"))
            .await
            .unwrap();
        let writer = create_thread_impl(&state, spec("repo", "code"))
            .await
            .unwrap();
        state
            .lease_manager
            .acquire("code:file:notes.txt", &holder.thread_id, "code", 30_000)
            .await
            .unwrap();
        let result = code_call_tool_impl(
            &state,
            StudioSessionCtx {
                studio_id: "code".into(),
                workspace_id: "repo".into(),
                root_path: registered_root(&state, "repo", "code").unwrap(),
                thread_id: writer.thread_id,
                role_id: "director".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "write".into(),
                name: "code_write".into(),
                arguments: json!({"path":"notes.txt","content":"hello"}),
            },
        )
        .await;
        assert!(matches!(result, Err(CommandError::Conflict(_))));
        assert_eq!(
            state
                .lease_manager
                .get("code:file:notes.txt")
                .unwrap()
                .unwrap()
                .holder_thread,
            holder.thread_id
        );
    }

    #[test]
    fn event_constants_and_command_payload_serialization() {
        assert_eq!(EVENT_ATTENTION_UPDATED, "os://attention-updated");
        assert_eq!(EVENT_RUNTIME_EVENT, "os://runtime-event");
        assert_eq!(EVENT_TELEMETRY_UPDATED, "os://telemetry-updated");

        let turn_evt = RuntimeEvent::TurnStarted {
            thread_id: "thr_1".to_string(),
            turn_id: "turn_1".to_string(),
            parent_node_id: None,
            track: ExecutionTrack::ExternalCli {
                backend: CliBackend::Codex,
                pool_id: "pool_codex".to_string(),
                model: Some("gpt-6.2-astra".to_string()),
                reasoning_effort: Some("max".to_string()),
            },
        };
        let json_val = serde_json::to_value(&turn_evt).expect("serialize RuntimeEvent");
        assert_eq!(json_val["type"], "turn_started");
        assert_eq!(json_val["track"]["track"], "external_cli");
    }

    #[tokio::test]
    async fn resolving_one_confirmed_job_keeps_its_sibling_blocked() {
        use os_pool::{EndpointOutcome, PoolEndpointStore};

        let state = AppState::in_memory().expect("in_memory");
        let ep = PoolEndpoint {
            id: "ep_ark_media".to_string(),
            pool_id: "pool_media_drivers".to_string(),
            endpoint_kind: EndpointKind::MediaDriver {
                driver_id: "ark".to_string(),
                base_url: Some("https://ark.cn-beijing.volces.com/api/v3".to_string()),
            },
            credential_ref: "keychain:ark".to_string(),
            models: vec!["doubao-seedance-1.5".to_string()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        };
        PoolEndpointStore::upsert_endpoint(&state.db, &ep).expect("upsert endpoint");
        assert!(state.pool_router.add_endpoint(ep));

        let mut notification = state.attention_updates.subscribe();
        let mut ids = Vec::new();
        for job in ["j1", "j2"] {
            state
                .pool_router
                .try_record_outcome(
                    "ep_ark_media",
                    EndpointOutcome::Ambiguous {
                        job_id: job.into(),
                        detail: "HTTP 504 after submit".into(),
                    },
                )
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), notification.recv())
                .await
                .expect("persisting an alert must wake the forwarder")
                .unwrap();
            let pushed = take_attention_updates(&state.db).unwrap();
            assert_eq!(pushed.len(), 1);
            assert_eq!(pushed[0].payload_json["job_id"], job);
            assert_eq!(pushed[0].status, "pending");
            ids.push(pushed[0].id.clone());
        }
        for invalid in [
            Value::Null,
            json!({}),
            json!({"approved":"true"}),
            json!({"decision":"retry"}),
        ] {
            assert!(matches!(
                resolve_attention_item_impl(&state, &ids[0], invalid),
                Err(CommandError::InvalidArgument(_))
            ));
        }
        assert_eq!(list_attention_queue_impl(&state, None).unwrap().len(), 2);
        assert!(state.pool_router.is_job_fail_closed("j1"));

        // Older malformed alerts must not release an entire endpoint.
        state
            .db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO attention_queue
                SELECT 'missing-job', studio_id, workspace_id, thread_id, kind, priority, summary,
                    json_remove(payload_json,'$.job_id'), status, created_at_ms, NULL
                FROM attention_queue WHERE id=?1",
                    [&ids[0]],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(
            resolve_attention_item_impl(&state, "missing-job", json!({"approved":true})).is_err()
        );
        assert!(state.pool_router.is_job_fail_closed("j2"));
        assert!(state.pool_router.is_job_fail_closed("j1"));

        let decision = json!({"decision":"confirmed_not_billed"});
        let resolved = resolve_attention_item_impl(&state, &ids[0], decision.clone()).unwrap();
        assert_eq!(resolved.payload_json["resolution"], decision);
        assert_eq!(resolved.status, "resolved");
        resolve_attention_item_impl(&state, &ids[0], decision).unwrap();
        assert!(!state.pool_router.is_job_fail_closed("j1"));
        assert!(state.pool_router.is_job_fail_closed("j2"));
        assert!(state.pool_router.is_pool_fail_closed("pool_media_drivers"));
        assert_eq!(
            state.db.attention_item(&ids[1]).unwrap().unwrap().status,
            "pending"
        );
        assert_eq!(
            get_telemetry_overview_impl(&state, None)
                .unwrap()
                .ambiguous_media_jobs,
            1
        );
        resolve_attention_item_impl(&state, &ids[1], json!({"approved":false})).unwrap();
        assert!(!state.pool_router.is_pool_fail_closed("pool_media_drivers"));
    }
}

//! SQLite storage for endpoints, per-pool strategies and media ambiguity breakers.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use os_db::{
    DbError, OsDb,
    rusqlite::{
        Connection, ToSql, Transaction, TransactionBehavior, params,
        types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
    },
};
use serde::de::IntoDeserializer;
use serde::{Deserialize, Serialize};

use crate::router::{AmbiguousAlert, EndpointHealth, EndpointStatus};
use crate::util::now_ms;
use crate::{
    CliAuthMode, CliBackend, CliProtocol, EndpointKind, LlmProtocol, PoolEndpoint, PoolError,
    RoutingStrategy,
};

const SELECT_SQL: &str = "SELECT id, pool_id, kind, protocol, base_url, credential_ref, \
     config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms \
     FROM pool_endpoints";

const UPSERT_SQL: &str = "INSERT INTO pool_endpoints (\
     id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, \
     max_concurrency, enabled, cooldown_until_ms, cooldown_reason, auth_invalid_at_ms, \
     created_at_ms, updated_at_ms\
     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15) \
     ON CONFLICT(id) DO UPDATE SET \
     pool_id = excluded.pool_id, kind = excluded.kind, protocol = excluded.protocol, \
     base_url = excluded.base_url, credential_ref = excluded.credential_ref, \
     config_json = excluded.config_json, weight = excluded.weight, \
     max_concurrency = excluded.max_concurrency, enabled = excluded.enabled, \
     cooldown_until_ms = excluded.cooldown_until_ms, \
     cooldown_reason = excluded.cooldown_reason, \
     auth_invalid_at_ms = excluded.auth_invalid_at_ms, \
     updated_at_ms = excluded.updated_at_ms";

macro_rules! endpoint_from_row {
    ($row:expr) => {{
        let row = $row;
        let kind: String = row.get(2)?;
        let protocol: String = row.get(3)?;
        let base_url: Option<String> = row.get(4)?;
        let config_json: String = row.get(6)?;
        let endpoint_kind = match kind.as_str() {
            "cli_oauth" => EndpointKind::CliOAuth {
                backend: parse_cli_backend(&protocol),
                isolated_home: PathBuf::from(
                    extract_json_string(&config_json, "isolated_home").unwrap_or_default(),
                ),
                account_id: extract_json_string(&config_json, "account_id").unwrap_or_default(),
            },
            "cli_driver" => decode_cli_driver(&protocol, base_url.clone(), &config_json),
            "media_driver" => EndpointKind::MediaDriver {
                driver_id: extract_json_string(&config_json, "driver_id").unwrap_or_default(),
                base_url,
            },
            _ => EndpointKind::LlmApi {
                protocol: parse_llm_protocol(&protocol),
                base_url: base_url.unwrap_or_default(),
            },
        };
        let models = extract_models(&config_json);
        let id: String = row.get(0)?;
        let pool_id: String = row.get(1)?;
        let credential_ref: String = row.get(5)?;
        let weight: i64 = row.get(7)?;
        let max_concurrency: i64 = row.get(8)?;
        let enabled: i64 = row.get(9)?;
        PoolEndpoint {
            id,
            pool_id,
            endpoint_kind,
            credential_ref,
            models,
            weight: weight.max(0) as u32,
            max_concurrency: max_concurrency.max(1) as u32,
            enabled: enabled != 0,
        }
    }};
}

/// Stores endpoint configuration and per-pool routing policies.
pub struct PoolEndpointStore;

fn storage(error: DbError) -> PoolError {
    PoolError::Storage(error.to_string())
}

fn write<T>(
    db: &OsDb,
    action: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
) -> Result<T, PoolError> {
    db.with_conn(|conn| {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let result = action(&tx)?;
        tx.commit()?;
        Ok(result)
    })
    .map_err(storage)
}

// The report API carries no workspace or thread. Prefer the job's attribution.
// Only untracked jobs use this workspace, and only threadless jobs need an inbox thread.
const MEDIA_INBOX: &str = "os-pool:media-inbox";
const MEDIA_INBOX_TRACK_JSON: &str =
    r#"{"track":"native","pool_id":"pool_media_drivers","model":"system","reasoning_effort":null}"#;

fn insert_alert(conn: &Connection, alert: &AmbiguousAlert) -> Result<(), DbError> {
    let (workspace, studio, thread): (String, String, Option<String>) = conn.query_row(
        "SELECT workspace_id, studio_id, thread_id FROM telemetry_media_jobs WHERE job_id=?1",
        [&alert.job_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let thread = match thread {
        Some(thread) => thread,
        None => {
            let thread = format!("os-pool:media-inbox:{workspace}");
            conn.execute(
                "INSERT INTO threads (id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, 'ceo', 'Media alerts', ?4, 'idle', ?5, ?5) ON CONFLICT(id) DO NOTHING",
                params![thread, workspace, studio, MEDIA_INBOX_TRACK_JSON, alert.created_at_ms],
            )?;
            thread
        }
    };
    conn.execute(
        "INSERT INTO attention_queue (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, 'ambiguous_alert', 3, ?5,
                 json_object('job_id', ?6, 'pool_id', ?7, 'endpoint_id', ?8, 'detail', ?9), 'pending', ?10)",
        params![alert.alert_id, studio, workspace, thread, format!("Media job {}: {}", alert.job_id, alert.detail),
                alert.job_id, alert.pool_id, alert.endpoint_id, alert.detail, alert.created_at_ms],
    )?;
    Ok(())
}

pub(crate) fn save_ambiguity(
    db: &OsDb,
    alert: &AmbiguousAlert,
    driver: &str,
) -> Result<(), PoolError> {
    let inserted = write(db, |tx| {
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM attention_queue WHERE id=?1 AND kind='ambiguous_alert'
            AND json_extract(payload_json, '$.job_id')=?2)",
            (&alert.alert_id, &alert.job_id),
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(false);
        }
        let updated = tx.execute(
            "UPDATE telemetry_media_jobs SET status='ambiguous' WHERE job_id=?1",
            [&alert.job_id],
        )?;
        if updated == 0 {
            tx.execute(
                "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES (?1, 'video', 'pool://media-inbox', 'Media alerts', ?2, ?2) ON CONFLICT(id) DO NOTHING",
                (MEDIA_INBOX, alert.created_at_ms),
            )?;
            tx.execute(
                "INSERT INTO telemetry_media_jobs
                 (job_id, workspace_id, studio_id, pack, operation, pool_id, endpoint_id, driver_id, status, created_at_ms)
                 VALUES (?1, ?2, 'video', 'unknown', 'unknown', ?3, ?4, ?5, 'ambiguous', ?6)",
                params![alert.job_id, MEDIA_INBOX, alert.pool_id, alert.endpoint_id, driver, alert.created_at_ms],
            )?;
        }
        insert_alert(tx, alert)?;
        Ok(true)
    })?;
    if inserted {
        db.notify_attention_wakeup();
    }
    Ok(())
}

pub(crate) fn initialize_ambiguities(db: &OsDb) -> Result<(), PoolError> {
    let inserted = write(db, |tx| {
        // Build the set of open job IDs once per statement. Both inserts share
        // the writer transaction, so an orphan cannot be acknowledged between them.
        const ORPHANS: &str = "WITH orphans AS (
            SELECT m.*, m.rowid AS ledger_row FROM telemetry_media_jobs m
            WHERE status='ambiguous' AND m.job_id NOT IN (
                SELECT json_extract(payload_json,'$.job_id') FROM attention_queue
                WHERE kind='ambiguous_alert' AND status <> 'resolved'
                AND json_extract(payload_json,'$.job_id') IS NOT NULL))";
        tx.execute(&format!("{ORPHANS}
            INSERT INTO threads (id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
            SELECT 'os-pool:media-inbox:' || workspace_id, workspace_id, studio_id, 'ceo', 'Media alerts',
                ?1, 'idle', created_at_ms, created_at_ms FROM orphans WHERE thread_id IS NULL ORDER BY ledger_row
            ON CONFLICT(id) DO NOTHING"), [MEDIA_INBOX_TRACK_JSON])?;
        Ok(tx.execute(&format!("{ORPHANS}
            INSERT INTO attention_queue (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
            SELECT 'ambiguous-' || lower(hex(randomblob(16))), studio_id, workspace_id,
                coalesce(thread_id, 'os-pool:media-inbox:' || workspace_id), 'ambiguous_alert', 3,
                'Media job ' || job_id || ': Unresolved upstream media job',
                json_object('job_id',job_id,'pool_id',pool_id,'endpoint_id',endpoint_id,'detail','Unresolved upstream media job'),
                'pending', created_at_ms FROM orphans ORDER BY ledger_row"), [])?)
    })?;
    if inserted > 0 {
        db.notify_attention_wakeup();
    }
    Ok(())
}

pub(crate) fn open_ambiguities(db: &OsDb) -> Result<Vec<AmbiguousAlert>, PoolError> {
    db.with_conn(|conn| {
        let mut statement = conn.prepare(
            "SELECT a.id, json_extract(a.payload_json, '$.job_id'),
                    COALESCE(json_extract(a.payload_json, '$.pool_id'), m.pool_id),
                    COALESCE(json_extract(a.payload_json, '$.endpoint_id'), m.endpoint_id),
                    COALESCE(json_extract(a.payload_json, '$.detail'), a.summary), a.created_at_ms
               FROM attention_queue a LEFT JOIN telemetry_media_jobs m
                 ON m.job_id = json_extract(a.payload_json, '$.job_id')
              WHERE a.kind = 'ambiguous_alert' AND a.status <> 'resolved'
                AND json_extract(a.payload_json, '$.job_id') IS NOT NULL",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(AmbiguousAlert {
                alert_id: row.get(0)?,
                job_id: row.get(1)?,
                pool_id: row.get(2)?,
                endpoint_id: row.get(3)?,
                detail: row.get(4)?,
                created_at_ms: row.get(5)?,
                resolved: false,
                resolved_at_ms: None,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
    .map_err(storage)
}

// Leave room for the timestamp even on SQLite builds with a 999-variable limit.
const ALERT_BATCH: usize = 500;

fn placeholders(count: usize) -> String {
    std::iter::repeat_n("?", count)
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn resolution_times(
    db: &OsDb,
    ids: &[&str],
) -> Result<std::collections::HashMap<String, Option<i64>>, PoolError> {
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    db.with_conn(|conn| {
        let mut stamps = std::collections::HashMap::new();
        for chunk in ids.chunks(ALERT_BATCH) {
            let sql = format!(
                "SELECT id, resolved_at_ms FROM attention_queue
                WHERE kind='ambiguous_alert' AND status='resolved' AND id IN ({})",
                placeholders(chunk.len())
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            for row in stmt.query_map(os_db::rusqlite::params_from_iter(chunk), |r| {
                Ok((r.get(0)?, r.get(1)?))
            })? {
                let (id, at) = row?;
                stamps.insert(id, at);
            }
        }
        Ok(stamps)
    })
    .map_err(storage)
}

pub(crate) fn resolve_ambiguities(db: &OsDb, ids: &[String], now: i64) -> Result<(), PoolError> {
    use os_db::rusqlite::{ToSql, params_from_iter};
    write(db, |tx| {
        for chunk in ids.chunks(ALERT_BATCH) {
            let sql = format!(
                "UPDATE attention_queue SET status='resolved', resolved_at_ms=?
                WHERE kind='ambiguous_alert' AND status <> 'resolved' AND id IN ({})",
                placeholders(chunk.len())
            );
            let values =
                std::iter::once(&now as &dyn ToSql).chain(chunk.iter().map(|id| id as &dyn ToSql));
            tx.prepare_cached(&sql)?.execute(params_from_iter(values))?;
        }
        Ok(())
    })
}

impl ToSql for RoutingStrategy {
    fn to_sql(&self) -> os_db::rusqlite::Result<ToSqlOutput<'_>> {
        let name = match self {
            Self::StickyPriority => "sticky_priority",
            Self::MostRemaining => "most_remaining",
            Self::ExpiringSoon => "expiring_soon",
            Self::WeightedRoundRobin => "weighted_round_robin",
            Self::LowestLatency => "lowest_latency",
        };
        Ok(name.into())
    }
}

impl FromSql for RoutingStrategy {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Self::deserialize(value.as_str()?.into_deserializer())
            .map_err(|e: serde::de::value::Error| FromSqlError::Other(Box::new(e)))
    }
}

fn read_pool_strategies(conn: &Connection) -> Result<HashMap<String, RoutingStrategy>, DbError> {
    let mut stmt = conn.prepare("SELECT pool_id, strategy FROM pool_strategies")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

impl PoolEndpointStore {
    pub fn set_pool_strategy(
        db: &OsDb,
        pool_id: &str,
        strategy: RoutingStrategy,
    ) -> Result<(), PoolError> {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO pool_strategies (pool_id, strategy, updated_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT(pool_id) DO UPDATE SET strategy=excluded.strategy, updated_at_ms=excluded.updated_at_ms",
                (pool_id, strategy, now_ms()),
            )?;
            Ok(())
        }).map_err(storage)
    }

    pub fn load_pool_strategies(db: &OsDb) -> Result<HashMap<String, RoutingStrategy>, PoolError> {
        db.with_conn(read_pool_strategies).map_err(storage)
    }

    /// On first attachment, persist in-memory settings for pools the database
    /// has never configured and return the resulting snapshot atomically.
    pub(crate) fn seed_pool_strategies(
        db: &OsDb,
        defaults: &HashMap<String, RoutingStrategy>,
    ) -> Result<HashMap<String, RoutingStrategy>, PoolError> {
        write(db, |tx| {
            let mut insert = tx.prepare(
                "INSERT INTO pool_strategies (pool_id, strategy, updated_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT(pool_id) DO NOTHING",
            )?;
            let now = now_ms();
            for (pool_id, strategy) in defaults {
                insert.execute((pool_id, strategy, now))?;
            }
            read_pool_strategies(tx)
        })
    }

    pub fn upsert_endpoint(db: &OsDb, endpoint: &PoolEndpoint) -> Result<(), PoolError> {
        upsert(db, endpoint, None)
    }

    pub fn upsert_status(db: &OsDb, status: &EndpointStatus) -> Result<(), PoolError> {
        upsert(db, &status.endpoint, Some(status))
    }

    pub fn load_pool(db: &OsDb, pool_id: &str) -> Result<Vec<PoolEndpoint>, PoolError> {
        let sql = format!("{} WHERE pool_id = ?1 ORDER BY id ASC", SELECT_SQL);
        db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map((pool_id,), |row| Ok(endpoint_from_row!(row)))?;
            let mut endpoints = Vec::new();
            for row in rows {
                endpoints.push(row?);
            }
            Ok(endpoints)
        })
        .map_err(|error| PoolError::Storage(error.to_string()))
    }

    pub fn load_endpoint(db: &OsDb, endpoint_id: &str) -> Result<Option<PoolEndpoint>, PoolError> {
        let sql = format!("{} WHERE id = ?1 LIMIT 1", SELECT_SQL);
        db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let mut rows =
                statement.query_map((endpoint_id,), |row| Ok(endpoint_from_row!(row)))?;
            match rows.next() {
                Some(row) => Ok(Some(row?)),
                None => Ok(None),
            }
        })
        .map_err(|error| PoolError::Storage(error.to_string()))
    }

    pub fn save_cooldown(
        db: &OsDb,
        endpoint_id: &str,
        until_ms: i64,
        reason: &str,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        let changed = db
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE pool_endpoints SET cooldown_until_ms = ?1, cooldown_reason = ?2, \
                     updated_at_ms = ?3 WHERE id = ?4",
                    (until_ms, reason, now, endpoint_id),
                )
                .map_err(Into::into)
            })
            .map_err(|error| PoolError::Storage(error.to_string()))?;
        if changed == 0 {
            return Err(PoolError::Storage(format!(
                "endpoint `{endpoint_id}` not found while saving cooldown"
            )));
        }
        Ok(())
    }

    pub fn clear_cooldown(db: &OsDb, endpoint_id: &str) -> Result<(), PoolError> {
        let now = now_ms();
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE pool_endpoints SET cooldown_until_ms = NULL, cooldown_reason = NULL, \
                 updated_at_ms = ?1 WHERE id = ?2",
                (now, endpoint_id),
            )?;
            Ok(())
        })
        .map_err(|error| PoolError::Storage(error.to_string()))
    }

    pub fn mark_auth_invalid(db: &OsDb, endpoint_id: &str, at_ms: i64) -> Result<(), PoolError> {
        let now = now_ms();
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE pool_endpoints SET auth_invalid_at_ms = ?1, updated_at_ms = ?2 \
                 WHERE id = ?3",
                (at_ms, now, endpoint_id),
            )?;
            Ok(())
        })
        .map_err(|error| PoolError::Storage(error.to_string()))
    }

    pub fn clear_auth_invalid(db: &OsDb, endpoint_id: &str) -> Result<(), PoolError> {
        let now = now_ms();
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE pool_endpoints SET auth_invalid_at_ms = NULL, updated_at_ms = ?1 \
                 WHERE id = ?2",
                (now, endpoint_id),
            )?;
            Ok(())
        })
        .map_err(|error| PoolError::Storage(error.to_string()))
    }
}

fn upsert(
    db: &OsDb,
    endpoint: &PoolEndpoint,
    status: Option<&EndpointStatus>,
) -> Result<(), PoolError> {
    let now = now_ms();
    let (kind, protocol, base_url, config_json) = encode_endpoint(endpoint);
    let (cooldown_until_ms, cooldown_reason, auth_invalid_at_ms) =
        status.map(health_columns).unwrap_or((None, None, None));

    db.with_conn(|conn| {
        conn.execute(
            UPSERT_SQL,
            (
                endpoint.id.as_str(),
                endpoint.pool_id.as_str(),
                kind,
                protocol.as_str(),
                base_url.as_deref(),
                endpoint.credential_ref.as_str(),
                config_json.as_str(),
                endpoint.weight.max(1) as i64,
                endpoint.max_concurrency.max(1) as i64,
                if endpoint.enabled { 1i64 } else { 0i64 },
                cooldown_until_ms,
                cooldown_reason.as_deref(),
                auth_invalid_at_ms,
                now,
                now,
            ),
        )?;
        Ok(())
    })
    .map_err(|error| PoolError::Storage(error.to_string()))
}

fn health_columns(status: &EndpointStatus) -> (Option<i64>, Option<String>, Option<i64>) {
    match &status.health {
        EndpointHealth::Healthy => (None, None, None),
        EndpointHealth::RateLimited { until_ms, .. } => {
            (Some(*until_ms), Some("rate_limited".to_string()), None)
        }
        EndpointHealth::QuotaExhausted { until_ms, window } => (
            Some(*until_ms),
            Some(format!("quota_exhausted:{window:?}").to_ascii_lowercase()),
            None,
        ),
        EndpointHealth::AuthInvalid { since_ms } => (None, None, Some(*since_ms)),
        EndpointHealth::ServerError { until_ms, .. } => {
            (Some(*until_ms), Some("server_error".to_string()), None)
        }
        EndpointHealth::Ambiguous { job_id, .. } => {
            (None, Some(format!("ambiguous:{job_id}")), None)
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct StoredCliDriverConfig {
    driver_id: String,
    protocol: Option<CliProtocol>,
    command: String,
    args: Vec<String>,
    auth_mode: CliAuthMode,
    isolated_home: Option<PathBuf>,
    account_id: Option<String>,
    api_key_env: Option<String>,
    base_url: Option<String>,
    api_protocol: Option<LlmProtocol>,
    extra_env: BTreeMap<String, String>,
    sandbox_args: Vec<String>,
    models: Vec<String>,
}

fn decode_cli_driver(
    protocol_col: &str,
    base_url_col: Option<String>,
    config_json: &str,
) -> EndpointKind {
    let parsed: StoredCliDriverConfig = serde_json::from_str(config_json).unwrap_or_default();
    let driver_id = if parsed.driver_id.is_empty() {
        protocol_col.to_string()
    } else {
        parsed.driver_id
    };
    let command = if parsed.command.is_empty() {
        driver_id.clone()
    } else {
        parsed.command
    };
    EndpointKind::CliDriver {
        driver_id,
        protocol: parsed.protocol.unwrap_or(CliProtocol::Acp),
        command,
        args: parsed.args,
        auth_mode: parsed.auth_mode,
        isolated_home: parsed.isolated_home,
        account_id: parsed.account_id,
        api_key_env: parsed.api_key_env,
        base_url: parsed.base_url.or(base_url_col),
        api_protocol: parsed.api_protocol,
        extra_env: parsed.extra_env,
        sandbox_args: parsed.sandbox_args,
    }
}

fn extract_models(config_json: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(config_json)
        .ok()
        .and_then(|v| v.get("models").cloned())
        .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
        .unwrap_or_default()
}

fn with_models_json(base: serde_json::Value, models: &[String]) -> String {
    let mut obj = match base {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    if !models.is_empty() {
        obj.insert(
            "models".to_string(),
            serde_json::Value::Array(
                models
                    .iter()
                    .map(|m| serde_json::Value::String(m.clone()))
                    .collect(),
            ),
        );
    }
    serde_json::Value::Object(obj).to_string()
}

fn encode_endpoint(endpoint: &PoolEndpoint) -> (&'static str, String, Option<String>, String) {
    match &endpoint.endpoint_kind {
        EndpointKind::LlmApi { protocol, base_url } => (
            "llm_api",
            llm_protocol_str(protocol).to_string(),
            Some(base_url.clone()),
            with_models_json(serde_json::json!({}), &endpoint.models),
        ),
        EndpointKind::CliOAuth {
            backend,
            isolated_home,
            account_id,
        } => {
            let config_json = with_models_json(
                serde_json::json!({
                    "isolated_home": isolated_home.to_string_lossy().as_ref(),
                    "account_id": account_id,
                }),
                &endpoint.models,
            );
            (
                "cli_oauth",
                cli_backend_str(backend).to_string(),
                None,
                config_json,
            )
        }
        EndpointKind::CliDriver {
            driver_id,
            protocol,
            command,
            args,
            auth_mode,
            isolated_home,
            account_id,
            api_key_env,
            base_url,
            api_protocol,
            extra_env,
            sandbox_args,
        } => {
            let stored = StoredCliDriverConfig {
                driver_id: driver_id.clone(),
                protocol: Some(protocol.clone()),
                command: command.clone(),
                args: args.clone(),
                auth_mode: auth_mode.clone(),
                isolated_home: isolated_home.clone(),
                account_id: account_id.clone(),
                api_key_env: api_key_env.clone(),
                base_url: base_url.clone(),
                api_protocol: api_protocol.clone(),
                extra_env: extra_env.clone(),
                sandbox_args: sandbox_args.clone(),
                models: endpoint.models.clone(),
            };
            let config_json = serde_json::to_string(&stored).unwrap_or_else(|_| "{}".to_string());
            (
                "cli_driver",
                driver_id.clone(),
                base_url.clone(),
                config_json,
            )
        }
        EndpointKind::MediaDriver {
            driver_id,
            base_url,
        } => (
            "media_driver",
            "media_driver".to_string(),
            base_url.clone(),
            with_models_json(
                serde_json::json!({ "driver_id": driver_id }),
                &endpoint.models,
            ),
        ),
    }
}

fn llm_protocol_str(protocol: &LlmProtocol) -> &'static str {
    match protocol {
        LlmProtocol::OpenaiCompletions => "openai_completions",
        LlmProtocol::OpenaiResponses => "openai_responses",
        LlmProtocol::AnthropicMessages => "anthropic_messages",
        LlmProtocol::GoogleGenerativeAi => "google_generative_ai",
    }
}

fn parse_llm_protocol(value: &str) -> LlmProtocol {
    match value {
        "openai_responses" => LlmProtocol::OpenaiResponses,
        "anthropic_messages" => LlmProtocol::AnthropicMessages,
        "google_generative_ai" => LlmProtocol::GoogleGenerativeAi,
        _ => LlmProtocol::OpenaiCompletions,
    }
}

fn cli_backend_str(backend: &CliBackend) -> &str {
    backend.driver_id()
}

fn parse_cli_backend(value: &str) -> CliBackend {
    CliBackend::from_driver_id(value)
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let key_start = json.find(needle.as_str())?;
    let mut rest = &json[key_start + needle.len()..];
    rest = rest.trim_start();
    rest = rest.strip_prefix(':')?;
    rest = rest.trim_start();
    rest = rest.strip_prefix('"')?;

    let mut value = String::new();
    let mut chars = rest.chars();
    while let Some(character) = chars.next() {
        match character {
            '"' => return Some(value),
            '\\' => {
                let escaped = chars.next()?;
                match escaped {
                    '"' => value.push('"'),
                    '\\' => value.push('\\'),
                    '/' => value.push('/'),
                    'n' => value.push('\n'),
                    'r' => value.push('\r'),
                    't' => value.push('\t'),
                    'b' => value.push('\u{0008}'),
                    'f' => value.push('\u{000c}'),
                    'u' => {
                        let mut hex = String::with_capacity(4);
                        for _ in 0..4 {
                            hex.push(chars.next()?);
                        }
                        if let Ok(code) = u32::from_str_radix(&hex, 16)
                            && let Some(decoded) = char::from_u32(code)
                        {
                            value.push(decoded);
                        }
                    }
                    other => value.push(other),
                }
            }
            other => value.push(other),
        }
    }
    None
}

#[cfg(test)]
mod tests;

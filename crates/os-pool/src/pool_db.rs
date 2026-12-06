//! SQLite storage for endpoint configuration and media ambiguity breakers.

use std::path::PathBuf;

use os_db::{
    DbError, OsDb,
    rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params},
};

use crate::router::{AmbiguousAlert, EndpointHealth, EndpointStatus};
use crate::util::now_ms;
use crate::{CliBackend, EndpointKind, LlmProtocol, PoolEndpoint, PoolError};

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
            "media_driver" => EndpointKind::MediaDriver {
                driver_id: extract_json_string(&config_json, "driver_id").unwrap_or_default(),
                base_url,
            },
            _ => EndpointKind::LlmApi {
                protocol: parse_llm_protocol(&protocol),
                base_url: base_url.unwrap_or_default(),
            },
        };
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
            models: Vec::new(),
            weight: weight.max(0) as u32,
            max_concurrency: max_concurrency.max(1) as u32,
            enabled: enabled != 0,
        }
    }};
}

/// Static helpers around the `pool_endpoints` table.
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
                 VALUES (?1, ?2, ?3, 'ceo', 'Media alerts', '{}', 'idle', ?4, ?4) ON CONFLICT(id) DO NOTHING",
                params![thread, workspace, studio, alert.created_at_ms],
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
    write(db, |tx| {
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM attention_queue WHERE id=?1 AND kind='ambiguous_alert'
            AND json_extract(payload_json, '$.job_id')=?2)",
            (&alert.alert_id, &alert.job_id),
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(());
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
        insert_alert(tx, alert)
    })
}

pub(crate) fn initialize_ambiguities(db: &OsDb) -> Result<(), PoolError> {
    write(db, |tx| {
        // A CEO can resolve the row through any attention_queue client, including
        // while the router is offline. Keep the ledger in that same transaction.
        tx.execute_batch("CREATE INDEX IF NOT EXISTS os_pool_open_media_alerts ON attention_queue(kind)
            WHERE kind='ambiguous_alert' AND status <> 'resolved';
            CREATE TRIGGER IF NOT EXISTS os_pool_resolve_media_ambiguity
            AFTER UPDATE OF status ON attention_queue
            WHEN OLD.kind='ambiguous_alert' AND OLD.status <> 'resolved' AND NEW.status='resolved'
            BEGIN
                UPDATE telemetry_media_jobs SET status='resolved'
                 WHERE status='ambiguous' AND job_id=json_extract(OLD.payload_json, '$.job_id')
                   AND NOT EXISTS (SELECT 1 FROM attention_queue a WHERE a.kind='ambiguous_alert'
                       AND a.status <> 'resolved' AND json_extract(a.payload_json, '$.job_id')=telemetry_media_jobs.job_id);
            END;")?;
        // Older ledger entries can predate the durable inbox.
        let mut statement = tx.prepare(
            "SELECT 'ambiguous-' || lower(hex(randomblob(16))), job_id, pool_id, endpoint_id, created_at_ms
             FROM telemetry_media_jobs m WHERE status='ambiguous' AND NOT EXISTS (
                 SELECT 1 FROM attention_queue a WHERE a.kind='ambiguous_alert' AND a.status <> 'resolved'
                   AND json_extract(a.payload_json, '$.job_id')=m.job_id)",
        )?;
        let orphans = statement
            .query_map([], |row| {
                Ok(AmbiguousAlert {
                    alert_id: row.get(0)?,
                    job_id: row.get(1)?,
                    pool_id: row.get(2)?,
                    endpoint_id: row.get(3)?,
                    created_at_ms: row.get(4)?,
                    detail: "Unresolved upstream media job".into(),
                    resolved: false,
                    resolved_at_ms: None,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for alert in orphans {
            insert_alert(tx, &alert)?;
        }
        Ok(())
    })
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

pub(crate) fn resolution_time(db: &OsDb, id: &str) -> Result<Option<Option<i64>>, PoolError> {
    db.with_conn(|conn| {
        let stamp = conn
            .query_row(
                "SELECT resolved_at_ms FROM attention_queue
              WHERE id = ?1 AND kind = 'ambiguous_alert' AND status = 'resolved'",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(stamp)
    })
    .map_err(storage)
}

pub(crate) fn resolve_ambiguities(db: &OsDb, ids: &[String], now: i64) -> Result<(), PoolError> {
    write(db, |tx| {
        let mut statement = tx.prepare(
            "UPDATE attention_queue SET status='resolved', resolved_at_ms=?2
            WHERE id=?1 AND kind='ambiguous_alert' AND status <> 'resolved'",
        )?;
        for id in ids {
            statement.execute((id, now))?;
        }
        Ok(())
    })
}

impl PoolEndpointStore {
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

fn encode_endpoint(endpoint: &PoolEndpoint) -> (&'static str, String, Option<String>, String) {
    match &endpoint.endpoint_kind {
        EndpointKind::LlmApi { protocol, base_url } => (
            "llm_api",
            llm_protocol_str(protocol).to_string(),
            Some(base_url.clone()),
            "{}".to_string(),
        ),
        EndpointKind::CliOAuth {
            backend,
            isolated_home,
            account_id,
        } => {
            let config_json = format!(
                "{{\"isolated_home\":\"{}\",\"account_id\":\"{}\"}}",
                escape_json(isolated_home.to_string_lossy().as_ref()),
                escape_json(account_id.as_str())
            );
            (
                "cli_oauth",
                cli_backend_str(backend).to_string(),
                None,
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
            format!("{{\"driver_id\":\"{}\"}}", escape_json(driver_id.as_str())),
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

fn cli_backend_str(backend: &CliBackend) -> &'static str {
    match backend {
        CliBackend::Codex => "codex",
        CliBackend::Gemini => "gemini",
        CliBackend::Dsh => "dsh",
    }
}

fn parse_cli_backend(value: &str) -> CliBackend {
    match value {
        "gemini" => CliBackend::Gemini,
        "dsh" => CliBackend::Dsh,
        _ => CliBackend::Codex,
    }
}

fn escape_json(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other if other.is_control() => {
                escaped.push_str(&format!("\\u{:04x}", other as u32));
            }
            other => escaped.push(other),
        }
    }
    escaped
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
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(decoded) = char::from_u32(code) {
                                value.push(decoded);
                            }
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
mod tests {
    use super::*;

    fn endpoint(id: &str, pool_id: &str) -> PoolEndpoint {
        PoolEndpoint {
            id: id.to_string(),
            pool_id: pool_id.to_string(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiResponses,
                base_url: "https://api.example.invalid".to_string(),
            },
            credential_ref: "vault:test".to_string(),
            models: vec!["gpt-5".to_string()],
            weight: 120,
            max_concurrency: 3,
            enabled: true,
        }
    }

    #[tokio::test]
    async fn endpoint_store_round_trips_pool_state() {
        let db = OsDb::open_in_memory().unwrap();
        let original = endpoint("endpoint-a", "pool-a");
        PoolEndpointStore::upsert_endpoint(&db, &original).unwrap();

        let loaded = PoolEndpointStore::load_pool(&db, "pool-a").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "endpoint-a");
        assert_eq!(loaded[0].weight, 120);
        assert_eq!(loaded[0].max_concurrency, 3);
        assert_eq!(
            loaded[0].endpoint_kind,
            EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiResponses,
                base_url: "https://api.example.invalid".to_string(),
            }
        );

        let status = EndpointStatus {
            endpoint: original.clone(),
            health: EndpointHealth::RateLimited {
                until_ms: 42_000,
                attempts: 2,
            },
            latency_ms: Some(90),
            remaining_fraction: Some(0.5),
            resets_at_ms: Some(99_000),
            quota_window: Some(crate::QuotaWindowKind::FiveHour),
            in_flight: 0,
        };
        PoolEndpointStore::upsert_status(&db, &status).unwrap();
        assert!(
            PoolEndpointStore::load_endpoint(&db, "endpoint-a")
                .unwrap()
                .is_some()
        );
        assert!(
            PoolEndpointStore::load_endpoint(&db, "missing")
                .unwrap()
                .is_none()
        );

        PoolEndpointStore::save_cooldown(&db, "endpoint-a", 50_000, "rate_limited").unwrap();
        PoolEndpointStore::clear_cooldown(&db, "endpoint-a").unwrap();
        PoolEndpointStore::mark_auth_invalid(&db, "endpoint-a", 60_000).unwrap();
        PoolEndpointStore::clear_auth_invalid(&db, "endpoint-a").unwrap();
    }

    #[tokio::test]
    async fn cli_oauth_config_json_is_preserved() {
        let db = OsDb::open_in_memory().unwrap();
        let endpoint = PoolEndpoint {
            id: "codex:acct".to_string(),
            pool_id: "codex".to_string(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: CliBackend::Codex,
                isolated_home: PathBuf::from("C:\\Users\\meridian\\codex\\acct"),
                account_id: "acct".to_string(),
            },
            credential_ref: "vault:codex".to_string(),
            models: vec!["gpt-5".to_string()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        };
        PoolEndpointStore::upsert_endpoint(&db, &endpoint).unwrap();
        let loaded = PoolEndpointStore::load_endpoint(&db, "codex:acct")
            .unwrap()
            .expect("endpoint must be persisted");
        assert_eq!(loaded.endpoint_kind, endpoint.endpoint_kind);
    }
}

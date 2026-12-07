//! Endpoint configuration and cooldown persistence in SQLite.

use os_db::OsDb;

use super::codec::{encode_endpoint, endpoint_from_row, health_columns};
use super::storage;
use crate::router::EndpointStatus;
use crate::util::now_ms;
use crate::{PoolEndpoint, PoolError};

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

/// Stores endpoint configuration and per-pool routing policies.
#[derive(Debug, Clone, Copy, Default)]
pub struct PoolEndpointStore;

impl PoolEndpointStore {
    pub fn upsert_endpoint(db: &OsDb, endpoint: &PoolEndpoint) -> Result<(), PoolError> {
        upsert(db, endpoint, None)
    }

    pub fn upsert_status(db: &OsDb, status: &EndpointStatus) -> Result<(), PoolError> {
        upsert(db, &status.endpoint, Some(status))
    }

    pub fn load_pool(db: &OsDb, pool_id: &str) -> Result<Vec<PoolEndpoint>, PoolError> {
        let sql = format!("{SELECT_SQL} WHERE pool_id = ?1 ORDER BY id ASC");
        db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map((pool_id,), endpoint_from_row)?;
            let mut endpoints = Vec::new();
            for row in rows {
                endpoints.push(row?);
            }
            Ok(endpoints)
        })
        .map_err(storage)
    }

    pub fn load_endpoint(db: &OsDb, endpoint_id: &str) -> Result<Option<PoolEndpoint>, PoolError> {
        let sql = format!("{SELECT_SQL} WHERE id = ?1 LIMIT 1");
        db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let mut rows = statement.query_map((endpoint_id,), endpoint_from_row)?;
            match rows.next() {
                Some(row) => Ok(Some(row?)),
                None => Ok(None),
            }
        })
        .map_err(storage)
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
            .map_err(storage)?;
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
        .map_err(storage)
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
        .map_err(storage)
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
        .map_err(storage)
    }
}

fn upsert(
    db: &OsDb,
    endpoint: &PoolEndpoint,
    status: Option<&EndpointStatus>,
) -> Result<(), PoolError> {
    let now = now_ms();
    let encoded = encode_endpoint(endpoint)?;
    let (cooldown_until_ms, cooldown_reason, auth_invalid_at_ms) =
        status.map(health_columns).unwrap_or((None, None, None));

    db.with_conn(|conn| {
        conn.execute(
            UPSERT_SQL,
            (
                endpoint.id.as_str(),
                endpoint.pool_id.as_str(),
                encoded.kind,
                encoded.protocol,
                encoded.base_url,
                endpoint.credential_ref.as_str(),
                encoded.config_json.as_str(),
                i64::from(endpoint.weight.max(1)),
                i64::from(endpoint.max_concurrency.max(1)),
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
    .map_err(storage)
}

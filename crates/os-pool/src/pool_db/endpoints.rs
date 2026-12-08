// Rust guideline compliant 2026-10-09

//! Endpoint configuration, monotonic generation, and cooldown persistence in SQLite.

use std::collections::HashMap;

use os_db::{
    DbError, OsDb,
    rusqlite::{Connection, OptionalExtension, params},
};

use super::codec::{encode_endpoint, endpoint_from_row, health_columns};
use super::{storage, write};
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

fn has_generation_tables(conn: &Connection) -> Result<bool, DbError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type = 'table' AND name IN ('endpoint_generation_seq', 'endpoint_generations')",
        [],
        |r| r.get(0),
    )?;
    Ok(count == 2)
}

fn current_active_generation_conn(
    conn: &Connection,
    endpoint_id: &str,
) -> Result<Option<u64>, DbError> {
    if !has_generation_tables(conn)? {
        return Ok(None);
    }
    let row: Option<i64> = conn
        .query_row(
            "SELECT generation FROM endpoint_generations WHERE endpoint_id = ?1 AND active = 1",
            [endpoint_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(row.map(|g| u64::try_from(g.max(1)).unwrap_or(1)))
}

fn allocate_generation_conn(
    conn: &Connection,
    endpoint_id: &str,
    force_bump: bool,
) -> Result<Option<u64>, DbError> {
    if !has_generation_tables(conn)? {
        return Ok(None);
    }
    let existing: Option<(i64, i64)> = conn
        .query_row(
            "SELECT generation, active FROM endpoint_generations WHERE endpoint_id = ?1",
            [endpoint_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((gen_i64, active)) = existing
        && active != 0
        && !force_bump
    {
        return Ok(Some(u64::try_from(gen_i64.max(1)).unwrap_or(1)));
    }
    let next_seq: i64 = conn
        .query_row(
            "SELECT next_generation FROM endpoint_generation_seq WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(1);
    let prev_gen = existing.map_or(0, |(g, _)| g.max(0));
    let allocated = next_seq.max(prev_gen.saturating_add(1)).max(1);
    let next_after = allocated.saturating_add(1);
    conn.execute(
        "INSERT INTO endpoint_generation_seq (id, next_generation) VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET
           next_generation = MAX(endpoint_generation_seq.next_generation, excluded.next_generation)",
        [next_after],
    )?;
    conn.execute(
        "INSERT INTO endpoint_generations (endpoint_id, generation, active)
         VALUES (?1, ?2, 1)
         ON CONFLICT(endpoint_id) DO UPDATE SET
           generation = excluded.generation,
           active = 1",
        params![endpoint_id, allocated],
    )?;
    Ok(Some(u64::try_from(allocated).unwrap_or(1)))
}

fn retire_generation_conn(conn: &Connection, endpoint_id: &str) -> Result<(), DbError> {
    if !has_generation_tables(conn)? {
        return Ok(());
    }
    let existing: Option<i64> = conn
        .query_row(
            "SELECT generation FROM endpoint_generations WHERE endpoint_id = ?1",
            [endpoint_id],
            |r| r.get(0),
        )
        .optional()?;
    let retired_gen = existing.unwrap_or(1).max(1);
    let min_next = retired_gen.saturating_add(1);
    conn.execute(
        "INSERT INTO endpoint_generation_seq (id, next_generation) VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET
           next_generation = MAX(endpoint_generation_seq.next_generation, excluded.next_generation)",
        [min_next],
    )?;
    conn.execute(
        "INSERT INTO endpoint_generations (endpoint_id, generation, active)
         VALUES (?1, ?2, 0)
         ON CONFLICT(endpoint_id) DO UPDATE SET active = 0",
        params![endpoint_id, retired_gen],
    )?;
    Ok(())
}

pub(crate) fn sync_router_endpoint_generations(
    db: &OsDb,
    endpoint_ids: &[String],
) -> Result<HashMap<String, u64>, PoolError> {
    write(db, |tx| {
        if !has_generation_tables(tx)? {
            return Ok(HashMap::new());
        }
        let mut out = HashMap::with_capacity(endpoint_ids.len());
        for endpoint_id in endpoint_ids {
            if let Some(gen_val) = allocate_generation_conn(tx, endpoint_id, false)? {
                out.insert(endpoint_id.clone(), gen_val);
            }
        }
        Ok(out)
    })
}

pub(crate) fn bump_or_adopt_endpoint_generation(
    db: &OsDb,
    endpoint_id: &str,
    min_known_gen: u64,
    force_bump: bool,
) -> Result<Option<u64>, PoolError> {
    write(db, |tx| {
        if !has_generation_tables(tx)? {
            return Ok(None);
        }
        if let Some(active_gen) = current_active_generation_conn(tx, endpoint_id)?
            && (!force_bump || active_gen > min_known_gen)
        {
            return Ok(Some(active_gen));
        }
        allocate_generation_conn(tx, endpoint_id, force_bump)
    })
}

pub(crate) fn commit_endpoint_enabled(
    db: &OsDb,
    id: &str,
    enabled: bool,
    previous: u64,
    local_change: bool,
) -> Result<Option<u64>, PoolError> {
    write(db, |tx| {
        let changed = tx.execute(
            "UPDATE pool_endpoints SET enabled=?1, updated_at_ms=max(updated_at_ms,?2)
            WHERE id=?3 AND enabled<>?1",
            (enabled, now_ms(), id),
        )?;
        if changed > 0 {
            OsDb::bump_config_version_conn(tx)?;
        }
        let current = current_active_generation_conn(tx, id)?;
        if current.is_some_and(|generation| generation > previous) && changed == 0 {
            return Ok(current);
        }
        allocate_generation_conn(tx, id, local_change || changed > 0)
    })
}

/// Read enabled and its generation together. A catalog toggle can commit before its router callback.
pub(crate) fn committed_enable_changes(
    db: &OsDb,
    pool: &str,
    cached: &HashMap<String, (bool, u64)>,
) -> Result<Vec<(String, bool, u64, u64)>, PoolError> {
    let read_changes = |conn: &Connection| -> Result<Vec<(String, bool, u64)>, DbError> {
        let mut stmt = conn.prepare("SELECT id, enabled FROM pool_endpoints WHERE pool_id=?1")?;
        let rows = stmt.query_map([pool], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })?;
        let mut changed = Vec::new();
        for row in rows {
            let (id, enabled) = row?;
            if let Some(&(previous, generation)) = cached.get(&id)
                && previous != enabled
            {
                changed.push((id, enabled, generation));
            }
        }
        Ok(changed)
    };
    if db
        .with_conn(|conn| Ok(read_changes(conn)?.is_empty()))
        .map_err(storage)?
    {
        return Ok(Vec::new());
    }
    write(db, |tx| {
        let mut result = Vec::new();
        for (id, enabled, previous) in read_changes(tx)? {
            let current = current_active_generation_conn(tx, &id)?;
            let generation = if let Some(current) = current.filter(|g| *g > previous) {
                current
            } else {
                allocate_generation_conn(tx, &id, true)?
                    .unwrap_or_else(|| previous.saturating_add(1))
            };
            result.push((id, enabled, previous, generation));
        }
        Ok(result)
    })
}

pub(crate) fn retire_endpoint_generation(db: &OsDb, endpoint_id: &str) -> Result<(), PoolError> {
    write(db, |tx| retire_generation_conn(tx, endpoint_id))
}

/// Stores endpoint configuration and per-pool routing policies.
#[derive(Debug, Clone, Copy, Default)]
pub struct PoolEndpointStore;

impl PoolEndpointStore {
    /// Persists `endpoint` in `pool_endpoints`, allocating or bumping its monotonic generation.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] when encoding or SQLite persistence fails.
    pub fn upsert_endpoint(db: &OsDb, endpoint: &PoolEndpoint) -> Result<(), PoolError> {
        upsert(db, endpoint, None)
    }

    /// Persists `endpoint` on an active SQLite connection or transaction.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] when encoding or SQLite execution fails.
    pub fn upsert_endpoint_conn(
        conn: &Connection,
        endpoint: &PoolEndpoint,
    ) -> Result<(), PoolError> {
        upsert_conn(conn, endpoint, None).map_err(storage)
    }

    /// Persists `status.endpoint` and its runtime cooldown/auth health columns.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] when encoding or SQLite persistence fails.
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
    let encoded = encode_endpoint(endpoint)?;
    let now = now_ms();
    let (cooldown_until_ms, cooldown_reason, auth_invalid_at_ms) =
        status.map(health_columns).unwrap_or((None, None, None));
    let weight = i64::from(endpoint.weight.max(1));
    let max_concurrency = i64::from(endpoint.max_concurrency.max(1));
    let enabled = if endpoint.enabled { 1i64 } else { 0i64 };

    write(db, |tx| {
        upsert_encoded_conn(
            tx,
            endpoint,
            &encoded,
            weight,
            max_concurrency,
            enabled,
            cooldown_until_ms,
            cooldown_reason.as_deref(),
            auth_invalid_at_ms,
            now,
        )
    })
}

fn upsert_conn(
    conn: &Connection,
    endpoint: &PoolEndpoint,
    status: Option<&EndpointStatus>,
) -> Result<(), DbError> {
    let encoded = encode_endpoint(endpoint).map_err(|err| DbError::InvalidData(err.to_string()))?;
    let now = now_ms();
    let (cooldown_until_ms, cooldown_reason, auth_invalid_at_ms) =
        status.map(health_columns).unwrap_or((None, None, None));
    let weight = i64::from(endpoint.weight.max(1));
    let max_concurrency = i64::from(endpoint.max_concurrency.max(1));
    let enabled = if endpoint.enabled { 1i64 } else { 0i64 };
    upsert_encoded_conn(
        conn,
        endpoint,
        &encoded,
        weight,
        max_concurrency,
        enabled,
        cooldown_until_ms,
        cooldown_reason.as_deref(),
        auth_invalid_at_ms,
        now,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper mirrors SQLite upsert column list"
)]
fn upsert_encoded_conn(
    conn: &Connection,
    endpoint: &PoolEndpoint,
    encoded: &super::codec::EncodedEndpoint<'_>,
    weight: i64,
    max_concurrency: i64,
    enabled: i64,
    cooldown_until_ms: Option<i64>,
    cooldown_reason: Option<&str>,
    auth_invalid_at_ms: Option<i64>,
    now: i64,
) -> Result<(), DbError> {
    #[expect(clippy::type_complexity, reason = "local SQLite row tuple")]
    let prev: Option<(
        String,
        String,
        String,
        Option<String>,
        String,
        String,
        i64,
        i64,
        i64,
    )> = conn
        .query_row(
            "SELECT pool_id, kind, protocol, base_url, credential_ref, config_json, \
             weight, max_concurrency, enabled FROM pool_endpoints WHERE id = ?1",
            [endpoint.id.as_str()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            },
        )
        .optional()?;

    let changed = match prev {
        None => true,
        Some((
            prev_pool,
            prev_kind,
            prev_proto,
            prev_base_url,
            prev_cred,
            prev_cfg,
            prev_weight,
            prev_conc,
            prev_enabled,
        )) => {
            prev_pool != endpoint.pool_id
                || prev_kind != encoded.kind
                || prev_proto != encoded.protocol
                || prev_base_url.as_deref() != encoded.base_url
                || prev_cred != endpoint.credential_ref
                || prev_cfg != encoded.config_json
                || prev_weight != weight
                || prev_conc != max_concurrency
                || prev_enabled != enabled
        }
    };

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
            weight,
            max_concurrency,
            enabled,
            cooldown_until_ms,
            cooldown_reason,
            auth_invalid_at_ms,
            now,
            now,
        ),
    )?;
    let _ = allocate_generation_conn(conn, &endpoint.id, changed)?;
    Ok(())
}

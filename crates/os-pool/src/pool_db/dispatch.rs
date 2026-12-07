// Rust guideline compliant 2026-10-09

//! Durable persistence for media job dispatch intents and remote job state.

use os_db::{
    OsDb,
    rusqlite::{OptionalExtension, Row, params},
};

use super::{storage, write};
use crate::{
    DEFAULT_SUBMIT_LEASE_TTL_MS, DispatchIntent, DispatchIntentOptions, DispatchLeaseMeta,
    DispatchLedgerEntry, PoolError,
};

const SELECT_COLS: &str = "job_id, request_key, dispatch_epoch, pool_id, endpoint_id, \
    endpoint_generation, driver_id, remote_job_id, status, output_rel_path, \
    created_at_ms, updated_at_ms, owner_lease_id, lease_expires_at_ms, \
    ambiguous_ever, upstream_unbilled_proof, resolution_proof_json, request_fingerprint";

fn dispatch_from_row(row: &Row<'_>) -> os_db::rusqlite::Result<DispatchLedgerEntry> {
    let gen_i64: i64 = row.get(5)?;
    let endpoint_generation = u64::try_from(gen_i64.max(0)).unwrap_or(0);
    let ambiguous_ever: i64 = row.get(14)?;
    let upstream_unbilled_proof: i64 = row.get(15)?;
    Ok(DispatchLedgerEntry {
        job_id: row.get(0)?,
        request_key: row.get(1)?,
        dispatch_epoch: row.get(2)?,
        pool_id: row.get(3)?,
        endpoint_id: row.get(4)?,
        endpoint_generation,
        driver_id: row.get(6)?,
        remote_job_id: row.get(7)?,
        status: row.get(8)?,
        output_rel_path: row.get(9)?,
        created_at_ms: row.get(10)?,
        updated_at_ms: row.get(11)?,
        lease_meta: Box::new(DispatchLeaseMeta {
            owner_lease_id: row.get(12)?,
            lease_expires_at_ms: row.get(13)?,
            ambiguous_ever: ambiguous_ever != 0,
            upstream_unbilled_proof: upstream_unbilled_proof != 0,
            resolution_proof_json: row.get(16)?,
            request_fingerprint: row.get(17)?,
        }),
    })
}

pub(crate) fn lookup_dispatch_by_request_key(
    db: &OsDb,
    request_key: &str,
) -> Result<Option<DispatchLedgerEntry>, PoolError> {
    let sql =
        format!("SELECT {SELECT_COLS} FROM job_dispatch_ledger WHERE request_key = ?1 LIMIT 1");
    db.with_conn(|conn| {
        Ok(conn
            .query_row(&sql, [request_key], dispatch_from_row)
            .optional()?)
    })
    .map_err(storage)
}

pub(crate) fn lookup_dispatches_by_base_key(
    db: &OsDb,
    base_key: &str,
) -> Result<Vec<DispatchLedgerEntry>, PoolError> {
    let sql = format!(
        "SELECT {SELECT_COLS} FROM job_dispatch_ledger
         WHERE request_key = ?1
            OR substr(request_key, 1, length(?1) + 2) = (?1 || '#r')"
    );
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([base_key], dispatch_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .map_err(storage)
}

pub(crate) fn lookup_dispatch_by_job_id(
    db: &OsDb,
    job_id: &str,
) -> Result<Option<DispatchLedgerEntry>, PoolError> {
    let sql = format!("SELECT {SELECT_COLS} FROM job_dispatch_ledger WHERE job_id = ?1 LIMIT 1");
    db.with_conn(|conn| {
        Ok(conn
            .query_row(&sql, [job_id], dispatch_from_row)
            .optional()?)
    })
    .map_err(storage)
}

pub(crate) fn record_dispatch_intent_with_options(
    db: &OsDb,
    intent: &DispatchIntent,
    options: &DispatchIntentOptions,
    now_ms: i64,
) -> Result<DispatchLedgerEntry, PoolError> {
    if intent.job_id.trim().is_empty()
        || intent.pool_id.trim().is_empty()
        || intent.endpoint_id.trim().is_empty()
        || intent.driver_id.trim().is_empty()
    {
        return Err(PoolError::Storage(
            "dispatch intent requires non-empty job_id, pool_id, endpoint_id, and driver_id".into(),
        ));
    }
    let gen_i64 = i64::try_from(intent.endpoint_generation)
        .map_err(|_| PoolError::Storage("endpoint_generation overflows SQLite integer".into()))?;
    let owner_lease_id = options
        .owner_lease_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| os_core::id::next_id("dlease"), str::to_owned);
    let ttl_ms = options
        .lease_ttl_ms
        .unwrap_or(DEFAULT_SUBMIT_LEASE_TTL_MS)
        .max(1);
    let lease_expires_at_ms = now_ms.saturating_add(ttl_ms);

    write(db, |tx| {
        tx.execute(
            "INSERT INTO job_dispatch_ledger (
                job_id, request_key, dispatch_epoch, pool_id, endpoint_id,
                endpoint_generation, driver_id, remote_job_id, status,
                output_rel_path, created_at_ms, updated_at_ms,
                owner_lease_id, lease_expires_at_ms, ambiguous_ever,
                upstream_unbilled_proof, resolution_proof_json, request_fingerprint
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 'submitting', ?8, ?9, ?9, ?10, ?11, 0, 0, NULL, ?12)",
            params![
                intent.job_id,
                intent.request_key,
                intent.dispatch_epoch,
                intent.pool_id,
                intent.endpoint_id,
                gen_i64,
                intent.driver_id,
                intent.output_rel_path,
                now_ms,
                owner_lease_id,
                lease_expires_at_ms,
                options.request_fingerprint,
            ],
        )?;
        Ok(DispatchLedgerEntry {
            job_id: intent.job_id.clone(),
            request_key: intent.request_key.clone(),
            dispatch_epoch: intent.dispatch_epoch,
            pool_id: intent.pool_id.clone(),
            endpoint_id: intent.endpoint_id.clone(),
            endpoint_generation: intent.endpoint_generation,
            driver_id: intent.driver_id.clone(),
            remote_job_id: None,
            status: "submitting".to_owned(),
            output_rel_path: intent.output_rel_path.clone(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            lease_meta: Box::new(DispatchLeaseMeta {
                owner_lease_id: Some(owner_lease_id),
                lease_expires_at_ms: Some(lease_expires_at_ms),
                ambiguous_ever: false,
                upstream_unbilled_proof: false,
                resolution_proof_json: None,
                request_fingerprint: options.request_fingerprint.clone(),
            }),
        })
    })
}

pub(crate) fn record_dispatch_accepted_with_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    remote_job_id: &str,
    now_ms: i64,
) -> Result<(), PoolError> {
    if remote_job_id.trim().is_empty() {
        return Err(PoolError::Storage(
            "remote_job_id must not be empty when accepting dispatch".into(),
        ));
    }
    let changed = write(db, |tx| {
        match owner_lease_id {
        Some(lease_id) => Ok(tx.execute(
            "UPDATE job_dispatch_ledger
             SET remote_job_id = ?1, status = 'accepted', lease_expires_at_ms = NULL, updated_at_ms = ?2
             WHERE job_id = ?3 AND dispatch_epoch = ?4 AND status IN ('submitting', 'accepted')
               AND owner_lease_id = ?5",
            params![remote_job_id, now_ms, job_id, dispatch_epoch, lease_id],
        )?),
        None => Ok(tx.execute(
            "UPDATE job_dispatch_ledger
             SET remote_job_id = ?1, status = 'accepted', lease_expires_at_ms = NULL, updated_at_ms = ?2
             WHERE job_id = ?3 AND dispatch_epoch = ?4 AND status IN ('submitting', 'accepted')",
            params![remote_job_id, now_ms, job_id, dispatch_epoch],
        )?),
    }
    })?;
    if changed == 0 {
        return Err(PoolError::Storage(format!(
            "cannot accept dispatch `{job_id}` (epoch {dispatch_epoch}): missing, lease/epoch mismatch, or already terminal"
        )));
    }
    Ok(())
}

pub(crate) fn record_dispatch_completed_with_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    output_rel_path: Option<&str>,
    now_ms: i64,
) -> Result<(), PoolError> {
    let changed = write(db, |tx| {
        match owner_lease_id {
        Some(lease_id) => Ok(tx.execute(
            "UPDATE job_dispatch_ledger
             SET status = 'completed',
                 output_rel_path = COALESCE(?1, output_rel_path),
                 lease_expires_at_ms = NULL,
                 updated_at_ms = ?2
             WHERE job_id = ?3 AND dispatch_epoch = ?4
               AND ((status IN ('submitting', 'accepted') AND (owner_lease_id IS NULL OR owner_lease_id = ?5))
                    OR status = 'resolved')",
            params![output_rel_path, now_ms, job_id, dispatch_epoch, lease_id],
        )?),
        None => Ok(tx.execute(
            "UPDATE job_dispatch_ledger
             SET status = 'completed',
                 output_rel_path = COALESCE(?1, output_rel_path),
                 lease_expires_at_ms = NULL,
                 updated_at_ms = ?2
             WHERE job_id = ?3 AND dispatch_epoch = ?4 AND status IN ('submitting', 'accepted', 'resolved')",
            params![output_rel_path, now_ms, job_id, dispatch_epoch],
        )?),
    }
    })?;
    if changed == 0 {
        return Err(PoolError::Storage(format!(
            "cannot complete dispatch `{job_id}` (epoch {dispatch_epoch}): missing, lease/epoch mismatch, or already terminal"
        )));
    }
    Ok(())
}

pub(crate) fn mark_dispatch_ambiguous_with_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    now_ms: i64,
) -> Result<bool, PoolError> {
    write(db, |tx| {
        let changed = match owner_lease_id {
            Some(lease_id) => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'ambiguous',
                     ambiguous_ever = 1,
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND ((status = 'submitting' AND (owner_lease_id = ?4 OR COALESCE(lease_expires_at_ms, 0) <= ?1))
                        OR status IN ('accepted', 'ambiguous'))",
                params![now_ms, job_id, dispatch_epoch, lease_id],
            )?,
            None => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'ambiguous',
                     ambiguous_ever = 1,
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3",
                params![now_ms, job_id, dispatch_epoch],
            )?,
        };
        Ok(changed > 0)
    })
}

pub(crate) fn expire_submitting_dispatch_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    expected_owner_lease_id: Option<&str>,
    now_ms: i64,
) -> Result<bool, PoolError> {
    write(db, |tx| {
        let changed = match expected_owner_lease_id {
            Some(lease_id) => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'ambiguous',
                     ambiguous_ever = 1,
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND status = 'submitting'
                   AND owner_lease_id = ?4
                   AND COALESCE(lease_expires_at_ms, 0) <= ?1",
                params![now_ms, job_id, dispatch_epoch, lease_id],
            )?,
            None => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'ambiguous',
                     ambiguous_ever = 1,
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND status = 'submitting'
                   AND owner_lease_id IS NULL
                   AND COALESCE(lease_expires_at_ms, 0) <= ?1",
                params![now_ms, job_id, dispatch_epoch],
            )?,
        };
        Ok(changed > 0)
    })
}

pub(crate) fn mark_dispatch_failed_if_submitting_with_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    now_ms: i64,
) -> Result<bool, PoolError> {
    write(db, |tx| {
        let changed = match owner_lease_id {
            Some(lease_id) => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'failed',
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND status = 'submitting'
                   AND owner_lease_id = ?4",
                params![now_ms, job_id, dispatch_epoch, lease_id],
            )?,
            None => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'failed',
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND status = 'submitting'",
                params![now_ms, job_id, dispatch_epoch],
            )?,
        };
        Ok(changed > 0)
    })
}

pub(crate) fn is_job_latched_in_ledger(db: &OsDb, job_id: &str) -> Result<bool, PoolError> {
    db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM job_dispatch_ledger
                WHERE job_id = ?1 AND status IN ('ambiguous', 'accepted')
             )",
            [job_id],
            |row| row.get(0),
        )?)
    })
    .map_err(storage)
}

// Rust guideline compliant 2026-10-09

//! Durable persistence for media job dispatch intents and remote job state.

use os_db::{
    OsDb,
    rusqlite::{OptionalExtension, Row, params},
};

use super::{storage, write};
use crate::{DispatchIntent, DispatchLedgerEntry, PoolError};

const SELECT_COLS: &str = "job_id, request_key, dispatch_epoch, pool_id, endpoint_id, \
    endpoint_generation, driver_id, remote_job_id, status, output_rel_path, \
    created_at_ms, updated_at_ms";

fn dispatch_from_row(row: &Row<'_>) -> os_db::rusqlite::Result<DispatchLedgerEntry> {
    let gen_i64: i64 = row.get(5)?;
    let endpoint_generation = u64::try_from(gen_i64.max(0)).unwrap_or(0);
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

pub(crate) fn record_dispatch_intent(
    db: &OsDb,
    intent: &DispatchIntent,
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
    write(db, |tx| {
        tx.execute(
            "INSERT INTO job_dispatch_ledger (
                job_id, request_key, dispatch_epoch, pool_id, endpoint_id,
                endpoint_generation, driver_id, remote_job_id, status,
                output_rel_path, created_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 'submitting', ?8, ?9, ?9)",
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
        })
    })
}

pub(crate) fn record_dispatch_accepted(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    remote_job_id: &str,
    now_ms: i64,
) -> Result<(), PoolError> {
    if remote_job_id.trim().is_empty() {
        return Err(PoolError::Storage(
            "remote_job_id must not be empty when accepting dispatch".into(),
        ));
    }
    let changed = write(db, |tx| {
        Ok(tx.execute(
            "UPDATE job_dispatch_ledger
             SET remote_job_id = ?1, status = 'accepted', updated_at_ms = ?2
             WHERE job_id = ?3 AND dispatch_epoch = ?4 AND status IN ('submitting', 'accepted')",
            params![remote_job_id, now_ms, job_id, dispatch_epoch],
        )?)
    })?;
    if changed == 0 {
        return Err(PoolError::Storage(format!(
            "cannot accept dispatch `{job_id}` (epoch {dispatch_epoch}): missing, epoch mismatch, or already terminal"
        )));
    }
    Ok(())
}

pub(crate) fn record_dispatch_completed(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    output_rel_path: Option<&str>,
    now_ms: i64,
) -> Result<(), PoolError> {
    let changed = write(db, |tx| {
        Ok(tx.execute(
            "UPDATE job_dispatch_ledger
             SET status = 'completed',
                 output_rel_path = COALESCE(?1, output_rel_path),
                 updated_at_ms = ?2
             WHERE job_id = ?3 AND dispatch_epoch = ?4 AND status IN ('submitting', 'accepted')",
            params![output_rel_path, now_ms, job_id, dispatch_epoch],
        )?)
    })?;
    if changed == 0 {
        return Err(PoolError::Storage(format!(
            "cannot complete dispatch `{job_id}` (epoch {dispatch_epoch}): missing, epoch mismatch, or already terminal"
        )));
    }
    Ok(())
}

pub(crate) fn mark_dispatch_ambiguous(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    now_ms: i64,
) -> Result<bool, PoolError> {
    write(db, |tx| {
        let changed = tx.execute(
            "UPDATE job_dispatch_ledger
             SET status = 'ambiguous', updated_at_ms = ?1
             WHERE job_id = ?2 AND dispatch_epoch = ?3",
            params![now_ms, job_id, dispatch_epoch],
        )?;
        Ok(changed > 0)
    })
}

pub(crate) fn mark_dispatch_failed_if_submitting(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    now_ms: i64,
) -> Result<(), PoolError> {
    write(db, |tx| {
        tx.execute(
            "UPDATE job_dispatch_ledger
             SET status = 'failed', updated_at_ms = ?1
             WHERE job_id = ?2 AND dispatch_epoch = ?3 AND status = 'submitting'",
            params![now_ms, job_id, dispatch_epoch],
        )?;
        Ok(())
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

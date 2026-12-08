//! Persistent per-key monotonic lease generation fencing for `resource_leases`.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::{DbError, ResourceLease};

/// Outcome of releasing a generation-fenced lease row in SQLite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseReleaseOutcome {
    /// Matching lease row was deleted.
    Deleted,
    /// Lease row was already absent or superseded by a newer generation/acquisition.
    AlreadyGoneOrSuperseded,
}

/// Ensures `0012_lease_generation` schema objects exist idempotently.
///
/// # Errors
///
/// Returns [`DbError`] if inspecting or migrating SQLite schema fails.
pub fn ensure_lease_generation_schema(conn: &Connection) -> Result<(), DbError> {
    let mut has_column = false;
    let mut stmt = conn.prepare("PRAGMA table_info(resource_leases)")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == "lease_generation" {
            has_column = true;
            break;
        }
    }
    drop(rows);
    drop(stmt);
    if !has_column {
        conn.execute_batch(
            "ALTER TABLE resource_leases ADD COLUMN lease_generation INTEGER NOT NULL DEFAULT 1;",
        )?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS resource_lease_seq (
           lease_key TEXT PRIMARY KEY,
           next_generation INTEGER NOT NULL CHECK (next_generation >= 1)
         );",
    )?;
    Ok(())
}

/// Allocates and persists the next monotonic generation for `lease_key`.
///
/// # Errors
///
/// Returns [`DbError`] if SQLite fails.
pub fn allocate_next_lease_generation(
    tx: &Transaction<'_>,
    lease_key: &str,
) -> Result<i64, DbError> {
    tx.execute(
        "INSERT INTO resource_lease_seq(lease_key, next_generation)
         VALUES (?1, 2)
         ON CONFLICT(lease_key) DO UPDATE SET
           next_generation = resource_lease_seq.next_generation + 1",
        [lease_key],
    )?;
    let next: i64 = tx.query_row(
        "SELECT next_generation FROM resource_lease_seq WHERE lease_key = ?1",
        [lease_key],
        |row| row.get(0),
    )?;
    Ok(next - 1)
}

/// Inserts or takes over an expired lease row while persisting `generation`.
///
/// # Errors
///
/// Returns [`DbError`] if SQLite fails.
pub fn upsert_lease_with_generation(
    tx: &Transaction<'_>,
    lease: &ResourceLease,
    generation: i64,
) -> Result<bool, DbError> {
    let changed = tx.execute(
        "INSERT INTO resource_leases
            (lease_key, holder_thread, studio_id, acquired_at_ms, heartbeat_at_ms, expires_at_ms, lease_generation)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(lease_key) DO UPDATE SET
            holder_thread = excluded.holder_thread,
            studio_id = excluded.studio_id,
            acquired_at_ms = excluded.acquired_at_ms,
            heartbeat_at_ms = excluded.heartbeat_at_ms,
            expires_at_ms = excluded.expires_at_ms,
            lease_generation = excluded.lease_generation
         WHERE resource_leases.expires_at_ms <= excluded.acquired_at_ms",
        params![
            lease.lease_key,
            lease.holder_thread,
            lease.studio_id,
            lease.acquired_at_ms,
            lease.heartbeat_at_ms,
            lease.expires_at_ms,
            generation,
        ],
    )?;
    Ok(changed == 1)
}

/// Verifies that `lease_key` is still held by `holder_thread` at `expected_generation` and unexpired.
///
/// # Errors
///
/// Returns [`DbError`] if SQLite fails.
pub fn verify_lease_generation(
    conn: &Connection,
    lease_key: &str,
    holder_thread: &str,
    expected_generation: i64,
    now_ms: i64,
) -> Result<bool, DbError> {
    let row: Option<(String, i64, i64)> = conn
        .query_row(
            "SELECT holder_thread, lease_generation, expires_at_ms
             FROM resource_leases
             WHERE lease_key = ?1",
            [lease_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(row.is_some_and(|(owner, lease_gen, expires)| {
        owner == holder_thread && lease_gen == expected_generation && expires > now_ms
    }))
}

/// Renews a lease row only if `holder_thread`, `acquired_at_ms`, and `generation` still match.
///
/// # Errors
///
/// Returns [`DbError`] if SQLite fails.
pub fn renew_lease_with_generation(
    conn: &Connection,
    lease: &ResourceLease,
    generation: i64,
    now_ms: i64,
    expires_at_ms: i64,
) -> Result<bool, DbError> {
    let changed = conn.execute(
        "UPDATE resource_leases
         SET heartbeat_at_ms = ?4, expires_at_ms = ?5
         WHERE lease_key = ?1
           AND holder_thread = ?2
           AND acquired_at_ms = ?3
           AND lease_generation = ?6
           AND heartbeat_at_ms <= ?4
           AND expires_at_ms > ?4
           AND ?5 > ?4
           AND ?5 >= expires_at_ms",
        params![
            lease.lease_key,
            lease.holder_thread,
            lease.acquired_at_ms,
            now_ms,
            expires_at_ms,
            generation,
        ],
    )?;
    Ok(changed == 1)
}

/// Deletes a lease row only if its `holder_thread`, `acquired_at_ms`, and `generation` still match.
///
/// # Errors
///
/// Returns [`DbError`] if SQLite fails.
pub fn release_lease_with_generation(
    conn: &Connection,
    lease: &ResourceLease,
    generation: i64,
) -> Result<LeaseReleaseOutcome, DbError> {
    let changed = conn.execute(
        "DELETE FROM resource_leases
         WHERE lease_key = ?1
           AND holder_thread = ?2
           AND acquired_at_ms = ?3
           AND lease_generation = ?4",
        params![
            lease.lease_key,
            lease.holder_thread,
            lease.acquired_at_ms,
            generation,
        ],
    )?;
    if changed == 1 {
        Ok(LeaseReleaseOutcome::Deleted)
    } else {
        Ok(LeaseReleaseOutcome::AlreadyGoneOrSuperseded)
    }
}

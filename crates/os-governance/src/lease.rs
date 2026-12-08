//! SQLite-backed concurrency leases.
//!
//! The default heartbeat cadence is 10 seconds and the default lease TTL is
//! 30 seconds. A lease can be taken over by another thread only after
//! `expires_at_ms` has elapsed.

use async_trait::async_trait;
use os_core::OsError;
use os_db::{
    OsDb,
    rusqlite::{self, Connection, OptionalExtension},
};

use crate::util::{normalize_ttl, now_ms};
use crate::{LeaseManager, ResourceLease};

pub const DEFAULT_LEASE_HEARTBEAT_MS: i64 = 10_000;
pub const DEFAULT_LEASE_TTL_MS: i64 = 30_000;
pub const LEASE_HEARTBEAT_INTERVAL_MS: i64 = DEFAULT_LEASE_HEARTBEAT_MS;
pub const LEASE_DEFAULT_TTL_MS: i64 = DEFAULT_LEASE_TTL_MS;

/// Use the same scoped key when acquiring, renewing, and releasing a lease.
pub fn scoped_lease_key(studio_id: &str, workspace_id: &str, raw_key: &str) -> String {
    let prefix = format!("{studio_id}:{workspace_id}:");
    if raw_key.starts_with(&prefix) {
        raw_key.to_owned()
    } else {
        prefix + raw_key
    }
}

const SELECT_LEASE_SQL: &str = r#"
SELECT lease_key, holder_thread, studio_id, acquired_at_ms, heartbeat_at_ms, expires_at_ms, lease_generation
  FROM resource_leases
 WHERE lease_key = ?1
"#;

/// Atomically inserts a new lease or updates an expired lease. The update is
/// skipped when a different thread still owns a live lease, giving the caller
/// a single-statement compare-and-swap.
const ACQUIRE_LEASE_SQL: &str = r#"
INSERT INTO resource_leases
    (lease_key, holder_thread, studio_id, acquired_at_ms, heartbeat_at_ms, expires_at_ms, lease_generation)
VALUES
    (?1, ?2, ?3, ?4, ?4, ?5, ?6)
ON CONFLICT(lease_key) DO UPDATE SET
    lease_generation = excluded.lease_generation,
    holder_thread = excluded.holder_thread,
    studio_id = excluded.studio_id,
    acquired_at_ms = excluded.acquired_at_ms,
    heartbeat_at_ms = excluded.heartbeat_at_ms,
    expires_at_ms = excluded.expires_at_ms
WHERE expires_at_ms <= ?4
"#;

const RELEASE_LEASE_SQL: &str = r#"
DELETE FROM resource_leases
 WHERE lease_key = ?1
   AND holder_thread = ?2 AND lease_generation = 1
"#;

const RELEASE_ALL_SQL: &str = r#"
DELETE FROM resource_leases
 WHERE holder_thread = ?1
"#;

fn load_lease(conn: &Connection, lease_key: &str) -> rusqlite::Result<Option<ResourceLease>> {
    conn.query_row(SELECT_LEASE_SQL, (lease_key,), |row| {
        Ok(ResourceLease {
            lease_generation: row.get(6)?,
            lease_key: row.get(0)?,
            holder_thread: row.get(1)?,
            studio_id: row.get(2)?,
            acquired_at_ms: row.get(3)?,
            heartbeat_at_ms: row.get(4)?,
            expires_at_ms: row.get(5)?,
        })
    })
    .optional()
}

#[derive(Clone)]
pub struct SqliteLeaseManager {
    db: OsDb,
    heartbeat_interval_ms: i64,
    default_ttl_ms: i64,
}

impl SqliteLeaseManager {
    pub fn new(db: OsDb) -> Self {
        Self::with_defaults(db, DEFAULT_LEASE_HEARTBEAT_MS, DEFAULT_LEASE_TTL_MS)
    }

    pub fn open(db: OsDb) -> Self {
        Self::new(db)
    }

    /// Configure the manager's default heartbeat cadence and TTL. Non-positive
    /// values fall back to the crate defaults.
    pub fn with_defaults(db: OsDb, heartbeat_interval_ms: i64, default_ttl_ms: i64) -> Self {
        Self {
            db,
            heartbeat_interval_ms: crate::util::normalize_interval(
                heartbeat_interval_ms,
                DEFAULT_LEASE_HEARTBEAT_MS,
            ),
            default_ttl_ms: normalize_ttl(default_ttl_ms, DEFAULT_LEASE_TTL_MS),
        }
    }

    pub fn with_ttl(db: OsDb, default_ttl_ms: i64) -> Self {
        Self::with_defaults(db, DEFAULT_LEASE_HEARTBEAT_MS, default_ttl_ms)
    }

    pub fn with_heartbeat_interval(db: OsDb, heartbeat_interval_ms: i64) -> Self {
        Self::with_defaults(db, heartbeat_interval_ms, DEFAULT_LEASE_TTL_MS)
    }

    pub fn db(&self) -> &OsDb {
        &self.db
    }

    pub fn default_heartbeat_interval_ms(&self) -> i64 {
        self.heartbeat_interval_ms
    }

    pub fn default_heartbeat_ms(&self) -> i64 {
        self.heartbeat_interval_ms
    }

    pub fn default_ttl_ms(&self) -> i64 {
        self.default_ttl_ms
    }

    pub fn get(&self, lease_key: &str) -> Result<Option<ResourceLease>, OsError> {
        if lease_key.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "lease_key must not be empty".to_string(),
            ));
        }

        Ok(self.db.with_conn(|conn| Ok(load_lease(conn, lease_key)?))?)
    }

    fn effective_ttl(&self, ttl_ms: i64) -> i64 {
        normalize_ttl(ttl_ms, self.default_ttl_ms)
    }
}

#[async_trait]
impl LeaseManager for SqliteLeaseManager {
    async fn acquire(
        &self,
        lease_key: &str,
        holder_thread: &str,
        studio_id: &str,
        ttl_ms: i64,
    ) -> Result<ResourceLease, OsError> {
        if lease_key.trim().is_empty()
            || holder_thread.trim().is_empty()
            || studio_id.trim().is_empty()
        {
            return Err(OsError::InvalidArgument(
                "lease_key, holder_thread and studio_id must not be empty".to_string(),
            ));
        }

        let ttl_ms = self.effective_ttl(ttl_ms);
        let key = lease_key.to_owned();
        let holder = holder_thread.to_owned();
        let studio = studio_id.to_owned();

        let (changed, lease) = self
            .db
            .write_async(move |tx| {
                let now = now_ms();
                let expires_at_ms = now.saturating_add(ttl_ms);
                let generation = os_db::lease_generation::allocate_next_lease_generation(tx, &key)?;
                let changed = tx.execute(
                    ACQUIRE_LEASE_SQL,
                    (&key, &holder, &studio, now, expires_at_ms, generation),
                )?;
                Ok((changed, load_lease(tx, &key)?))
            })
            .await?;

        if changed == 0 {
            let detail = match lease {
                Some(existing) => format!(
                    "lease `{lease_key}` is held by thread `{}` until {}",
                    existing.holder_thread, existing.expires_at_ms
                ),
                None => format!("lease `{lease_key}` could not be acquired"),
            };
            return Err(OsError::Conflict(format!("LEASE_CONFLICT: {detail}")));
        }

        lease.ok_or_else(|| {
            OsError::Storage(format!(
                "LEASE_STORAGE_CORRUPT: lease `{lease_key}` disappeared after acquire"
            ))
        })
    }

    async fn renew(&self, lease: &ResourceLease, ttl_ms: i64) -> Result<(), OsError> {
        let generation = i64::try_from(lease.lease_generation)
            .map_err(|_| OsError::InvalidArgument("invalid lease generation".into()))?;
        let row = os_db::ResourceLease::from(lease);
        let ttl = self.effective_ttl(ttl_ms);
        let changed = self
            .db
            .write_async(move |tx| {
                let now = now_ms();
                os_db::lease_generation::renew_lease_with_generation(
                    tx,
                    &row,
                    generation,
                    now,
                    now.saturating_add(ttl),
                )
            })
            .await?;
        if changed {
            Ok(())
        } else {
            Err(OsError::Conflict("lease expired or superseded".into()))
        }
    }

    async fn release_handle(&self, lease: &ResourceLease) -> Result<(), OsError> {
        let generation = i64::try_from(lease.lease_generation)
            .map_err(|_| OsError::InvalidArgument("invalid lease generation".into()))?;
        let row = os_db::ResourceLease::from(lease);
        let outcome = self
            .db
            .write_async(move |tx| {
                os_db::lease_generation::release_lease_with_generation(tx, &row, generation)
            })
            .await?;
        if outcome == os_db::lease_generation::LeaseReleaseOutcome::Deleted {
            Ok(())
        } else {
            Err(OsError::Conflict("lease superseded or released".into()))
        }
    }

    async fn release_all_for_thread(&self, holder_thread: &str) -> Result<usize, OsError> {
        if holder_thread.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "holder_thread must not be empty".to_string(),
            ));
        }

        let holder = holder_thread.to_owned();
        Ok(self
            .db
            .write_async(move |tx| Ok(tx.execute(RELEASE_ALL_SQL, (holder,))?))
            .await?)
    }
}

impl SqliteLeaseManager {
    /// Compatibility for a first acquisition. Reacquisitions require the original
    /// handle so a delayed key-only release cannot affect a later generation.
    pub async fn release(&self, lease_key: &str, holder_thread: &str) -> Result<(), OsError> {
        if lease_key.trim().is_empty() || holder_thread.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "lease_key and holder_thread must not be empty".to_string(),
            ));
        }

        let key = lease_key.to_owned();
        let holder = holder_thread.to_owned();
        self.db
            .write_async(move |tx| {
                if tx.execute(RELEASE_LEASE_SQL, (&key, &holder))? > 0 {
                    return Ok(Ok(()));
                }
                let error = match load_lease(tx, &key)? {
                    None => OsError::NotFound(format!("LEASE_NOT_FOUND: lease `{key}`")),
                    Some(existing) => OsError::Conflict(format!(
                        "LEASE_CONFLICT: lease `{key}` is held by thread `{}`",
                        existing.holder_thread
                    )),
                };
                Ok(Err(error))
            })
            .await?
    }
}

//! SQLite-backed concurrency leases.
//!
//! The default heartbeat cadence is 10 seconds and the default lease TTL is
//! 30 seconds, matching the migration comment in `0001_init.sql`. A lease can
//! be taken over by another thread only after `expires_at_ms` has elapsed.

use async_trait::async_trait;
use os_core::OsError;
use os_db::OsDb;

use crate::util::{normalize_ttl, now_ms};
use crate::{LeaseManager, ResourceLease};

pub const DEFAULT_LEASE_HEARTBEAT_MS: i64 = 10_000;
pub const DEFAULT_LEASE_TTL_MS: i64 = 30_000;
pub const LEASE_HEARTBEAT_INTERVAL_MS: i64 = DEFAULT_LEASE_HEARTBEAT_MS;
pub const LEASE_DEFAULT_TTL_MS: i64 = DEFAULT_LEASE_TTL_MS;

const SELECT_LEASE_SQL: &str = r#"
SELECT lease_key, holder_thread, studio_id, acquired_at_ms, heartbeat_at_ms, expires_at_ms
  FROM resource_leases
 WHERE lease_key = ?1
"#;

/// Atomically inserts a new lease or updates an expired lease. The update is
/// skipped when a different thread still owns a live lease, giving the caller
/// a single-statement compare-and-swap.
const ACQUIRE_LEASE_SQL: &str = r#"
INSERT INTO resource_leases
    (lease_key, holder_thread, studio_id, acquired_at_ms, heartbeat_at_ms, expires_at_ms)
VALUES
    (?1, ?2, ?3, ?4, ?4, ?5)
ON CONFLICT(lease_key) DO UPDATE SET
    holder_thread = excluded.holder_thread,
    studio_id = excluded.studio_id,
    acquired_at_ms = CASE
        WHEN expires_at_ms <= ?4 THEN excluded.acquired_at_ms
        ELSE acquired_at_ms
    END,
    heartbeat_at_ms = excluded.heartbeat_at_ms,
    expires_at_ms = excluded.expires_at_ms
WHERE expires_at_ms <= ?4
   OR holder_thread = ?2
"#;

const HEARTBEAT_LEASE_SQL: &str = r#"
UPDATE resource_leases
   SET heartbeat_at_ms = ?1,
       expires_at_ms = ?2
 WHERE lease_key = ?3
   AND holder_thread = ?4
   AND expires_at_ms > ?5
"#;

const RELEASE_LEASE_SQL: &str = r#"
DELETE FROM resource_leases
 WHERE lease_key = ?1
   AND holder_thread = ?2
"#;

const RELEASE_ALL_SQL: &str = r#"
DELETE FROM resource_leases
 WHERE holder_thread = ?1
"#;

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

        self.db
            .with_conn(|conn| {
                let mut statement = conn.prepare(SELECT_LEASE_SQL)?;
                let mut rows = statement.query((lease_key,))?;
                if let Some(row) = rows.next()? {
                    Ok(Some(ResourceLease {
                        lease_key: row.get(0)?,
                        holder_thread: row.get(1)?,
                        studio_id: row.get(2)?,
                        acquired_at_ms: row.get(3)?,
                        heartbeat_at_ms: row.get(4)?,
                        expires_at_ms: row.get(5)?,
                    }))
                } else {
                    Ok(None)
                }
            })
            .map_err(OsError::from)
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
        let now = now_ms();
        let expires_at_ms = now.saturating_add(ttl_ms);

        let changed = self
            .db
            .with_conn(|conn| {
                let changed = conn.execute(
                    ACQUIRE_LEASE_SQL,
                    (lease_key, holder_thread, studio_id, now, expires_at_ms),
                )?;
                Ok(changed)
            })
            .map_err(OsError::from)?;

        if changed == 0 {
            let detail = match self.get(lease_key)? {
                Some(existing) => format!(
                    "lease `{lease_key}` is held by thread `{}` until {}",
                    existing.holder_thread, existing.expires_at_ms
                ),
                None => format!("lease `{lease_key}` could not be acquired"),
            };
            return Err(OsError::Conflict(format!("LEASE_CONFLICT: {detail}")));
        }

        self.get(lease_key)?.ok_or_else(|| {
            OsError::Storage(format!(
                "LEASE_STORAGE_CORRUPT: lease `{lease_key}` disappeared after acquire"
            ))
        })
    }

    async fn heartbeat(
        &self,
        lease_key: &str,
        holder_thread: &str,
        ttl_ms: i64,
    ) -> Result<(), OsError> {
        if lease_key.trim().is_empty() || holder_thread.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "lease_key and holder_thread must not be empty".to_string(),
            ));
        }

        let ttl_ms = self.effective_ttl(ttl_ms);
        let now = now_ms();
        let expires_at_ms = now.saturating_add(ttl_ms);

        let changed = self
            .db
            .with_conn(|conn| {
                let changed = conn.execute(
                    HEARTBEAT_LEASE_SQL,
                    (now, expires_at_ms, lease_key, holder_thread, now),
                )?;
                Ok(changed)
            })
            .map_err(OsError::from)?;

        if changed > 0 {
            return Ok(());
        }

        match self.get(lease_key)? {
            None => Err(OsError::NotFound(format!(
                "LEASE_NOT_FOUND: lease `{lease_key}`"
            ))),
            Some(existing) if existing.holder_thread != holder_thread => {
                Err(OsError::Conflict(format!(
                    "LEASE_CONFLICT: lease `{lease_key}` is held by thread `{}`",
                    existing.holder_thread
                )))
            }
            Some(existing) => Err(OsError::Conflict(format!(
                "LEASE_CONFLICT: lease `{lease_key}` expired at {} and must be reacquired",
                existing.expires_at_ms
            ))),
        }
    }

    async fn release(&self, lease_key: &str, holder_thread: &str) -> Result<(), OsError> {
        if lease_key.trim().is_empty() || holder_thread.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "lease_key and holder_thread must not be empty".to_string(),
            ));
        }

        let changed = self
            .db
            .with_conn(|conn| {
                let changed = conn.execute(RELEASE_LEASE_SQL, (lease_key, holder_thread))?;
                Ok(changed)
            })
            .map_err(OsError::from)?;

        if changed > 0 {
            return Ok(());
        }

        match self.get(lease_key)? {
            None => Err(OsError::NotFound(format!(
                "LEASE_NOT_FOUND: lease `{lease_key}`"
            ))),
            Some(existing) => Err(OsError::Conflict(format!(
                "LEASE_CONFLICT: lease `{lease_key}` is held by thread `{}`",
                existing.holder_thread
            ))),
        }
    }

    async fn release_all_for_thread(&self, holder_thread: &str) -> Result<usize, OsError> {
        if holder_thread.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "holder_thread must not be empty".to_string(),
            ));
        }

        self.db
            .with_conn(|conn| {
                let changed = conn.execute(RELEASE_ALL_SQL, (holder_thread,))?;
                Ok(changed)
            })
            .map_err(OsError::from)
    }
}

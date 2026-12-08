//! SQLite WAL database engine, schema migrations, and typed persistence layer.

pub use rusqlite;

#[macro_use]
mod records;
mod catalog;
mod governance;
mod json;
pub mod lease_generation;
mod ledger;
mod mcn;
mod org;
mod playbooks;
mod threads;
pub use json::{row_optional_valid_json, row_valid_json, validate_json, validate_optional_json};
pub use mcn::AccountBudgetUpdate;
pub use playbooks::RoleBindingRows;
pub use records::*;

#[cfg(test)]
mod tests;

use os_core::OsError;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use std::cell::RefCell;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub const SCHEMA_SQL: &str = include_str!("../migrations/0001_schema.sql");
pub const SEED_DEFAULTS_SQL: &str = include_str!("../migrations/0002_seed_defaults.sql");
pub const ASSETS_BROWSER_GUARDRAILS_SQL: &str =
    include_str!("../migrations/0003_assets_browser_guardrails.sql");
pub const POOL_STRATEGIES_AND_TURN_RECOVERY_SQL: &str =
    include_str!("../migrations/0004_pool_strategies_and_turn_recovery.sql");
pub const DEPARTMENTS_AND_EMPLOYEES_SQL: &str =
    include_str!("../migrations/0005_departments_and_employees.sql");
pub const EXTENSIBLE_STUDIOS_AND_INTEGRITY_SQL: &str =
    include_str!("../migrations/0006_extensible_studios_and_integrity.sql");
pub const RUNTIME_DISPATCH_AND_SCHEDULER_LEDGER_SQL: &str =
    include_str!("../migrations/0007_runtime_dispatch_and_scheduler_ledger.sql");
pub const DISPATCH_LEASE_AND_CLEANUP_JOBS_SQL: &str =
    include_str!("../migrations/0008_dispatch_lease_and_cleanup_jobs.sql");
pub const CLEANUP_QUARANTINE_AND_QUOTA_KEYS_SQL: &str =
    include_str!("../migrations/0009_cleanup_quarantine_and_quota_keys.sql");
pub const ENDPOINT_GENERATION_SQL: &str =
    include_str!("../migrations/0010_endpoint_generation.sql");
pub const CONFIG_VERSION_AND_OVERRIDES_SQL: &str =
    include_str!("../migrations/0011_config_version_and_overrides.sql");
pub const LEASE_GENERATION_SQL: &str = include_str!("../migrations/0012_lease_generation.sql");
pub const MEDIA_DISPATCH_IDEMPOTENCY_SQL: &str =
    include_str!("../migrations/0013_media_dispatch_idempotency.sql");

const MIGRATIONS: &[(i64, &str, &str)] = &[
    (1, "0001_schema.sql", SCHEMA_SQL),
    (2, "0002_seed_defaults.sql", SEED_DEFAULTS_SQL),
    (
        3,
        "0003_assets_browser_guardrails.sql",
        ASSETS_BROWSER_GUARDRAILS_SQL,
    ),
    (
        4,
        "0004_pool_strategies_and_turn_recovery.sql",
        POOL_STRATEGIES_AND_TURN_RECOVERY_SQL,
    ),
    (
        5,
        "0005_departments_and_employees.sql",
        DEPARTMENTS_AND_EMPLOYEES_SQL,
    ),
    (
        6,
        "0006_extensible_studios_and_integrity.sql",
        EXTENSIBLE_STUDIOS_AND_INTEGRITY_SQL,
    ),
    (
        7,
        "0007_runtime_dispatch_and_scheduler_ledger.sql",
        RUNTIME_DISPATCH_AND_SCHEDULER_LEDGER_SQL,
    ),
    (
        8,
        "0008_dispatch_lease_and_cleanup_jobs.sql",
        DISPATCH_LEASE_AND_CLEANUP_JOBS_SQL,
    ),
    (
        9,
        "0009_cleanup_quarantine_and_quota_keys.sql",
        CLEANUP_QUARANTINE_AND_QUOTA_KEYS_SQL,
    ),
    (10, "0010_endpoint_generation.sql", ENDPOINT_GENERATION_SQL),
    (
        11,
        "0011_config_version_and_overrides.sql",
        CONFIG_VERSION_AND_OVERRIDES_SQL,
    ),
    (12, "0012_lease_generation.sql", LEASE_GENERATION_SQL),
    (
        13,
        "0013_media_dispatch_idempotency.sql",
        MEDIA_DISPATCH_IDEMPOTENCY_SQL,
    ),
];

#[non_exhaustive]
#[derive(Debug, Error)]
pub enum DbError {
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid data: {0}")]
    InvalidData(String),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("lock poisoned")]
    LockPoisoned,
    #[error("operation cancelled")]
    Cancelled,
}

impl From<DbError> for OsError {
    fn from(value: DbError) -> Self {
        match value {
            DbError::Conflict(message) => OsError::Conflict(message),
            DbError::Cancelled => OsError::Conflict("database operation cancelled".into()),
            other => OsError::Storage(other.to_string()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct DbConfig {
    pub path: PathBuf,
    pub busy_timeout_ms: u32,
}

impl DbConfig {
    pub fn file(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            busy_timeout_ms: 5_000,
        }
    }

    pub fn with_busy_timeout_ms(mut self, busy_timeout_ms: u32) -> Self {
        self.busy_timeout_ms = busy_timeout_ms;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn busy_timeout_ms(&self) -> u32 {
        self.busy_timeout_ms
    }
}

#[derive(Clone)]
pub struct OsDb {
    conn: Arc<Mutex<Connection>>,
    attention_wakeup: Arc<Notify>,
}

impl fmt::Debug for OsDb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OsDb").finish_non_exhaustive()
    }
}

thread_local! {
    static ACTIVE_DB_CONNS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

struct ReentrancyGuard(usize);

impl ReentrancyGuard {
    fn enter(conn: &Arc<Mutex<Connection>>) -> Result<Self, DbError> {
        let ptr = Arc::as_ptr(conn) as usize;
        let reentrant = ACTIVE_DB_CONNS.with(|active| {
            let mut list = active.borrow_mut();
            if list.contains(&ptr) {
                true
            } else {
                list.push(ptr);
                false
            }
        });
        if reentrant {
            debug_assert!(
                !reentrant,
                "reentrant OsDb call on the same connection mutex would deadlock"
            );
            return Err(DbError::Conflict(
                "reentrant OsDb call on the same connection mutex".into(),
            ));
        }
        Ok(Self(ptr))
    }
}

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        ACTIVE_DB_CONNS.with(|active| {
            let mut list = active.borrow_mut();
            if let Some(pos) = list.iter().rposition(|&p| p == self.0) {
                list.swap_remove(pos);
            }
        });
    }
}

fn select_rows<T>(
    conn: &Connection,
    sql: &str,
    parameters: impl rusqlite::Params,
    read: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    conn.prepare(sql)?.query_map(parameters, read)?.collect()
}

fn attention_outbox_max_seq(tx: &Transaction<'_>) -> Result<i64, DbError> {
    match tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM attention_outbox",
        [],
        |row| row.get(0),
    ) {
        Ok(seq) => Ok(seq),
        Err(rusqlite::Error::SqliteFailure(_, Some(msg))) if msg.contains("no such table") => Ok(0),
        Err(err) => Err(err.into()),
    }
}

impl OsDb {
    fn select<T>(
        &self,
        sql: &str,
        parameters: impl rusqlite::Params,
        read: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, DbError> {
        self.with_conn(|conn| Ok(select_rows(conn, sql, parameters, read)?))
    }

    pub fn open(config: &DbConfig) -> Result<Self, DbError> {
        os_core::path_guard::validate_db_path(&config.path)
            .map_err(|err| DbError::InvalidData(err.to_string()))?;
        if let Some(parent) = config
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&config.path)?;
        Self::init_connection(conn, config.busy_timeout_ms)
    }

    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn, 5_000)
    }

    /// Opens an existing on-disk database in strictly read-only mode without creating directories,
    /// opening WAL journals, or executing migrations. Returns `Ok(None)` if `path` does not exist.
    pub fn open_read_only_existing(path: &std::path::Path) -> Result<Option<Connection>, DbError> {
        os_core::path_guard::validate_db_path(path)
            .map_err(|err| DbError::InvalidData(err.to_string()))?;
        if !path.exists() {
            return Ok(None);
        }
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.pragma_update(None, "query_only", "ON")?;
        Ok(Some(conn))
    }

    fn init_connection(conn: Connection, busy_timeout_ms: u32) -> Result<Self, DbError> {
        // Configure busy_timeout before WAL pragma so concurrent opens wait instead of failing immediately.
        conn.pragma_update(None, "busy_timeout", busy_timeout_ms)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            attention_wakeup: Arc::new(Notify::new()),
        };
        db.migrate_idempotent()?;
        Ok(db)
    }

    pub fn migrate_idempotent(&self) -> Result<(), DbError> {
        self.write_transaction(|tx| {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS schema_migrations (
                    version INTEGER PRIMARY KEY,
                    name TEXT NOT NULL,
                    applied_at_ms INTEGER NOT NULL
                );",
            )?;
            for &(version, name, sql) in MIGRATIONS {
                let applied: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=?1)",
                    [version],
                    |row| row.get(0),
                )?;
                if !applied {
                    tx.execute_batch(sql)?;
                    if version == 9 {
                        let mut stmt = tx.prepare(
                            "SELECT thread_id FROM cleanup_jobs WHERE logical_key IS NULL",
                        )?;
                        let ids = stmt
                            .query_map([], |r| r.get::<_, String>(0))?
                            .collect::<Result<Vec<_>, _>>()?;
                        for id in ids {
                            let hash = os_core::locks::sha256_hex(id.as_bytes());
                            tx.execute(
                                "UPDATE cleanup_jobs SET logical_key=?2 WHERE thread_id=?1",
                                params![id, format!("browser_captures/~{hash}")],
                            )?;
                        }
                    }
                    tx.execute(
                        "INSERT INTO schema_migrations(version, name, applied_at_ms)
                         VALUES (?1, ?2, CAST(unixepoch('subsec') * 1000 AS INTEGER))",
                        params![version, name],
                    )?;
                }
            }
            Ok(())
        })
    }

    pub fn seed_playbook_defaults(&self) -> Result<(), DbError> {
        self.write_transaction(|tx| Ok(tx.execute_batch(SEED_DEFAULTS_SQL)?))
    }

    /// Run a closure inside an `IMMEDIATE` write transaction and selectively wake
    /// the attention outbox consumer only if new `attention_outbox` rows were committed.
    ///
    /// Nested calls onto the same [`OsDb`] instance from inside `f` are forbidden; use the
    /// supplied `&Transaction` directly.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`] if the connection mutex is poisoned,
    /// [`DbError::Conflict`] on reentrant access to the same instance, or any
    /// error returned by SQLite or `f` (rolling back the transaction without wakeup).
    pub fn write_transaction<T>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let _reentrancy = ReentrancyGuard::enter(&self.conn)?;
        let mut guard = self.conn.lock().map_err(|_| DbError::LockPoisoned)?;
        let tx = guard.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let outbox_before = attention_outbox_max_seq(&tx)?;
        let value = f(&tx)?;
        let outbox_after = attention_outbox_max_seq(&tx)?;
        tx.commit()?;
        drop(guard);
        if outbox_after > outbox_before {
            self.notify_attention_wakeup();
        }
        Ok(value)
    }

    pub(crate) fn read_transaction<T>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let value = f(&tx)?;
            tx.commit()?;
            Ok(value)
        })
    }

    /// Share a wakeup signal with the outbox consumer. Drain the outbox on startup.
    pub fn subscribe_attention_wakeup(&self) -> Arc<Notify> {
        Arc::clone(&self.attention_wakeup)
    }

    /// Signal the outbox consumer after committing writes through a raw connection.
    pub fn notify_attention_wakeup(&self) {
        self.attention_wakeup.notify_one();
    }

    /// Hold the shared connection mutex for the closure.
    ///
    /// Callers MUST use the supplied `&Connection` for nested queries, since invoking
    /// another `OsDb` method on the same instance would re-acquire `self.conn` and
    /// trigger the reentrancy guard (or deadlock).
    pub fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let _reentrancy = ReentrancyGuard::enter(&self.conn)?;
        let guard = self.conn.lock().map_err(|_| DbError::LockPoisoned)?;
        f(&guard)
    }

    /// Run a connection operation on the blocking thread pool.
    pub async fn run<T, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
    {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.with_conn(f))
            .await
            .map_err(std::io::Error::other)?
    }

    /// Run and commit a write transaction on the blocking thread pool.
    pub async fn write_async<T, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
    {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.write_transaction(f))
            .await
            .map_err(std::io::Error::other)?
    }

    /// Run a read operation on the blocking thread pool while honoring cancellation.
    ///
    /// Checks `cancel` before spawning, before taking the connection lock, and after
    /// the blocking task completes.
    ///
    /// # Errors
    /// Returns [`DbError::Cancelled`] if `cancel` is triggered, or any database/join error.
    pub async fn run_cancellable<T, F>(
        &self,
        cancel: &CancellationToken,
        f: F,
    ) -> Result<T, DbError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
    {
        if cancel.is_cancelled() {
            return Err(DbError::Cancelled);
        }
        let db = self.clone();
        let token = cancel.clone();
        let handle = tokio::task::spawn_blocking(move || {
            if token.is_cancelled() {
                return Err(DbError::Cancelled);
            }
            let result = db.with_conn(f);
            if token.is_cancelled() {
                return Err(DbError::Cancelled);
            }
            result
        });
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DbError::Cancelled),
            joined = handle => {
                if cancel.is_cancelled() {
                    Err(DbError::Cancelled)
                } else {
                    joined.map_err(std::io::Error::other)?
                }
            }
        }
    }

    /// Run and commit a write transaction on the blocking thread pool while honoring cancellation.
    ///
    /// Checks `cancel` before spawning, before acquiring the transaction, and before committing
    /// so a cancelled write rolls back cleanly. Once `tx.commit()` is entered and succeeds, this
    /// method always returns the committed result even if `cancel` triggers concurrently.
    ///
    /// # Errors
    /// Returns [`DbError::Cancelled`] if `cancel` is triggered before commit, or any
    /// database/join error.
    pub async fn write_cancellable<T, F>(
        &self,
        cancel: &CancellationToken,
        f: F,
    ) -> Result<T, DbError>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
    {
        const PHASE_ACTIVE: u8 = 0;
        const PHASE_CANCELLED: u8 = 1;
        const PHASE_COMMITTING: u8 = 2;

        if cancel.is_cancelled() {
            return Err(DbError::Cancelled);
        }
        let db = self.clone();
        let token = cancel.clone();
        let gate = Arc::new(AtomicU8::new(PHASE_ACTIVE));
        let gate_for_task = Arc::clone(&gate);
        let handle = tokio::task::spawn_blocking(move || {
            if token.is_cancelled() || gate_for_task.load(Ordering::Acquire) == PHASE_CANCELLED {
                return Err(DbError::Cancelled);
            }
            let _reentrancy = ReentrancyGuard::enter(&db.conn)?;
            let mut guard = db.conn.lock().map_err(|_| DbError::LockPoisoned)?;
            if token.is_cancelled() || gate_for_task.load(Ordering::Acquire) == PHASE_CANCELLED {
                return Err(DbError::Cancelled);
            }
            let tx = guard.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let outbox_before = attention_outbox_max_seq(&tx)?;
            let value = f(&tx)?;
            if token.is_cancelled()
                || gate_for_task
                    .compare_exchange(
                        PHASE_ACTIVE,
                        PHASE_COMMITTING,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
            {
                return Err(DbError::Cancelled);
            }
            let outbox_after = attention_outbox_max_seq(&tx)?;
            tx.commit()?;
            drop(guard);
            if outbox_after > outbox_before {
                db.notify_attention_wakeup();
            }
            Ok(value)
        });
        tokio::pin!(handle);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                if gate
                    .compare_exchange(
                        PHASE_ACTIVE,
                        PHASE_CANCELLED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    Err(DbError::Cancelled)
                } else {
                    handle.await.map_err(std::io::Error::other)?
                }
            }
            joined = &mut handle => {
                joined.map_err(std::io::Error::other)?
            }
        }
    }

    /// Returns `true` when `thread_id` currently holds at least one unexpired resource lease.
    ///
    /// # Errors
    /// Returns [`DbError`] if the query fails or the connection lock is poisoned.
    pub fn has_active_resource_lease(&self, thread_id: &str, now_ms: i64) -> Result<bool, DbError> {
        self.with_conn(|conn| has_active_resource_lease(conn, thread_id, now_ms))
    }
}

/// Returns `true` when `thread_id` holds at least one unexpired row in `resource_leases`.
///
/// Accepts either a `Connection` or a `Transaction` (via deref coercion).
///
/// # Errors
/// Returns [`DbError::Sqlite`] if the query fails.
pub fn has_active_resource_lease(
    conn: &Connection,
    thread_id: &str,
    now_ms: i64,
) -> Result<bool, DbError> {
    let active: bool = conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM resource_leases
            WHERE holder_thread = ?1 AND expires_at_ms > ?2
        )",
        params![thread_id, now_ms],
        |row| row.get(0),
    )?;
    Ok(active)
}

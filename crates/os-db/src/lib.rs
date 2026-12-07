//! SQLite WAL database engine, schema migrations, and typed persistence layer.

pub use rusqlite;

#[macro_use]
mod records;
mod catalog;
mod governance;
mod ledger;
mod mcn;
mod playbooks;
mod threads;
pub use mcn::AccountBudgetUpdate;
pub use playbooks::RoleBindingRows;
pub use records::*;

#[cfg(test)]
mod tests;

use os_core::OsError;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::sync::Notify;

pub const SCHEMA_SQL: &str = include_str!("../migrations/0001_schema.sql");
pub const SEED_DEFAULTS_SQL: &str = include_str!("../migrations/0002_seed_defaults.sql");
pub const ASSETS_BROWSER_GUARDRAILS_SQL: &str =
    include_str!("../migrations/0003_assets_browser_guardrails.sql");
pub const POOL_STRATEGIES_AND_TURN_RECOVERY_SQL: &str =
    include_str!("../migrations/0004_pool_strategies_and_turn_recovery.sql");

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
];

#[derive(Debug, Error)]
pub enum DbError {
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("lock poisoned")]
    LockPoisoned,
}

impl From<DbError> for OsError {
    fn from(value: DbError) -> Self {
        match value {
            DbError::Conflict(message) => OsError::Conflict(message),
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
}

#[derive(Clone)]
pub struct OsDb {
    conn: Arc<Mutex<Connection>>,
    attention_wakeup: Arc<Notify>,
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
        if let Some(parent) = config.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&config.path)?;
        Self::init_connection(conn, config.busy_timeout_ms)
    }

    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn, 5_000)
    }

    fn init_connection(conn: Connection, busy_timeout_ms: u32) -> Result<Self, DbError> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", busy_timeout_ms)?;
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

    fn write_transaction<T>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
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

    /// Share a wakeup signal with the outbox consumer. Drain the outbox on startup.
    pub fn subscribe_attention_wakeup(&self) -> Arc<Notify> {
        Arc::clone(&self.attention_wakeup)
    }

    /// Signal the outbox consumer after committing writes through a raw connection.
    pub fn notify_attention_wakeup(&self) {
        self.attention_wakeup.notify_one();
    }

    /// Hold the shared connection mutex for the closure. Use the supplied connection
    /// for nested queries, since another OsDb method would acquire the same mutex.
    pub fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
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
}

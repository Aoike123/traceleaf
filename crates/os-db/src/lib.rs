//! SQLite WAL database engine, schema migrations, and typed persistence layer.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use os_core::OsError;
use rusqlite::Connection;
use thiserror::Error;

pub const INIT_SQL: &str = include_str!("../migrations/0001_init.sql");

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("lock poisoned")]
    LockPoisoned,
}

impl From<DbError> for OsError {
    fn from(value: DbError) -> Self {
        OsError::Storage(value.to_string())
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
}

impl OsDb {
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
        conn.execute_batch(INIT_SQL)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T, DbError>) -> Result<T, DbError> {
        let guard = self.conn.lock().map_err(|_| DbError::LockPoisoned)?;
        f(&guard)
    }
}

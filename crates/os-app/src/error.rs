use serde::Serialize;

/// Structured failure classification for [`AppError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    /// Transient SQLite contention (`SQLITE_BUSY` / `SQLITE_LOCKED`) that may succeed on retry.
    TransientDatabase,
    /// Permanent database failure (constraint violation, schema error, corrupt data).
    PermanentDatabase,
    /// Caller supplied invalid or missing input arguments.
    Validation,
    /// Target entity or resource does not exist.
    NotFound,
    /// Caller lacks permission for the requested action.
    Unauthorized,
    /// State or concurrency conflict that requires caller reconciliation.
    Conflict,
    /// Studio plugin execution or lifecycle failure.
    Studio,
    /// Runtime, pool, or task orchestration failure.
    Runtime,
}

/// Unified application-layer error returned by `MeridianApp` service methods.
#[derive(Debug, thiserror::Error, Serialize)]
#[serde(tag = "code", content = "message", rename_all = "snake_case")]
pub enum AppError {
    #[error("database error: {0}")]
    Database(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("studio error: {0}")]
    Studio(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("runtime error: {0}")]
    Runtime(String),
}

impl AppError {
    /// Returns the structured failure category while preserving wire-level `code`/`message` JSON.
    #[must_use]
    pub fn category(&self) -> ErrorCategory {
        match self {
            Self::Database(message) => {
                let lower = message.to_ascii_lowercase();
                if lower.contains("sqlite busy/locked")
                    || lower.contains("database is locked")
                    || lower.contains("database table is locked")
                    || lower.contains("database schema is locked")
                    || lower.contains("sqlite_busy")
                    || lower.contains("sqlite_locked")
                {
                    ErrorCategory::TransientDatabase
                } else {
                    ErrorCategory::PermanentDatabase
                }
            }
            Self::InvalidArgument(_) => ErrorCategory::Validation,
            Self::NotFound(_) => ErrorCategory::NotFound,
            Self::Unauthorized(_) => ErrorCategory::Unauthorized,
            Self::Studio(_) => ErrorCategory::Studio,
            Self::Conflict(_) => ErrorCategory::Conflict,
            Self::Runtime(_) => ErrorCategory::Runtime,
        }
    }

    /// Returns `true` when the failure stems from transient SQLite lock/busy contention.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(self.category(), ErrorCategory::TransientDatabase)
    }
}

impl From<os_db::DbError> for AppError {
    fn from(value: os_db::DbError) -> Self {
        match value {
            os_db::DbError::Conflict(message) => Self::Conflict(message),
            os_db::DbError::Sqlite(err) => Self::from(err),
            other => Self::Database(other.to_string()),
        }
    }
}

impl From<os_db::rusqlite::Error> for AppError {
    fn from(value: os_db::rusqlite::Error) -> Self {
        match &value {
            os_db::rusqlite::Error::SqliteFailure(ffi_err, _) => match ffi_err.code {
                os_db::rusqlite::ErrorCode::DatabaseBusy
                | os_db::rusqlite::ErrorCode::DatabaseLocked => {
                    Self::Database(format!("sqlite busy/locked: {value}"))
                }
                os_db::rusqlite::ErrorCode::ConstraintViolation => {
                    Self::Database(format!("sqlite constraint violation: {value}"))
                }
                _ => Self::Database(value.to_string()),
            },
            _ => Self::Database(value.to_string()),
        }
    }
}

impl From<os_core::OsError> for AppError {
    fn from(value: os_core::OsError) -> Self {
        match value {
            os_core::OsError::Conflict(message) => Self::Conflict(message),
            os_core::OsError::InvalidArgument(message) => Self::InvalidArgument(message),
            os_core::OsError::NotFound(message) => Self::NotFound(message),
            os_core::OsError::Unauthorized(message) => Self::Unauthorized(message),
            other => Self::Database(other.to_string()),
        }
    }
}

impl From<os_pool::PoolError> for AppError {
    fn from(value: os_pool::PoolError) -> Self {
        match value {
            os_pool::PoolError::Storage(message) => Self::Database(message),
            other => Self::Runtime(other.to_string()),
        }
    }
}

impl From<os_studio_sdk::StudioError> for AppError {
    fn from(value: os_studio_sdk::StudioError) -> Self {
        Self::Studio(value.to_string())
    }
}

impl From<os_runtime::RuntimeError> for AppError {
    fn from(value: os_runtime::RuntimeError) -> Self {
        match value {
            os_runtime::RuntimeError::ThreadNotFound(id) => {
                Self::NotFound(format!("thread `{id}` not found"))
            }
            os_runtime::RuntimeError::Conflict(message) => Self::Conflict(message),
            os_runtime::RuntimeError::Internal(message) => Self::Runtime(message),
        }
    }
}

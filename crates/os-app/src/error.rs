use serde::Serialize;
use serde::ser::SerializeStruct;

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
    /// Wire/API protocol framing or transport contract failure.
    Protocol,
    /// Runtime, pool, or task orchestration failure.
    Runtime,
}

/// Unified application-layer error returned by `MeridianApp` service methods.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("database error: {0}")]
    Database(String),
    #[error("database error: {message}")]
    DatabaseWithSource {
        transient: bool,
        message: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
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
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("runtime error: {0}")]
    Runtime(String),
    #[error("{message}")]
    RuntimeWithSource {
        category: ErrorCategory,
        code: &'static str,
        message: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl AppError {
    #[must_use]
    fn wire_parts(&self) -> (&'static str, &str) {
        match self {
            Self::Database(msg) | Self::DatabaseWithSource { message: msg, .. } => {
                ("database", msg)
            }
            Self::InvalidArgument(msg) => ("invalid_argument", msg),
            Self::NotFound(msg) => ("not_found", msg),
            Self::Unauthorized(msg) => ("unauthorized", msg),
            Self::Studio(msg) => ("studio", msg),
            Self::Conflict(msg) => ("conflict", msg),
            Self::Protocol(msg) => ("protocol", msg),
            Self::Runtime(msg) => ("runtime", msg),
            Self::RuntimeWithSource { code, message, .. } => (code, message),
        }
    }

    /// Returns the structured failure category while preserving wire-level `code`/`message` JSON.
    #[must_use]
    pub fn category(&self) -> ErrorCategory {
        match self {
            Self::Database(_) => ErrorCategory::PermanentDatabase,
            Self::DatabaseWithSource { transient, .. } => {
                if *transient {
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
            Self::Protocol(_) => ErrorCategory::Protocol,
            Self::Runtime(_) => ErrorCategory::Runtime,
            Self::RuntimeWithSource { category, .. } => *category,
        }
    }

    /// Returns `true` when the failure stems from transient SQLite lock/busy contention.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(self.category(), ErrorCategory::TransientDatabase)
    }

    /// Returns `true` when the failure is any database error (transient or permanent).
    #[must_use]
    pub fn is_database(&self) -> bool {
        matches!(
            self.category(),
            ErrorCategory::TransientDatabase | ErrorCategory::PermanentDatabase
        )
    }

    /// Returns `true` when the failure represents a concurrency or state conflict.
    #[must_use]
    pub fn is_conflict(&self) -> bool {
        matches!(self.category(), ErrorCategory::Conflict)
    }

    /// Rebuilds the error with a contextual message while preserving its category.
    #[must_use]
    pub fn with_detail(&self, detail: String) -> Self {
        match self.category() {
            ErrorCategory::TransientDatabase | ErrorCategory::PermanentDatabase => {
                Self::Database(detail)
            }
            ErrorCategory::Validation => Self::InvalidArgument(detail),
            ErrorCategory::NotFound => Self::NotFound(detail),
            ErrorCategory::Unauthorized => Self::Unauthorized(detail),
            ErrorCategory::Conflict => Self::Conflict(detail),
            ErrorCategory::Studio => Self::Studio(detail),
            ErrorCategory::Protocol => Self::Protocol(detail),
            ErrorCategory::Runtime => Self::Runtime(detail),
        }
    }
}

impl Serialize for AppError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (code, message) = self.wire_parts();
        let mut st = serializer.serialize_struct("AppError", 2)?;
        st.serialize_field("code", code)?;
        st.serialize_field("message", message)?;
        st.end()
    }
}

fn is_transient_sqlite_error(err: &os_db::rusqlite::Error) -> bool {
    matches!(
        err,
        os_db::rusqlite::Error::SqliteFailure(ffi_err, _)
            if matches!(
                ffi_err.code,
                os_db::rusqlite::ErrorCode::DatabaseBusy
                    | os_db::rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

fn db_error_to_app(
    value: os_db::DbError,
) -> (ErrorCategory, &'static str, bool, String, os_db::DbError) {
    match &value {
        os_db::DbError::Conflict(msg) => (
            ErrorCategory::Conflict,
            "conflict",
            false,
            msg.clone(),
            value,
        ),
        os_db::DbError::Sqlite(sqlite_err) => {
            let transient = is_transient_sqlite_error(sqlite_err);
            let category = if transient {
                ErrorCategory::TransientDatabase
            } else {
                ErrorCategory::PermanentDatabase
            };
            let msg = value.to_string();
            (category, "database", transient, msg, value)
        }
        os_db::DbError::InvalidData(msg) => (
            ErrorCategory::PermanentDatabase,
            "database",
            false,
            msg.clone(),
            value,
        ),
        _ => {
            let msg = value.to_string();
            (
                ErrorCategory::PermanentDatabase,
                "database",
                false,
                msg,
                value,
            )
        }
    }
}

impl From<os_db::DbError> for AppError {
    fn from(value: os_db::DbError) -> Self {
        match value {
            os_db::DbError::Conflict(message) => Self::Conflict(message),
            other => {
                let (_, _, transient, message, source) = db_error_to_app(other);
                Self::DatabaseWithSource {
                    transient,
                    message,
                    source: Box::new(source),
                }
            }
        }
    }
}

impl From<os_db::rusqlite::Error> for AppError {
    fn from(value: os_db::rusqlite::Error) -> Self {
        let transient = is_transient_sqlite_error(&value);
        let message = value.to_string();
        Self::DatabaseWithSource {
            transient,
            message,
            source: Box::new(value),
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
            other => Self::DatabaseWithSource {
                transient: false,
                message: other.to_string(),
                source: Box::new(other),
            },
        }
    }
}

impl From<os_pool::PoolError> for AppError {
    fn from(value: os_pool::PoolError) -> Self {
        match &value {
            os_pool::PoolError::Storage(message) => Self::DatabaseWithSource {
                transient: false,
                message: message.clone(),
                source: Box::new(value),
            },
            _ => Self::RuntimeWithSource {
                category: ErrorCategory::Runtime,
                code: "runtime",
                message: value.to_string(),
                source: Box::new(value),
            },
        }
    }
}

impl From<os_studio_sdk::StudioError> for AppError {
    fn from(value: os_studio_sdk::StudioError) -> Self {
        match &value {
            os_studio_sdk::StudioError::Validation(msg) => Self::InvalidArgument(msg.clone()),
            _ => Self::RuntimeWithSource {
                category: ErrorCategory::Studio,
                code: "studio",
                message: value.to_string(),
                source: Box::new(value),
            },
        }
    }
}

impl From<os_runtime::RuntimeError> for AppError {
    fn from(value: os_runtime::RuntimeError) -> Self {
        let (category, code, message) = match &value {
            os_runtime::RuntimeError::ThreadNotFound(id) => (
                ErrorCategory::NotFound,
                "not_found",
                format!("thread `{id}` not found"),
            ),
            os_runtime::RuntimeError::NotFound(msg) => {
                (ErrorCategory::NotFound, "not_found", msg.clone())
            }
            os_runtime::RuntimeError::Conflict(msg) => {
                (ErrorCategory::Conflict, "conflict", msg.clone())
            }
            os_runtime::RuntimeError::InvalidArgument(msg) => {
                (ErrorCategory::Validation, "invalid_argument", msg.clone())
            }
            os_runtime::RuntimeError::Unauthorized(msg) => {
                (ErrorCategory::Unauthorized, "unauthorized", msg.clone())
            }
            os_runtime::RuntimeError::Database(db_err) => match db_err {
                os_db::DbError::Conflict(msg) => (ErrorCategory::Conflict, "conflict", msg.clone()),
                os_db::DbError::Sqlite(sqlite_err) => {
                    let transient = is_transient_sqlite_error(sqlite_err);
                    (
                        if transient {
                            ErrorCategory::TransientDatabase
                        } else {
                            ErrorCategory::PermanentDatabase
                        },
                        "database",
                        db_err.to_string(),
                    )
                }
                _ => (
                    ErrorCategory::PermanentDatabase,
                    "database",
                    db_err.to_string(),
                ),
            },
            os_runtime::RuntimeError::Studio(studio_err) => match studio_err {
                os_studio_sdk::StudioError::Validation(msg) => {
                    (ErrorCategory::Validation, "invalid_argument", msg.clone())
                }
                _ => (ErrorCategory::Studio, "studio", studio_err.to_string()),
            },
            os_runtime::RuntimeError::Pool(pool_err) => match pool_err {
                os_pool::PoolError::Storage(msg) => {
                    (ErrorCategory::PermanentDatabase, "database", msg.clone())
                }
                _ => (ErrorCategory::Runtime, "runtime", pool_err.to_string()),
            },
            os_runtime::RuntimeError::Protocol(msg) => {
                (ErrorCategory::Protocol, "protocol", msg.clone())
            }
            os_runtime::RuntimeError::Internal(msg) => {
                (ErrorCategory::Runtime, "runtime", msg.clone())
            }
        };
        Self::RuntimeWithSource {
            category,
            code,
            message,
            source: Box::new(value),
        }
    }
}

use serde::Serialize;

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

impl From<os_db::DbError> for AppError {
    fn from(value: os_db::DbError) -> Self {
        match value {
            os_db::DbError::Conflict(message) => Self::Conflict(message),
            other => Self::Database(other.to_string()),
        }
    }
}

impl From<os_db::rusqlite::Error> for AppError {
    fn from(value: os_db::rusqlite::Error) -> Self {
        Self::Database(value.to_string())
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

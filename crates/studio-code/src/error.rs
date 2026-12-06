//! Structured failures for the Code Studio surface.
//!
//! Every variant maps deterministically onto a `os_studio_sdk::StudioError` so that
//! governance / runtime layers never have to string-match on free-form messages.

use os_studio_sdk::StudioError;

/// Result alias used across every `studio-code` module.
pub type CodeResult<T> = Result<T, CodeError>;

/// Hard failures raised by workspace isolation, diff/revert, path guarding and PTY.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeError {
    /// The caller supplied a syntactically or semantically invalid argument.
    InvalidArgument(String),
    /// A path was rejected by the traversal guard (`..`, UNC, NUL, absolute escape, symlink escape).
    PathViolation(String),
    /// The requested file / worktree / branch does not exist.
    NotFound(String),
    /// The target already exists and the operation refused to clobber it.
    Conflict(String),
    /// A `git` invocation returned a non-zero status.
    Git(String),
    /// A file system operation failed.
    Io(String),
    /// A spawned process could not be started or was killed by a signal.
    Process(String),
    /// A governance side-channel (attention queue) rejected an item.
    Attention(String),
    /// The requested feature exists in the contract but no backend has been attached yet.
    Unsupported(String),
}

impl CodeError {
    /// Human readable reason, without the variant prefix.
    pub fn reason(&self) -> &str {
        match self {
            Self::InvalidArgument(m)
            | Self::PathViolation(m)
            | Self::NotFound(m)
            | Self::Conflict(m)
            | Self::Git(m)
            | Self::Io(m)
            | Self::Process(m)
            | Self::Attention(m)
            | Self::Unsupported(m) => m.as_str(),
        }
    }

    /// Stable machine readable kind, surfaced in tool payloads for the UI.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::InvalidArgument(_) => "invalid_argument",
            Self::PathViolation(_) => "path_violation",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Git(_) => "git_failed",
            Self::Io(_) => "io_failed",
            Self::Process(_) => "process_failed",
            Self::Attention(_) => "attention_failed",
            Self::Unsupported(_) => "unsupported",
        }
    }
}

impl std::fmt::Display for CodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidArgument(m) => write!(f, "invalid argument: {m}"),
            Self::PathViolation(m) => write!(f, "path guard violation: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Conflict(m) => write!(f, "conflict: {m}"),
            Self::Git(m) => write!(f, "git failed: {m}"),
            Self::Io(m) => write!(f, "io failed: {m}"),
            Self::Process(m) => write!(f, "process failed: {m}"),
            Self::Attention(m) => write!(f, "attention queue failed: {m}"),
            Self::Unsupported(m) => write!(f, "unsupported: {m}"),
        }
    }
}

impl std::error::Error for CodeError {}

impl From<std::io::Error> for CodeError {
    fn from(err: std::io::Error) -> Self {
        if err.kind() == std::io::ErrorKind::NotFound {
            Self::NotFound(err.to_string())
        } else {
            Self::Io(err.to_string())
        }
    }
}

impl From<StudioError> for CodeError {
    fn from(err: StudioError) -> Self {
        Self::Attention(err.to_string())
    }
}

impl From<CodeError> for StudioError {
    fn from(err: CodeError) -> Self {
        match err {
            CodeError::PathViolation(m) => {
                StudioError::Validation(format!("path guard violation: {m}"))
            }
            CodeError::InvalidArgument(m) => {
                StudioError::Validation(format!("invalid argument: {m}"))
            }
            CodeError::NotFound(m) => StudioError::Validation(format!("not found: {m}")),
            CodeError::Conflict(m) => StudioError::LeaseConflict(m),
            other => StudioError::Message(other.to_string()),
        }
    }
}

/// Convenience helper for tool dispatch: turns any `Display` failure into a `StudioError`.
pub fn studio_msg<E: std::fmt::Display>(err: E) -> StudioError {
    StudioError::Message(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_errors_onto_sdk_variants() {
        let e: StudioError = CodeError::PathViolation("bad\0path".into()).into();
        assert!(matches!(e, StudioError::Validation(_)));

        let e: StudioError = CodeError::Conflict("wt-1".into()).into();
        assert!(matches!(e, StudioError::LeaseConflict(_)));

        let e: StudioError = CodeError::Git("exit 128".into()).into();
        assert!(matches!(e, StudioError::Message(_)));
    }

    #[test]
    fn kind_and_reason_are_stable() {
        let err = CodeError::NotFound("file.rs".into());
        assert_eq!(err.kind(), "not_found");
        assert_eq!(err.reason(), "file.rs");
        assert_eq!(err.to_string(), "not found: file.rs");
    }

    #[test]
    fn studio_error_converts_into_attention_failure() {
        let err: CodeError = StudioError::Message("queue down".into()).into();
        assert_eq!(err.kind(), "attention_failed");
        assert!(err.to_string().contains("queue down"));
    }
}

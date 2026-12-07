//! Common primitives, error types, credential vault abstraction, and streaming secret redaction.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroizing;

pub type Id = String;

#[derive(Debug, Error)]
pub enum OsError {
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("internal error: {0}")]
    Internal(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialStatus {
    pub key_ref: String,
    pub configured: bool,
    pub source: String,
    pub masked_preview: Option<String>,
}

/// Abstract OS-backed or AES-GCM encrypted local credential vault.
#[async_trait]
pub trait CredentialVault: Send + Sync {
    async fn describe(&self, key_ref: &str) -> Result<CredentialStatus, OsError>;
    async fn resolve(&self, key_ref: &str) -> Result<Option<Zeroizing<String>>, OsError>;
    async fn set(&self, key_ref: &str, secret: Zeroizing<String>) -> Result<(), OsError>;
    async fn unset(&self, key_ref: &str) -> Result<bool, OsError>;
}

pub mod id;
pub mod path_guard;
pub mod process;
mod redaction;
pub mod time;
pub mod vault;
pub use redaction::RedactionDfa;

#[cfg(test)]
mod tests;

pub fn mask_secret(secret: &str) -> String {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "****".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}****{tail}")
}

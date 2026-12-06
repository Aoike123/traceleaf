//! CLI OAuth account registration and isolated `$HOME` bookkeeping.
//!
//! Every account gets its own directory. The registry deduplicates both account
//! ids and isolated-home paths, so two OAuth logins can never accidentally
//! share a credential cache.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::util::{clamp_fraction, lock, now_ms};
use crate::{CliBackend, EndpointKind, PoolEndpoint, PoolError, QuotaWindowKind};

#[derive(Debug, Error)]
pub enum RegistryError {
    #[error("duplicate account_id `{0}`")]
    DuplicateAccount(String),
    #[error("isolated home is already owned by account `{0}`")]
    DuplicateHome(String),
    #[error("invalid account id `{0}`")]
    InvalidAccountId(String),
    #[error("account not found: {0}")]
    NotFound(String),
    #[error("failed to prepare isolated home: {0}")]
    Io(String),
}

impl From<RegistryError> for PoolError {
    fn from(value: RegistryError) -> Self {
        let message = value.to_string();
        match value {
            RegistryError::Io(_) => PoolError::Storage(message),
            _ => PoolError::Credential(message),
        }
    }
}

impl From<std::io::Error> for RegistryError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// Codex subscription quota snapshot: 5-hour burst window plus weekly window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RateLimitSnapshot {
    pub five_hour_remaining_fraction: f64,
    pub five_hour_resets_at_ms: Option<i64>,
    pub weekly_remaining_fraction: f64,
    pub weekly_resets_at_ms: Option<i64>,
    pub captured_at_ms: i64,
}

impl RateLimitSnapshot {
    pub fn new(
        five_hour_remaining_fraction: f64,
        five_hour_resets_at_ms: Option<i64>,
        weekly_remaining_fraction: f64,
        weekly_resets_at_ms: Option<i64>,
        captured_at_ms: i64,
    ) -> Self {
        Self {
            five_hour_remaining_fraction: clamp_fraction(five_hour_remaining_fraction),
            five_hour_resets_at_ms,
            weekly_remaining_fraction: clamp_fraction(weekly_remaining_fraction),
            weekly_resets_at_ms,
            captured_at_ms,
        }
    }

    pub fn with_five_hour(mut self, remaining_fraction: f64, resets_at_ms: Option<i64>) -> Self {
        self.five_hour_remaining_fraction = clamp_fraction(remaining_fraction);
        self.five_hour_resets_at_ms = resets_at_ms;
        self
    }

    pub fn with_weekly(mut self, remaining_fraction: f64, resets_at_ms: Option<i64>) -> Self {
        self.weekly_remaining_fraction = clamp_fraction(remaining_fraction);
        self.weekly_resets_at_ms = resets_at_ms;
        self
    }

    pub fn remaining_for(&self, window: QuotaWindowKind) -> f64 {
        match window {
            QuotaWindowKind::FiveHour => self.five_hour_remaining_fraction,
            QuotaWindowKind::Weekly => self.weekly_remaining_fraction,
            QuotaWindowKind::Unknown => self
                .five_hour_remaining_fraction
                .min(self.weekly_remaining_fraction),
        }
    }

    pub fn resets_at_ms(&self, window: QuotaWindowKind) -> Option<i64> {
        match window {
            QuotaWindowKind::FiveHour => self.five_hour_resets_at_ms,
            QuotaWindowKind::Weekly => self.weekly_resets_at_ms,
            QuotaWindowKind::Unknown => {
                match (self.five_hour_resets_at_ms, self.weekly_resets_at_ms) {
                    (Some(five), Some(weekly)) => Some(five.min(weekly)),
                    (Some(five), None) => Some(five),
                    (None, Some(weekly)) => Some(weekly),
                    (None, None) => None,
                }
            }
        }
    }

    /// `true` when the selected window has zero remaining quota and its reset
    /// has not happened yet.
    pub fn exhausted_at(&self, window: QuotaWindowKind, now_ms: i64) -> bool {
        let remaining = self.remaining_for(window.clone());
        let reset = self.resets_at_ms(window);
        remaining <= 0.0 && reset.map(|reset| now_ms < reset).unwrap_or(true)
    }

    /// Conservative "can this subscription be used at all" check.
    pub fn has_quota_at(&self, now_ms: i64) -> bool {
        !self.exhausted_at(QuotaWindowKind::FiveHour, now_ms)
            && !self.exhausted_at(QuotaWindowKind::Weekly, now_ms)
    }
}

impl Default for RateLimitSnapshot {
    fn default() -> Self {
        Self {
            five_hour_remaining_fraction: 1.0,
            five_hour_resets_at_ms: None,
            weekly_remaining_fraction: 1.0,
            weekly_resets_at_ms: None,
            captured_at_ms: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodexAccount {
    pub account_id: String,
    pub isolated_home: PathBuf,
    pub credential_ref: String,
    pub rate_limit: Option<RateLimitSnapshot>,
    pub enabled: bool,
    pub imported_at_ms: i64,
}

impl CodexAccount {
    pub fn new(account_id: impl Into<String>, isolated_home: impl Into<PathBuf>) -> Self {
        Self {
            account_id: account_id.into(),
            isolated_home: isolated_home.into(),
            credential_ref: String::new(),
            rate_limit: None,
            enabled: true,
            imported_at_ms: now_ms(),
        }
    }

    pub fn with_credential_ref(mut self, credential_ref: impl Into<String>) -> Self {
        self.credential_ref = credential_ref.into();
        self
    }

    pub fn with_rate_limit(mut self, snapshot: RateLimitSnapshot) -> Self {
        self.rate_limit = Some(snapshot);
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn remaining_for(&self, window: QuotaWindowKind, now_ms: i64) -> f64 {
        match &self.rate_limit {
            Some(snapshot) if !snapshot.exhausted_at(window.clone(), now_ms) => {
                snapshot.remaining_for(window)
            }
            Some(_) => 0.0,
            None => 1.0,
        }
    }

    pub fn is_available_at(&self, now_ms: i64) -> bool {
        self.enabled
            && self
                .rate_limit
                .as_ref()
                .map(|snapshot| snapshot.has_quota_at(now_ms))
                .unwrap_or(true)
    }
}

struct RegistryState {
    accounts: HashMap<String, CodexAccount>,
    order: Vec<String>,
}

impl RegistryState {
    fn unique_home(&self, account_id: &str, path: &Path) -> Result<PathBuf, RegistryError> {
        let home = canonical_home(path)?;
        for other in self
            .accounts
            .values()
            .filter(|a| a.account_id != account_id)
        {
            let other_home = match canonical_home(&other.isolated_home) {
                Ok(path) => path,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if other_home == home {
                return Err(RegistryError::DuplicateHome(other.account_id.clone()));
            }
        }
        Ok(home)
    }
}

struct RegistryInner {
    state: Mutex<RegistryState>,
}

/// Deduplicated registry of isolated Codex / CLI OAuth accounts.
#[derive(Clone)]
pub struct CodexAccountRegistry {
    inner: Arc<RegistryInner>,
}

impl CodexAccountRegistry {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                state: Mutex::new(RegistryState {
                    accounts: HashMap::new(),
                    order: Vec::new(),
                }),
            }),
        }
    }

    /// Register an already-imported account using its existing directory's physical path.
    pub fn register_account(&self, account: CodexAccount) -> Result<CodexAccount, RegistryError> {
        let account_id = validate_account_id(&account.account_id)?.to_string();
        let mut state = lock(&self.inner.state);
        if state.accounts.contains_key(&account_id) {
            return Err(RegistryError::DuplicateAccount(account_id));
        }
        let mut stored = account;
        stored.isolated_home = state.unique_home(&account_id, &stored.isolated_home)?;
        stored.account_id = account_id.clone();
        state.order.push(account_id.clone());
        state.accounts.insert(account_id, stored.clone());
        Ok(stored)
    }

    pub fn register(&self, account: CodexAccount) -> Result<CodexAccount, RegistryError> {
        self.register_account(account)
    }

    /// Import an existing isolated home directory. The directory is created if
    /// it does not exist yet.
    pub fn import_account(
        &self,
        account_id: &str,
        isolated_home: impl AsRef<Path>,
        credential_ref: impl Into<String>,
    ) -> Result<CodexAccount, RegistryError> {
        let account_id = validate_account_id(account_id)?.to_string();
        let isolated_home = isolated_home.as_ref().to_path_buf();
        std::fs::create_dir_all(&isolated_home)
            .map_err(|error| RegistryError::Io(error.to_string()))?;
        self.register_account(
            CodexAccount::new(account_id, isolated_home).with_credential_ref(credential_ref),
        )
    }

    pub fn import(
        &self,
        account_id: &str,
        isolated_home: impl AsRef<Path>,
        credential_ref: impl Into<String>,
    ) -> Result<CodexAccount, RegistryError> {
        self.import_account(account_id, isolated_home, credential_ref)
    }

    pub fn import_home(
        &self,
        account_id: &str,
        isolated_home: impl AsRef<Path>,
        credential_ref: impl Into<String>,
    ) -> Result<CodexAccount, RegistryError> {
        self.import_account(account_id, isolated_home, credential_ref)
    }

    /// Create `base_home/<account_id>` and register it.
    pub fn register_isolated_home(
        &self,
        account_id: &str,
        base_home: impl AsRef<Path>,
        credential_ref: impl Into<String>,
    ) -> Result<CodexAccount, RegistryError> {
        let isolated_home = prepare_isolated_home(base_home, account_id)?;
        self.import_account(account_id, isolated_home, credential_ref)
    }

    pub fn ensure_isolated_home(&self, account_id: &str) -> Result<PathBuf, RegistryError> {
        let account = self
            .get(account_id)
            .ok_or_else(|| RegistryError::NotFound(account_id.to_string()))?;
        std::fs::create_dir_all(&account.isolated_home)
            .map_err(|error| RegistryError::Io(error.to_string()))?;
        self.verify_isolated_home_unique(account_id)
    }

    /// Re-resolve the registered directories immediately before use. A home or
    /// one of its parents may have been replaced by a junction since import.
    pub fn verify_isolated_home_unique(&self, account_id: &str) -> Result<PathBuf, RegistryError> {
        let state = lock(&self.inner.state);
        let account = state
            .accounts
            .get(account_id)
            .ok_or_else(|| RegistryError::NotFound(account_id.to_string()))?;
        state.unique_home(account_id, &account.isolated_home)
    }

    pub fn get(&self, account_id: &str) -> Option<CodexAccount> {
        lock(&self.inner.state).accounts.get(account_id).cloned()
    }

    pub fn contains(&self, account_id: &str) -> bool {
        lock(&self.inner.state).accounts.contains_key(account_id)
    }

    pub fn len(&self) -> usize {
        lock(&self.inner.state).accounts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn list(&self) -> Vec<CodexAccount> {
        self.accounts()
    }

    /// Accounts in insertion order.
    pub fn accounts(&self) -> Vec<CodexAccount> {
        let state = lock(&self.inner.state);
        state
            .order
            .iter()
            .filter_map(|account_id| state.accounts.get(account_id).cloned())
            .collect()
    }

    pub fn update_rate_limit(
        &self,
        account_id: &str,
        snapshot: RateLimitSnapshot,
    ) -> Result<(), RegistryError> {
        let mut state = lock(&self.inner.state);
        match state.accounts.get_mut(account_id) {
            Some(account) => {
                account.rate_limit = Some(snapshot);
                Ok(())
            }
            None => Err(RegistryError::NotFound(account_id.to_string())),
        }
    }

    pub fn update_rate_limit_window(
        &self,
        account_id: &str,
        window: QuotaWindowKind,
        remaining_fraction: f64,
        resets_at_ms: Option<i64>,
    ) -> Result<(), RegistryError> {
        let now = now_ms();
        let mut state = lock(&self.inner.state);
        let account = state
            .accounts
            .get_mut(account_id)
            .ok_or_else(|| RegistryError::NotFound(account_id.to_string()))?;
        let mut snapshot = account.rate_limit.clone().unwrap_or_default();
        match window {
            QuotaWindowKind::FiveHour => {
                snapshot.five_hour_remaining_fraction = clamp_fraction(remaining_fraction);
                snapshot.five_hour_resets_at_ms = resets_at_ms;
            }
            QuotaWindowKind::Weekly => {
                snapshot.weekly_remaining_fraction = clamp_fraction(remaining_fraction);
                snapshot.weekly_resets_at_ms = resets_at_ms;
            }
            QuotaWindowKind::Unknown => {
                snapshot.five_hour_remaining_fraction = clamp_fraction(remaining_fraction);
                snapshot.weekly_remaining_fraction = clamp_fraction(remaining_fraction);
                snapshot.five_hour_resets_at_ms = resets_at_ms;
                snapshot.weekly_resets_at_ms = resets_at_ms;
            }
        }
        snapshot.captured_at_ms = now;
        account.rate_limit = Some(snapshot);
        Ok(())
    }

    pub fn set_enabled(&self, account_id: &str, enabled: bool) -> Result<(), RegistryError> {
        let mut state = lock(&self.inner.state);
        match state.accounts.get_mut(account_id) {
            Some(account) => {
                account.enabled = enabled;
                Ok(())
            }
            None => Err(RegistryError::NotFound(account_id.to_string())),
        }
    }

    pub fn rate_limit(&self, account_id: &str) -> Option<RateLimitSnapshot> {
        lock(&self.inner.state)
            .accounts
            .get(account_id)
            .and_then(|account| account.rate_limit.clone())
    }

    pub fn remove_account(&self, account_id: &str) -> Option<CodexAccount> {
        let mut state = lock(&self.inner.state);
        let removed = state.accounts.remove(account_id)?;
        state.order.retain(|id| id.as_str() != account_id);
        Some(removed)
    }

    /// Materialize enabled accounts as CLI OAuth pool endpoints.
    pub fn to_pool_endpoints(
        &self,
        pool_id: &str,
        models: Vec<String>,
        weight: u32,
        max_concurrency: u32,
    ) -> Vec<PoolEndpoint> {
        let state = lock(&self.inner.state);
        state
            .order
            .iter()
            .filter_map(|id| state.accounts.get(id))
            .filter(|account| account.enabled)
            .filter_map(|account| {
                let isolated_home = state
                    .unique_home(&account.account_id, &account.isolated_home)
                    .ok()?;
                let endpoint_id = format!("codex:{}", account.account_id);
                Some(PoolEndpoint {
                    id: endpoint_id,
                    pool_id: pool_id.to_string(),
                    endpoint_kind: EndpointKind::CliOAuth {
                        backend: CliBackend::Codex,
                        isolated_home,
                        account_id: account.account_id.clone(),
                    },
                    credential_ref: account.credential_ref.clone(),
                    models: models.clone(),
                    weight: weight.max(1),
                    max_concurrency: max_concurrency.max(1),
                    enabled: true,
                })
            })
            .collect()
    }
}

impl Default for CodexAccountRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Create (and return) `base_home/<account_id>`.
pub fn prepare_isolated_home(
    base_home: impl AsRef<Path>,
    account_id: &str,
) -> Result<PathBuf, RegistryError> {
    let component = validate_account_id(account_id)?;
    let path = base_home.as_ref().join(component);
    std::fs::create_dir_all(&path).map_err(|error| RegistryError::Io(error.to_string()))?;
    Ok(path)
}

fn validate_account_id(account_id: &str) -> Result<&str, RegistryError> {
    let trimmed = account_id.trim();
    let valid = !trimmed.is_empty()
        && trimmed != "."
        && trimmed != ".."
        && trimmed.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        });
    if !valid {
        return Err(RegistryError::InvalidAccountId(account_id.to_string()));
    }
    Ok(trimmed)
}

fn canonical_home(path: &Path) -> std::io::Result<PathBuf> {
    let real = path.canonicalize()?;
    if !real.metadata()?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            real.display().to_string(),
        ));
    }
    #[cfg(windows)]
    {
        let plain = plain_windows_path(real.clone());
        // A verbatim-only name (e.g. a trailing dot) can address a different
        // directory under Win32 normalization. Only return equivalent spellings.
        if plain != real && plain.canonicalize().as_ref().ok() == Some(&real) {
            return Ok(plain);
        }
    }
    Ok(real)
}

#[cfg(windows)]
fn plain_windows_path(path: PathBuf) -> PathBuf {
    use std::ffi::OsString;
    use std::path::{Component, Prefix};

    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return path;
    };
    let mut plain = match prefix.kind() {
        Prefix::VerbatimDisk(drive) => OsString::from(format!("{}:", char::from(drive))),
        Prefix::VerbatimUNC(server, share) => {
            let mut unc = OsString::from(r"\\");
            unc.push(server);
            unc.push(r"\");
            unc.push(share);
            unc
        }
        _ => return path,
    };
    plain.push(parts.as_path());
    PathBuf::from(plain)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn temp_base() -> PathBuf {
        std::env::temp_dir().join(format!(
            "os-pool-registry-{}-{}",
            std::process::id(),
            TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn relative_and_absolute_aliases_share_one_home_identity() {
        let registry = CodexAccountRegistry::new();
        let relative = Path::new(".");
        let absolute = std::env::current_dir().unwrap();
        let physical = relative.canonicalize().unwrap();
        let first = registry
            .register(CodexAccount::new("first", relative))
            .unwrap();
        assert!(first.isolated_home.is_absolute());
        assert_eq!(first.isolated_home.canonicalize().unwrap(), physical);
        for same in [absolute, physical] {
            assert!(
                matches!(registry.register(CodexAccount::new("second", same)),
                Err(RegistryError::DuplicateHome(owner)) if owner == "first")
            );
        }
        assert_eq!(
            registry.verify_isolated_home_unique("first").unwrap(),
            first.isolated_home
        );
    }

    #[test]
    fn registered_home_is_reverified_after_directory_replacement() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as link_directory;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir as link_directory;
        let base = temp_base();
        let home = base.join("home");
        let other = base.join("other");
        let registry = CodexAccountRegistry::new();
        registry.import_account("first", &home, "").unwrap();
        registry.import_account("second", &other, "").unwrap();

        std::fs::remove_dir(&other).unwrap();
        assert!(registry.verify_isolated_home_unique("second").is_err());
        if let Err(error) = link_directory(&home, &other) {
            #[cfg(windows)]
            if error.raw_os_error() == Some(1314)
                || error.kind() == std::io::ErrorKind::PermissionDenied
            {
                std::fs::remove_dir_all(base).unwrap();
                return;
            }
            panic!("create directory link: {error}");
        }
        assert!(matches!(
            registry.register(CodexAccount::new("third", &other)),
            Err(RegistryError::DuplicateHome(_))
        ));
        assert!(matches!(registry.ensure_isolated_home("second"),
            Err(RegistryError::DuplicateHome(owner)) if owner == "first"));
        assert!(registry.verify_isolated_home_unique("first").is_err());
        assert!(registry.to_pool_endpoints("codex", vec![], 1, 1).is_empty());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_unc_home_keeps_its_network_root() {
        assert_eq!(
            plain_windows_path(PathBuf::from(r"\\?\UNC\server\share\home")),
            PathBuf::from(r"\\server\share\home")
        );
    }

    #[tokio::test]
    async fn registry_dedupes_account_ids_and_isolated_homes() {
        let base = temp_base();
        let registry = CodexAccountRegistry::new();
        let account = registry
            .import_account("acct-1", base.join("home-1"), "vault:codex:1")
            .unwrap();
        assert_eq!(account.account_id, "acct-1");
        assert!(account.isolated_home.exists());
        assert_eq!(registry.len(), 1);

        let duplicate =
            registry.import_account("acct-1", base.join("home-2"), "vault:codex:duplicate");
        assert!(matches!(duplicate, Err(RegistryError::DuplicateAccount(_))));

        let shared_home = registry.import_account("acct-2", base.join("home-1"), "vault:codex:2");
        assert!(matches!(shared_home, Err(RegistryError::DuplicateHome(_))));
        #[cfg(windows)]
        assert!(matches!(
            registry.register(CodexAccount::new("acct-2", base.join("HOME-1"))),
            Err(RegistryError::DuplicateHome(_))
        ));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn rate_limit_snapshot_tracks_both_subscription_windows() {
        let base = temp_base();
        let registry = CodexAccountRegistry::new();
        registry
            .import_account("acct-1", base.join("home"), "vault:codex:1")
            .unwrap();

        let now = now_ms();
        let snapshot = RateLimitSnapshot::new(
            0.25,
            Some(now + 3_600_000),
            0.75,
            Some(now + 86_400_000),
            now,
        );
        registry.update_rate_limit("acct-1", snapshot).unwrap();
        let stored = registry.rate_limit("acct-1").unwrap();
        assert!((stored.five_hour_remaining_fraction - 0.25).abs() < f64::EPSILON);
        assert!((stored.weekly_remaining_fraction - 0.75).abs() < f64::EPSILON);
        assert_eq!(
            stored.resets_at_ms(QuotaWindowKind::FiveHour),
            Some(now + 3_600_000)
        );
        assert!(!stored.exhausted_at(QuotaWindowKind::FiveHour, now));

        registry
            .update_rate_limit_window("acct-1", QuotaWindowKind::FiveHour, 0.0, Some(now + 60_000))
            .unwrap();
        assert!(
            registry
                .rate_limit("acct-1")
                .unwrap()
                .exhausted_at(QuotaWindowKind::FiveHour, now)
        );

        let endpoints = registry.to_pool_endpoints("codex", vec!["gpt-5".to_string()], 100, 2);
        assert_eq!(endpoints.len(), 1);
        match &endpoints[0].endpoint_kind {
            EndpointKind::CliOAuth {
                backend,
                isolated_home,
                account_id,
            } => {
                assert_eq!(backend, &CliBackend::Codex);
                assert_eq!(account_id.as_str(), "acct-1");
                assert_eq!(isolated_home, &base.join("home"));
            }
            other => panic!("expected CLI OAuth endpoint, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn invalid_account_id_is_rejected_before_touching_paths() {
        let registry = CodexAccountRegistry::new();
        let result = registry.import_account("../escape", std::env::temp_dir(), "vault:x");
        assert!(matches!(result, Err(RegistryError::InvalidAccountId(_))));
        assert!(registry.is_empty());
    }
}

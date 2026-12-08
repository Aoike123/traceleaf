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

    let duplicate = registry.import_account("acct-1", base.join("home-2"), "vault:codex:duplicate");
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

#[test]
fn upsert_isolated_home_updates_existing_account_and_rejects_collisions() {
    let base = temp_base();
    let home_a = base.join("home-a");
    let home_b = base.join("home-b");
    let home_other = base.join("home-other");
    let registry = CodexAccountRegistry::new();

    let first = registry
        .upsert_isolated_home("acct-up", &home_a, "vault:a")
        .unwrap();
    assert_eq!(
        first.isolated_home.canonicalize().unwrap(),
        home_a.canonicalize().unwrap()
    );

    registry
        .upsert_isolated_home("acct-other", &home_other, "vault:other")
        .unwrap();

    // Updating existing account to a fresh unique home succeeds and updates credential_ref.
    let updated = registry
        .upsert_isolated_home("acct-up", &home_b, "vault:b")
        .unwrap();
    assert_eq!(
        updated.isolated_home.canonicalize().unwrap(),
        home_b.canonicalize().unwrap()
    );
    assert_eq!(updated.credential_ref, "vault:b");
    assert_eq!(
        registry
            .verify_isolated_home_unique("acct-up")
            .unwrap()
            .canonicalize()
            .unwrap(),
        home_b.canonicalize().unwrap()
    );

    // Colliding with another account's home must fail while preserving `acct-up`'s previous path.
    let err = registry
        .upsert_isolated_home("acct-up", &home_other, "vault:c")
        .unwrap_err();
    assert!(matches!(err, RegistryError::DuplicateHome(ref owner) if owner == "acct-other"));
    assert_eq!(
        registry
            .verify_isolated_home_unique("acct-up")
            .unwrap()
            .canonicalize()
            .unwrap(),
        home_b.canonicalize().unwrap()
    );

    let _ = std::fs::remove_dir_all(&base);
}

use super::*;
use crate::path_guard::{create_workspace_file, normalize_and_validate_path, open_workspace_file};
use crate::vault::{FileCredentialVault, MemoryCredentialVault};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};

fn redact(chunks: &[&str]) -> String {
    let mut dfa = RedactionDfa::new(vec![Zeroizing::new("🔑密碼é".into())]);
    let mut text = String::new();
    for chunk in chunks {
        text.push_str(&dfa.push_chunk(chunk));
    }
    text.push_str(&dfa.flush());
    assert!(dfa.flush().is_empty());
    text
}

#[test]
fn redaction_is_identical_at_every_pair_of_character_boundaries() {
    for (input, expected) in [
        ("前🔑密碼é後", "前****後"),
        ("甲 sk-abCD9876_01-234！", "甲 ****！"),
        ("Bearer  abc_.~+/9=- 乙", "Bearer  **** 乙"),
        (
            r#"{"access_token" : "密\"碼\\🐈","id_token":"x"}"#,
            r#"{"access_token" : "****","id_token":"****"}"#,
        ),
        (
            "\"refresh_token\"\t:\n\"unfinished🔑",
            "\"refresh_token\"\t:\n\"****",
        ),
        (
            "bare sk-12345678901; Bearer \n",
            "bare sk-12345678901; Bearer \n",
        ),
    ] {
        let ends: Vec<_> = input
            .char_indices()
            .map(|(i, _)| i)
            .chain([input.len()])
            .collect();
        for (i, &a) in ends.iter().enumerate() {
            for &b in &ends[i..] {
                assert_eq!(redact(&[&input[..a], &input[a..b], &input[b..]]), expected);
            }
        }
        let single_chars: Vec<_> = ends.windows(2).map(|w| &input[w[0]..w[1]]).collect();
        assert_eq!(redact(&single_chars), expected);
    }
}

#[test]
fn raw_transport_chunks_can_split_inside_utf8_scalars() {
    let bytes = "前🔑密碼é後 Bearer abc".as_bytes();
    for a in 0..=bytes.len() {
        for b in a..=bytes.len() {
            let mut dfa = RedactionDfa::new(vec![Zeroizing::new("🔑密碼é".into())]);
            let mut output = dfa.push_bytes(&bytes[..a]);
            output.push_str(&dfa.push_bytes(&bytes[a..b]));
            output.push_str(&dfa.push_bytes(&bytes[b..]));
            output.push_str(&dfa.flush());
            assert_eq!(output, "前****後 Bearer ****");
        }
    }
    let mut dfa = RedactionDfa::default();
    assert!(dfa.push_bytes(&[0xf0, 0x9f]).is_empty());
    assert_eq!(dfa.flush(), "�");
}

#[test]
fn overlapping_secrets_and_long_tokens_are_streamed() {
    let mut dfa = RedactionDfa::new(
        ["abcdef", "defghi"]
            .map(|s| Zeroizing::new(s.into()))
            .to_vec(),
    );
    let plain = "a".repeat(64);
    assert_eq!(dfa.push_chunk(&plain), "a".repeat(50));
    assert_eq!(dfa.push_chunk("abcdefghi Bearer "), "a".repeat(14) + "****");
    assert_eq!(dfa.push_chunk(&"z".repeat(1000)), " Bearer ****");
    assert!(dfa.push_chunk(&"z".repeat(1000)).is_empty());
    assert_eq!(dfa.flush(), "");
    assert_eq!(dfa.push_chunk("visible") + &dfa.flush(), "visible");
}

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "meridian-core-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create temporary directory: {e}"),
            }
        }
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn validates_existing_and_new_paths_and_rejects_traversal() {
    let dir = TempDir::new();
    fs::create_dir(dir.0.join("inside")).unwrap();
    for candidate in [
        PathBuf::from("./inside/new/file"),
        dir.0.join("inside/new/file"),
    ] {
        assert_eq!(
            normalize_and_validate_path(&dir.0, &candidate).unwrap(),
            dir.0.canonicalize().unwrap().join("inside/new/file")
        );
    }
    for bad in [
        "../escape",
        "inside/../local",
        r"..\escape",
        r"\\server\share",
        r"\\?\C:\device",
        "//server/share",
        "nul\0byte",
    ] {
        assert!(normalize_and_validate_path(&dir.0, Path::new(bad)).is_err());
    }
    assert!(normalize_and_validate_path(&dir.0, dir.0.parent().unwrap()).is_err());
}

#[test]
fn workspace_files_open_existing_and_create_exclusively_in_existing_parents() {
    use std::io::{Read, Write};

    let dir = TempDir::new();
    let root = dir.0.canonicalize().unwrap();
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    create_workspace_file(&root, "nested/file")
        .unwrap()
        .write_all(b"original")
        .unwrap();
    assert!(create_workspace_file(&root, "nested/file").is_err());
    let mut contents = String::new();
    open_workspace_file(&root, nested.join("file").to_str().unwrap())
        .unwrap()
        .read_to_string(&mut contents)
        .unwrap();
    assert_eq!(contents, "original");
    assert!(matches!(
        open_workspace_file(&root, "missing"),
        Err(OsError::NotFound(_))
    ));
    assert!(open_workspace_file(&root, "nested").is_err());
    assert!(create_workspace_file(&root, "missing/new").is_err());
    assert!(!root.join("missing").exists());

    for name in [".MeRiDiAn", ".vw", ".Git"] {
        fs::create_dir(nested.join(name)).unwrap();
        let file = format!("nested/{name}/config");
        assert!(create_workspace_file(&root, &file).is_err());
        fs::write(root.join(&file), b"readable").unwrap();
        assert!(open_workspace_file(&root, &file).is_ok());
    }
}

#[test]
fn follows_in_root_links_and_rejects_escape_and_dangling_links() {
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as link;
    let dir = TempDir::new();
    let root = dir.0.join("root");
    fs::create_dir_all(root.join("ok")).unwrap();
    if let Err(e) = link(root.join("ok"), root.join("alias")) {
        #[cfg(windows)]
        if e.raw_os_error() == Some(1314) || e.kind() == std::io::ErrorKind::PermissionDenied {
            return;
        }
        panic!("create symlink: {e}");
    }
    link(&dir.0, root.join("out")).unwrap();
    link(dir.0.join("missing"), root.join("dangling")).unwrap();
    assert_eq!(
        normalize_and_validate_path(&root, Path::new("alias/new")).unwrap(),
        root.canonicalize().unwrap().join("ok/new")
    );
    assert!(normalize_and_validate_path(&root, Path::new("out/new")).is_err());
    assert!(normalize_and_validate_path(&root, Path::new("dangling/new")).is_err());

    fs::write(root.join("ok/data"), b"data").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("ok/data"), root.join("linked-file")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(root.join("ok/data"), root.join("linked-file")).unwrap();
    assert!(open_workspace_file(&root, "linked-file").is_err());
    assert!(create_workspace_file(&root, "linked-file").is_err());
    for link in ["alias", "out", "dangling"] {
        assert!(open_workspace_file(&root, &format!("{link}/data")).is_err());
        assert!(create_workspace_file(&root, &format!("{link}/new")).is_err());
    }
    assert!(open_workspace_file(&root.join("alias"), "data").is_err());
}

#[cfg(windows)]
#[test]
fn workspace_files_require_a_pinned_parent_until_the_leaf_opens() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ADD_FILE, FILE_FLAG_BACKUP_SEMANTICS};

    let dir = TempDir::new();
    let parent = dir.0.join("assets");
    fs::create_dir(&parent).unwrap();
    fs::write(parent.join("data"), b"data").unwrap();
    // An existing writer prevents acquiring the read-only share on this directory.
    let writer = fs::OpenOptions::new()
        .access_mode(FILE_ADD_FILE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&parent)
        .unwrap();
    assert!(open_workspace_file(&dir.0, "assets/data").is_err());
    assert!(create_workspace_file(&dir.0, "assets/new").is_err());
    drop(writer);
    assert!(open_workspace_file(&dir.0, "assets/data").is_ok());
    assert!(create_workspace_file(&dir.0, "assets/new").is_ok());
}

// These vault implementations complete synchronously and need no async runtime.
fn ready<F: Future>(f: F) -> F::Output {
    match std::pin::pin!(f)
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("unexpected pending vault operation"),
    }
}

const SECRET: &str = "secret-value-🔑-unabridged";
const KEY: &str = "provider/primary";

fn round_trip(vault: &dyn CredentialVault) {
    assert!(!ready(vault.describe(KEY)).unwrap().configured);
    assert!(ready(vault.resolve(KEY)).unwrap().is_none());
    ready(vault.set(KEY, Zeroizing::new("superseded".into()))).unwrap();
    ready(vault.set(KEY, Zeroizing::new(SECRET.into()))).unwrap();
    let status = ready(vault.describe(KEY)).unwrap();
    assert!(status.configured);
    assert_eq!(status.masked_preview.as_deref(), Some("****"));
    assert_eq!(ready(vault.resolve(KEY)).unwrap().unwrap().as_str(), SECRET);
}

#[test]
fn memory_credentials_round_trip_and_clear() {
    let vault = MemoryCredentialVault::new();
    round_trip(&vault);
    assert!(ready(vault.unset(KEY)).unwrap());
    assert!(!ready(vault.unset(KEY)).unwrap());
    assert!(ready(vault.resolve(KEY)).unwrap().is_none());
}

#[cfg(windows)]
#[test]
fn dpapi_reopens_ciphertext_and_rejects_corruption() {
    let dir = TempDir::new();
    round_trip(&FileCredentialVault::new(&dir.0));
    let reopened = FileCredentialVault::new(&dir.0);
    assert_eq!(
        ready(reopened.resolve(KEY)).unwrap().unwrap().as_str(),
        SECRET
    );
    let files: Vec<_> = fs::read_dir(&dir.0)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let bytes = fs::read(&files[0]).unwrap();
    assert!(!bytes.is_empty());
    assert!(!bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
    fs::write(&files[0], b"invalid ciphertext").unwrap();
    assert!(ready(reopened.resolve(KEY)).is_err());
    assert!(ready(reopened.unset(KEY)).unwrap());
    assert!(!ready(reopened.unset(KEY)).unwrap());
}

#[test]
fn paths_overlap_checks_mutual_containment_and_rejects_tilde() {
    use crate::path_guard::{has_tilde_prefix, paths_overlap, resolve_canonical_or_ancestor};

    assert!(has_tilde_prefix(Path::new("~")));
    assert!(has_tilde_prefix(Path::new("~/.meridian/homes/default")));
    assert!(has_tilde_prefix(Path::new(r"~\.meridian")));
    assert!(!has_tilde_prefix(Path::new("/tmp/tilde~dir")));

    let dir = TempDir::new();
    let root = dir.0.join("ws");
    let nested = root.join("sub").join("data");
    let sibling = dir.0.join("other");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&sibling).unwrap();

    assert!(paths_overlap(&root, &root).unwrap());
    assert!(paths_overlap(&root, &nested).unwrap());
    assert!(paths_overlap(&nested, &root).unwrap());
    assert!(!paths_overlap(&root, &sibling).unwrap());
    assert!(resolve_canonical_or_ancestor(Path::new("~/.meridian/homes/default")).is_err());
}

#[cfg(not(windows))]
#[test]
fn sealed_file_vault_persists_with_0600_permissions_and_rejects_corruption() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    round_trip(&FileCredentialVault::new(&dir.0));
    let reopened = FileCredentialVault::new(&dir.0);
    assert_eq!(
        ready(reopened.resolve(KEY)).unwrap().unwrap().as_str(),
        SECRET
    );
    let entries: Vec<_> = fs::read_dir(&dir.0)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(entries.len(), 2); // .vault-key + <hex>.enc
    for path in &entries {
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "vault file must be mode 0600: {path:?}");
        let bytes = fs::read(path).unwrap();
        assert!(!bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
    }
    let enc_file = entries
        .iter()
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("enc"))
        .unwrap();
    fs::write(enc_file, b"invalid ciphertext").unwrap();
    assert!(ready(reopened.resolve(KEY)).is_err());
    assert!(ready(reopened.unset(KEY)).unwrap());
    assert!(!ready(reopened.unset(KEY)).unwrap());
}

#[test]
fn mask_secret_and_debug_impls_redact_secrets() {
    assert_eq!(mask_secret(""), "");
    assert_eq!(mask_secret("   "), "");
    assert_eq!(mask_secret("12345678"), "****");
    assert_eq!(mask_secret("🔑密碼é1234"), "****");
    assert_eq!(mask_secret("🔑密碼é12345"), "🔑密碼é****2345");
    assert_eq!(mask_secret("abcdefghijkl"), "abcd****ijkl");

    let mut dfa = RedactionDfa::new(vec![Zeroizing::new("super-secret-literal".into())]);
    let _ = dfa.push_chunk("super-secret");
    let dfa_dbg = format!("{dfa:?}");
    assert!(!dfa_dbg.contains("super-secret"));

    let vault = MemoryCredentialVault::new();
    ready(vault.set("k", Zeroizing::new("vault-top-secret".into()))).unwrap();
    let vault_dbg = format!("{vault:?}");
    assert!(!vault_dbg.contains("vault-top-secret"));
}

#[test]
fn vault_enforces_key_length_and_hex_encodes_traversal_keys() {
    let dir = TempDir::new();
    let vault = FileCredentialVault::new(&dir.0);

    assert!(matches!(
        ready(vault.set("", Zeroizing::new("val".into()))),
        Err(OsError::InvalidArgument(_))
    ));
    let too_long = "k".repeat(126);
    assert!(matches!(
        ready(vault.set(&too_long, Zeroizing::new("val".into()))),
        Err(OsError::InvalidArgument(_))
    ));

    let exact_125 = "x".repeat(125);
    ready(vault.set(&exact_125, Zeroizing::new("exact-secret".into()))).unwrap();
    assert_eq!(
        ready(vault.resolve(&exact_125)).unwrap().unwrap().as_str(),
        "exact-secret"
    );

    let traversal_key = "../../escape\0key";
    ready(vault.set(traversal_key, Zeroizing::new("safe-secret".into()))).unwrap();
    assert_eq!(
        ready(vault.resolve(traversal_key))
            .unwrap()
            .unwrap()
            .as_str(),
        "safe-secret"
    );
    assert!(!ready(vault.unset("non-existent-key")).unwrap());
}

#[test]
fn path_guard_edge_cases_and_prefix_boundaries() {
    use crate::path_guard::{
        PathPolicy, assert_within_root, is_within, normalize_and_validate_with_policy,
        normalize_lexical, paths_overlap,
    };

    assert_eq!(
        normalize_lexical(Path::new("a/./b/../c")),
        PathBuf::from("a/c")
    );
    assert_eq!(
        normalize_lexical(Path::new("../a/../b")),
        PathBuf::from("../b")
    );

    let dir = TempDir::new();
    let ws = dir.0.join("ws");
    let ws_other = dir.0.join("ws-other");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&ws_other).unwrap();

    assert!(!is_within(&ws, &ws_other));
    assert!(!paths_overlap(&ws, &ws_other).unwrap());
    assert!(assert_within_root(&ws, "").is_err());
    assert!(assert_within_root(&ws, "   ").is_err());
    assert_eq!(
        assert_within_root(&ws, ".").unwrap(),
        crate::path_guard::plain_path(&ws.canonicalize().unwrap()).into_owned()
    );

    let strict = PathPolicy {
        reject_reserved_dirs: true,
        reject_windows_illegal_chars: true,
    };
    assert!(normalize_and_validate_with_policy(&ws, Path::new("bad<name"), strict).is_err());
    assert!(normalize_and_validate_with_policy(&ws, Path::new(".git/HEAD"), strict).is_err());

    #[cfg(windows)]
    for bad in [
        "CON", "nul.txt", "COM1", "LPT1", "file ", "file.", "a:stream",
    ] {
        assert!(
            assert_within_root(&ws, bad).is_err(),
            "expected Windows reserved/illegal name to be rejected: {bad}"
        );
    }
}

#[tokio::test]
async fn read_bounded_line_handles_chunks_crlf_and_limits() {
    use crate::process::read_bounded_line;
    use tokio::io::BufReader;

    let data = b"alpha\r\nbeta\ngamma";
    let mut reader = BufReader::with_capacity(3, &data[..]);
    assert_eq!(
        read_bounded_line(&mut reader, 16).await.unwrap().as_deref(),
        Some("alpha")
    );
    assert_eq!(
        read_bounded_line(&mut reader, 16).await.unwrap().as_deref(),
        Some("beta")
    );
    assert_eq!(
        read_bounded_line(&mut reader, 16).await.unwrap().as_deref(),
        Some("gamma")
    );
    assert_eq!(read_bounded_line(&mut reader, 16).await.unwrap(), None);

    // Line exceeding max_bytes with newline
    let mut too_long = BufReader::with_capacity(4, b"123456789\n".as_slice());
    let err = read_bounded_line(&mut too_long, 8).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

    // Line exceeding max_bytes without newline
    let mut too_long_eof = BufReader::with_capacity(4, b"123456789".as_slice());
    let err = read_bounded_line(&mut too_long_eof, 8).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

    // Invalid UTF-8
    let mut bad_utf8 = BufReader::new([0xff, 0xfe, b'\n'].as_slice());
    let err = read_bounded_line(&mut bad_utf8, 16).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

    // Zero limit: empty is None, non-empty is InvalidData
    let mut empty = BufReader::new([].as_slice());
    assert_eq!(read_bounded_line(&mut empty, 0).await.unwrap(), None);
    let mut one_byte = BufReader::new(b"\n".as_slice());
    assert_eq!(
        read_bounded_line(&mut one_byte, 0)
            .await
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidData
    );
}

#[tokio::test]
async fn read_bounded_to_end_truncates_and_drains_large_streams() {
    use crate::process::read_bounded_to_end;
    use tokio::io::AsyncReadExt;

    let exact = vec![b'a'; 100];
    let (bytes, truncated) = read_bounded_to_end(&mut exact.as_slice(), 100)
        .await
        .unwrap();
    assert!(!truncated);
    assert_eq!(bytes.len(), 100);

    // Multi-chunk stream (> 8 KiB) exceeding bound
    let large = vec![b'x'; 20_000];
    let mut reader = large.as_slice();
    let (bytes, truncated) = read_bounded_to_end(&mut reader, 10_000).await.unwrap();
    assert!(truncated);
    assert_eq!(bytes.len(), 10_000);
    // Verify entire stream was drained to EOF
    let mut leftover = Vec::new();
    assert_eq!(reader.read_to_end(&mut leftover).await.unwrap(), 0);

    let (bytes, truncated) = read_bounded_to_end(&mut [].as_slice(), 0).await.unwrap();
    assert!(!truncated);
    assert!(bytes.is_empty());

    let (bytes, truncated) = read_bounded_to_end(&mut b"abc".as_slice(), 0)
        .await
        .unwrap();
    assert!(truncated);
    assert!(bytes.is_empty());
}

fn sleep_std_command() -> std::process::Command {
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "sleep 30"]);
        cmd
    }
}

fn sleep_tokio_command() -> tokio::process::Command {
    #[cfg(windows)]
    {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", "sleep 30"]);
        cmd
    }
}

#[test]
fn sync_process_tree_terminates_spawned_process() {
    use crate::process::ProcessTree;

    let mut cmd = sleep_std_command();
    let (mut child, tree) = ProcessTree::spawn(&mut cmd).unwrap();
    tree.terminate(Some(&mut child));
    let status = child.wait().unwrap();
    assert!(!status.success());
}

#[tokio::test]
async fn async_process_tree_kills_and_waits_cleanly() {
    use crate::process::AsyncProcessTree;

    let mut cmd = sleep_tokio_command();
    let mut tree = AsyncProcessTree::spawn(&mut cmd).await.unwrap();
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), tree.kill_and_wait())
        .await
        .expect("kill_and_wait should complete promptly")
        .unwrap();
    assert!(!status.success());
}

#[test]
fn async_process_tree_drop_during_runtime_shutdown_does_not_panic() {
    use crate::process::AsyncProcessTree;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut tree = rt.block_on(async {
        let mut cmd = sleep_tokio_command();
        AsyncProcessTree::spawn(&mut cmd).await.unwrap()
    });
    // Shut down the runtime while `tree` is still alive, then invoke nonblocking kill
    // and drop outside any active Tokio runtime.
    drop(rt);
    tree.start_kill_nonblocking();
    drop(tree);

    // Also verify dropping inside an active runtime right as the runtime shuts down.
    let rt2 = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    rt2.block_on(async {
        let mut cmd = sleep_tokio_command();
        let _tree = AsyncProcessTree::spawn(&mut cmd).await.unwrap();
    });
    rt2.shutdown_timeout(std::time::Duration::from_secs(2));
}

#[tokio::test]
async fn outbound_policy_rejects_ssrf_targets_and_allows_explicit_local_provider_flag() {
    use crate::net::{OutboundPolicy, validate_ip, validate_outbound_url};
    use std::net::IpAddr;

    let strict_policies = [
        OutboundPolicy::AssetCdnDownload,
        OutboundPolicy::TrustedProviderApi {
            allow_local_test_endpoint: false,
        },
    ];

    for policy in strict_policies {
        for blocked_url in [
            "http://127.0.0.1:8080/v1/models",
            "https://10.0.0.1/secret",
            "http://172.16.0.1/internal",
            "http://192.168.1.1/admin",
            "http://169.254.169.254/latest/meta-data/",
            "http://100.64.0.1/cgnat",
            "http://0.0.0.0/zero",
            "http://[::1]:8080/v1",
            "http://[::ffff:127.0.0.1]/mapped-loopback",
            "http://[::ffff:169.254.169.254]/mapped-meta",
            "http://[fc00::1]/ula",
            "http://[fd12:3456:789a::1]/ula2",
            "http://[fe80::1]/link-local",
            "http://localhost:8080/local",
            "http://sub.localhost/local",
            "https://api.example.com@127.0.0.1/userinfo",
            "file:///etc/passwd",
            "ftp://example.com/file",
        ] {
            let err = validate_outbound_url(blocked_url, policy)
                .await
                .expect_err(&format!(
                    "expected policy {policy:?} to reject {blocked_url}"
                ));
            assert!(
                matches!(err, OsError::Unauthorized(_) | OsError::InvalidArgument(_)),
                "unexpected error for {blocked_url}: {err:?}"
            );
        }

        for blocked_ip in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
        ] {
            let ip: IpAddr = blocked_ip.parse().unwrap();
            assert!(
                validate_ip(ip, policy).is_err(),
                "expected validate_ip to reject {blocked_ip} under {policy:?}"
            );
        }
    }

    // Public IPv4/IPv6 URLs validate directly without needing live external DNS.
    let public_v4 = validate_outbound_url(
        "https://93.184.216.34/asset.png",
        OutboundPolicy::AssetCdnDownload,
    )
    .await
    .unwrap();
    assert_eq!(public_v4.host, "93.184.216.34");
    assert_eq!(public_v4.port, 443);
    assert_eq!(public_v4.addrs.len(), 1);

    let local_provider = OutboundPolicy::TrustedProviderApi {
        allow_local_test_endpoint: true,
    };
    let loopback_v4 = validate_outbound_url("http://127.0.0.1:18080/v1", local_provider)
        .await
        .unwrap();
    assert_eq!(loopback_v4.port, 18080);
    let loopback_v6 = validate_outbound_url("http://[::1]:18080/v1", local_provider)
        .await
        .unwrap();
    assert_eq!(loopback_v6.port, 18080);
    let localhost = validate_outbound_url("http://localhost:18080/v1", local_provider)
        .await
        .unwrap();
    assert!(!localhost.addrs.is_empty());

    // Even with allow_local_test_endpoint: true, non-loopback private/link-local/ULA stays blocked.
    for still_blocked in [
        "http://10.0.0.1/v1",
        "http://169.254.169.254/latest",
        "http://100.64.0.1/v1",
        "http://[fc00::1]/v1",
        "http://[::ffff:10.0.0.1]/v1",
    ] {
        assert!(
            validate_outbound_url(still_blocked, local_provider)
                .await
                .is_err(),
            "expected local provider flag to still reject {still_blocked}"
        );
    }
}

#[tokio::test]
async fn file_credential_vault_async_offloads_round_trip() {
    let dir = TempDir::new();
    let vault = FileCredentialVault::new(&dir.0);

    assert!(!vault.describe_async(KEY).await.unwrap().configured);
    assert!(vault.resolve_async(KEY).await.unwrap().is_none());

    vault
        .set_async(KEY, Zeroizing::new(SECRET.to_owned()))
        .await
        .unwrap();
    assert!(vault.describe_async(KEY).await.unwrap().configured);
    assert_eq!(
        vault.resolve_async(KEY).await.unwrap().unwrap().as_str(),
        SECRET
    );
    // Trait methods on a Tokio runtime also offload and round-trip cleanly.
    let trait_ref: &dyn CredentialVault = &vault;
    assert_eq!(
        trait_ref.resolve(KEY).await.unwrap().unwrap().as_str(),
        SECRET
    );
    assert!(vault.unset_async(KEY).await.unwrap());
    assert!(!vault.unset_async(KEY).await.unwrap());
    assert!(vault.resolve_async(KEY).await.unwrap().is_none());
}

#[test]
fn kill_and_wait_terminates_descendants_even_if_wait_future_is_cancelled_under_load() {
    use crate::process::AsyncProcessTree;
    use std::time::Duration;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();

    let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let blocker_started = std::sync::Arc::new(std::sync::Barrier::new(2));

    let (mut tree, child_pid) = rt.block_on(async {
        let mut cmd = sleep_tokio_command();
        let mut tree = AsyncProcessTree::spawn(&mut cmd).await.unwrap();
        let pid = tree.child().id().expect("spawned child should have pid");

        // Saturate the runtime's sole blocking thread so `spawn_blocking` inside `kill_and_wait`
        // cannot execute until `release` is set.
        let r = release.clone();
        let started = blocker_started.clone();
        tokio::task::spawn_blocking(move || {
            started.wait();
            while !r.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        blocker_started.wait();

        // Poll `kill_and_wait` once inside a zero-timeout future so the wait future is immediately cancelled.
        let _ = tokio::time::timeout(Duration::ZERO, tree.kill_and_wait()).await;

        // Even before unblocking the blocking thread pool, TerminateJobObject / SIGKILL has already fired
        // synchronously, so the spawned child process must already be exiting / dead.
        let exit_status = tokio::time::timeout(Duration::from_secs(3), tree.child_mut().wait())
            .await
            .unwrap_or_else(|_| panic!("child pid {pid} survived cancelled kill_and_wait"))
            .unwrap();
        assert!(!exit_status.success());

        release.store(true, Ordering::Relaxed);
        (tree, pid)
    });
    let _ = child_pid;
    let _ = rt.block_on(tree.child_mut().wait());
    rt.shutdown_timeout(Duration::from_secs(2));
}

#[tokio::test]
async fn run_command_in_job_captures_bounded_output_and_enforces_timeout() {
    use crate::process::run_command_in_job;
    use std::time::Duration;

    #[cfg(windows)]
    let mut ok_cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/C", "echo hello-job"]);
        c
    };
    #[cfg(not(windows))]
    let mut ok_cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", "echo hello-job"]);
        c
    };

    let output = run_command_in_job(&mut ok_cmd, Duration::from_secs(5), 4096)
        .await
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("hello-job"));
    assert!(!output.stdout_truncated);

    let mut slow_cmd = sleep_tokio_command();
    let err = run_command_in_job(&mut slow_cmd, Duration::from_millis(80), 4096)
        .await
        .expect_err("slow command must time out");
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
}

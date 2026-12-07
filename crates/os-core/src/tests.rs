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

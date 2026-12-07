use crate::{CredentialStatus, CredentialVault, OsError};
use async_trait::async_trait;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::Zeroizing;

fn status(key_ref: &str, configured: bool, source: &str) -> CredentialStatus {
    CredentialStatus {
        key_ref: key_ref.to_owned(),
        configured,
        source: source.to_owned(),
        masked_preview: configured.then(|| "****".to_owned()),
    }
}

#[derive(Default)]
pub struct MemoryCredentialVault {
    values: Mutex<HashMap<String, Zeroizing<String>>>,
}

impl std::fmt::Debug for MemoryCredentialVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.values.lock().map(|guard| guard.len()).ok();
        f.debug_struct("MemoryCredentialVault")
            .field("entry_count", &count)
            .finish_non_exhaustive()
    }
}

impl MemoryCredentialVault {
    pub fn new() -> Self {
        Self::default()
    }

    fn values(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<String, Zeroizing<String>>>, OsError> {
        self.values
            .lock()
            .map_err(|_| OsError::Internal("vault lock poisoned".into()))
    }
}

#[async_trait]
impl CredentialVault for MemoryCredentialVault {
    async fn describe(&self, key_ref: &str) -> Result<CredentialStatus, OsError> {
        Ok(status(
            key_ref,
            self.values()?.contains_key(key_ref),
            "memory",
        ))
    }

    async fn resolve(&self, key_ref: &str) -> Result<Option<Zeroizing<String>>, OsError> {
        Ok(self.values()?.get(key_ref).cloned())
    }

    async fn set(&self, key_ref: &str, secret: Zeroizing<String>) -> Result<(), OsError> {
        self.values()?.insert(key_ref.to_owned(), secret);
        Ok(())
    }

    async fn unset(&self, key_ref: &str) -> Result<bool, OsError> {
        Ok(self.values()?.remove(key_ref).is_some())
    }
}

/// One protected file per key in a caller-owned, private vault directory.
#[derive(Clone, Debug)]
pub struct FileCredentialVault {
    directory: PathBuf,
}

fn vault_entry_path(directory: &Path, key_ref: &str) -> Result<PathBuf, OsError> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if key_ref.is_empty() || key_ref.len() > 125 {
        return Err(OsError::InvalidArgument(
            "vault key must contain 1 to 125 UTF-8 bytes".into(),
        ));
    }
    let mut name = String::with_capacity(key_ref.len() * 2 + 4);
    for b in key_ref.bytes() {
        name.push(char::from(HEX[usize::from(b >> 4)]));
        name.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    name.push_str(".enc");
    Ok(directory.join(name))
}

impl FileCredentialVault {
    pub fn new(directory: impl AsRef<Path>) -> Self {
        Self {
            directory: directory.as_ref().to_owned(),
        }
    }

    /// Describes credential status by offloading file metadata checks to `spawn_blocking`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidArgument`] for an invalid `key_ref` or
    /// [`OsError::Storage`] / [`OsError::Internal`] on filesystem or runtime errors.
    pub async fn describe_async(&self, key_ref: &str) -> Result<CredentialStatus, OsError> {
        let dir = self.directory.clone();
        let key = key_ref.to_owned();
        tokio::task::spawn_blocking(move || Self::new(dir).describe_sync(&key))
            .await
            .map_err(|err| OsError::Internal(format!("vault describe task failed: {err}")))?
    }

    /// Resolves and unseals a credential by offloading DPAPI/crypto and file I/O to `spawn_blocking`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidArgument`] for an invalid `key_ref` or
    /// [`OsError::Storage`] / [`OsError::Internal`] on decryption or filesystem errors.
    pub async fn resolve_async(&self, key_ref: &str) -> Result<Option<Zeroizing<String>>, OsError> {
        let dir = self.directory.clone();
        let key = key_ref.to_owned();
        tokio::task::spawn_blocking(move || Self::new(dir).resolve_sync(&key))
            .await
            .map_err(|err| OsError::Internal(format!("vault resolve task failed: {err}")))?
    }

    /// Seals and persists a credential by offloading DPAPI/crypto and file I/O to `spawn_blocking`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidArgument`] for an invalid `key_ref` or
    /// [`OsError::Storage`] / [`OsError::Internal`] on encryption or filesystem errors.
    pub async fn set_async(&self, key_ref: &str, secret: Zeroizing<String>) -> Result<(), OsError> {
        let dir = self.directory.clone();
        let key = key_ref.to_owned();
        tokio::task::spawn_blocking(move || Self::new(dir).set_sync(&key, secret))
            .await
            .map_err(|err| OsError::Internal(format!("vault set task failed: {err}")))?
    }

    /// Removes a stored credential by offloading file deletion to `spawn_blocking`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidArgument`] for an invalid `key_ref` or
    /// [`OsError::Storage`] / [`OsError::Internal`] on filesystem errors.
    pub async fn unset_async(&self, key_ref: &str) -> Result<bool, OsError> {
        let dir = self.directory.clone();
        let key = key_ref.to_owned();
        tokio::task::spawn_blocking(move || Self::new(dir).unset_sync(&key))
            .await
            .map_err(|err| OsError::Internal(format!("vault unset task failed: {err}")))?
    }
}

#[cfg(not(windows))]
mod posix {
    use super::*;
    use crate::path_guard::{is_reparse_or_symlink, resolve_canonical_or_ancestor};
    use sha2::{Digest, Sha256};
    use std::fs::{self, File, OpenOptions};
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::sync::atomic::{AtomicU64, Ordering};
    use zeroize::Zeroize;

    const MAGIC: &[u8; 5] = b"MVLT1";
    const KEY_LEN: usize = 32;
    const NONCE_LEN: usize = 16;
    const TAG_LEN: usize = 32;
    const KEY_FILE_NAME: &str = ".vault-key";

    fn storage(err: std::io::Error) -> OsError {
        OsError::Storage(err.to_string())
    }

    fn random_bytes(out: &mut [u8]) -> Result<(), OsError> {
        let mut f = File::open("/dev/urandom").map_err(storage)?;
        f.read_exact(out).map_err(storage)
    }

    fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
        let mut ipad = [0x36u8; 64];
        let mut opad = [0x5cu8; 64];
        let mut hashed_key = [0u8; 32];
        let k = if key.len() > 64 {
            hashed_key.copy_from_slice(&Sha256::digest(key));
            &hashed_key[..]
        } else {
            key
        };
        for (i, &b) in k.iter().enumerate() {
            ipad[i] ^= b;
            opad[i] ^= b;
        }
        let mut inner = Sha256::new();
        inner.update(ipad);
        for part in parts {
            inner.update(part);
        }
        let inner_digest = inner.finalize();
        let mut outer = Sha256::new();
        outer.update(opad);
        outer.update(inner_digest);
        let mut out = [0u8; 32];
        out.copy_from_slice(&outer.finalize());
        hashed_key.zeroize();
        ipad.zeroize();
        opad.zeroize();
        out
    }

    fn ct_eq(a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for (&x, &y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }

    fn xor_keystream(key: &[u8], key_ref: &str, nonce: &[u8; NONCE_LEN], data: &mut [u8]) {
        let mut counter = 0u64;
        for chunk in data.chunks_mut(32) {
            let ctr = counter.to_be_bytes();
            let mut block = hmac_sha256(key, &[b"enc", key_ref.as_bytes(), nonce, &ctr]);
            for (dst, &k) in chunk.iter_mut().zip(block.iter()) {
                *dst ^= k;
            }
            block.zeroize();
            counter = counter.saturating_add(1);
        }
    }

    fn seal(
        master_key: &[u8; KEY_LEN],
        key_ref: &str,
        plaintext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, OsError> {
        let mut nonce = [0u8; NONCE_LEN];
        random_bytes(&mut nonce)?;
        let mut ciphertext = Zeroizing::new(plaintext.to_vec());
        xor_keystream(master_key, key_ref, &nonce, &mut ciphertext);
        let tag = hmac_sha256(
            master_key,
            &[b"mac", key_ref.as_bytes(), &nonce, &ciphertext],
        );
        let mut out = Zeroizing::new(Vec::with_capacity(
            MAGIC.len() + NONCE_LEN + TAG_LEN + ciphertext.len(),
        ));
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&tag);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    fn unseal(
        master_key: &[u8; KEY_LEN],
        key_ref: &str,
        blob: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, OsError> {
        let header_len = MAGIC.len() + NONCE_LEN + TAG_LEN;
        if blob.len() < header_len || &blob[..MAGIC.len()] != MAGIC {
            return Err(OsError::Storage("invalid credential envelope".into()));
        }
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&blob[MAGIC.len()..MAGIC.len() + NONCE_LEN]);
        let stored_tag = &blob[MAGIC.len() + NONCE_LEN..header_len];
        let ciphertext = &blob[header_len..];
        let expected_tag = hmac_sha256(
            master_key,
            &[b"mac", key_ref.as_bytes(), &nonce, ciphertext],
        );
        if !ct_eq(stored_tag, &expected_tag) {
            return Err(OsError::Storage("credential integrity check failed".into()));
        }
        let mut plaintext = Zeroizing::new(ciphertext.to_vec());
        xor_keystream(master_key, key_ref, &nonce, &mut plaintext);
        Ok(plaintext)
    }

    impl FileCredentialVault {
        fn ensure_vault_dir(&self) -> Result<PathBuf, OsError> {
            let dir = resolve_canonical_or_ancestor(&self.directory)?;
            if !dir.exists() {
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&dir)
                    .map_err(storage)?;
            }
            let meta = fs::symlink_metadata(&dir).map_err(storage)?;
            if !meta.is_dir() || is_reparse_or_symlink(&meta) {
                return Err(OsError::Storage(
                    "vault directory cannot be a symlink".into(),
                ));
            }
            let mut perms = meta.permissions();
            if perms.mode() & 0o077 != 0 {
                perms.set_mode(0o700);
                let _ = fs::set_permissions(&dir, perms);
            }
            Ok(dir)
        }

        fn load_or_init_master_key(&self) -> Result<Zeroizing<[u8; KEY_LEN]>, OsError> {
            let dir = self.ensure_vault_dir()?;
            let key_path = dir.join(KEY_FILE_NAME);
            match fs::symlink_metadata(&key_path) {
                Ok(meta) => {
                    if !meta.is_file() || is_reparse_or_symlink(&meta) {
                        return Err(OsError::Storage("vault key file is invalid".into()));
                    }
                    let bytes = Zeroizing::new(fs::read(&key_path).map_err(storage)?);
                    if bytes.len() != KEY_LEN {
                        return Err(OsError::Storage("corrupt vault key length".into()));
                    }
                    let mut key = Zeroizing::new([0u8; KEY_LEN]);
                    key.copy_from_slice(&bytes);
                    Ok(key)
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let mut key = Zeroizing::new([0u8; KEY_LEN]);
                    random_bytes(&mut *key)?;
                    match OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&key_path)
                    {
                        Ok(mut f) => {
                            let res = f.write_all(&*key).and_then(|()| f.sync_all());
                            drop(f);
                            if let Err(err) = res {
                                let _ = fs::remove_file(&key_path);
                                return Err(storage(err));
                            }
                            Ok(key)
                        }
                        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                            let bytes = Zeroizing::new(fs::read(&key_path).map_err(storage)?);
                            if bytes.len() != KEY_LEN {
                                return Err(OsError::Storage("corrupt vault key length".into()));
                            }
                            key.copy_from_slice(&bytes);
                            Ok(key)
                        }
                        Err(err) => Err(storage(err)),
                    }
                }
                Err(e) => Err(storage(e)),
            }
        }

        fn file(&self, key_ref: &str) -> Result<PathBuf, OsError> {
            vault_entry_path(&self.directory, key_ref)
        }

        fn store(&self, path: &Path, ciphertext: &[u8]) -> Result<(), OsError> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = self.ensure_vault_dir()?;
            let file_name = path
                .file_name()
                .ok_or_else(|| OsError::InvalidArgument("invalid vault path".into()))?;
            let target = dir.join(file_name);
            let (temp, mut f) = loop {
                let seq = NEXT.fetch_add(1, Ordering::Relaxed);
                let temp = dir.join(format!(".pending-{}-{seq}", std::process::id()));
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&temp)
                {
                    Ok(f) => break (temp, f),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(storage(e)),
                }
            };
            let result = f.write_all(ciphertext).and_then(|()| f.sync_all());
            drop(f);
            if let Err(e) = result.and_then(|()| fs::rename(&temp, &target)) {
                let _ = fs::remove_file(temp);
                return Err(storage(e));
            }
            Ok(())
        }
    }

    impl FileCredentialVault {
        pub(super) fn describe_sync(&self, key_ref: &str) -> Result<CredentialStatus, OsError> {
            let path = self.file(key_ref)?;
            let configured = match fs::symlink_metadata(&path) {
                Ok(meta) => meta.is_file() && !is_reparse_or_symlink(&meta),
                Err(e) if e.kind() == ErrorKind::NotFound => false,
                Err(e) => return Err(storage(e)),
            };
            Ok(status(key_ref, configured, "file-sealed"))
        }

        pub(super) fn resolve_sync(
            &self,
            key_ref: &str,
        ) -> Result<Option<Zeroizing<String>>, OsError> {
            let path = self.file(key_ref)?;
            match fs::symlink_metadata(&path) {
                Ok(meta) if !meta.is_file() || is_reparse_or_symlink(&meta) => {
                    return Err(OsError::Storage("vault entry cannot be a symlink".into()));
                }
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(storage(e)),
            }
            let ciphertext = fs::read(&path).map_err(storage)?;
            let master_key = self.load_or_init_master_key()?;
            let plaintext = unseal(&master_key, key_ref, &ciphertext)?;
            let secret = std::str::from_utf8(&plaintext)
                .map_err(|_| OsError::Storage("invalid credential encoding".into()))?;
            Ok(Some(Zeroizing::new(secret.to_owned())))
        }

        pub(super) fn set_sync(
            &self,
            key_ref: &str,
            secret: Zeroizing<String>,
        ) -> Result<(), OsError> {
            let path = self.file(key_ref)?;
            let master_key = self.load_or_init_master_key()?;
            let ciphertext = seal(&master_key, key_ref, secret.as_bytes())?;
            self.store(&path, &ciphertext)
        }

        pub(super) fn unset_sync(&self, key_ref: &str) -> Result<bool, OsError> {
            match fs::remove_file(self.file(key_ref)?) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
                Err(e) => Err(storage(e)),
            }
        }
    }

    #[async_trait]
    impl CredentialVault for FileCredentialVault {
        async fn describe(&self, key_ref: &str) -> Result<CredentialStatus, OsError> {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.describe_async(key_ref).await
            } else {
                self.describe_sync(key_ref)
            }
        }

        async fn resolve(&self, key_ref: &str) -> Result<Option<Zeroizing<String>>, OsError> {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.resolve_async(key_ref).await
            } else {
                self.resolve_sync(key_ref)
            }
        }

        async fn set(&self, key_ref: &str, secret: Zeroizing<String>) -> Result<(), OsError> {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.set_async(key_ref, secret).await
            } else {
                self.set_sync(key_ref, secret)
            }
        }

        async fn unset(&self, key_ref: &str) -> Result<bool, OsError> {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.unset_async(key_ref).await
            } else {
                self.unset_sync(key_ref)
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::c_void;
    use std::fs::{self, File};
    use std::io::{ErrorKind, Write};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU64, Ordering};
    use zeroize::Zeroize;

    #[repr(C)]
    struct Blob {
        len: u32,
        data: *mut u8,
    }

    impl Blob {
        fn input(bytes: &[u8]) -> Result<Self, OsError> {
            Ok(Self {
                len: u32::try_from(bytes.len())
                    .map_err(|_| OsError::InvalidArgument("DPAPI input too large".into()))?,
                data: bytes.as_ptr().cast_mut(),
            })
        }
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    fn crypt(bytes: &[u8], key_ref: &str, protect: bool) -> Result<Zeroizing<Vec<u8>>, OsError> {
        let input = Blob::input(bytes)?;
        let entropy = Blob::input(key_ref.as_bytes())?;
        let mut output = Blob {
            len: 0,
            data: null_mut(),
        };
        const UI_FORBIDDEN: u32 = 1;
        // Both input blobs borrow live slices for this synchronous call. DPAPI
        // allocates the output with LocalAlloc and does not take input ownership.
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &input,
                    null(),
                    &entropy,
                    null_mut(),
                    null_mut(),
                    UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    null_mut(),
                    &entropy,
                    null_mut(),
                    null_mut(),
                    UI_FORBIDDEN,
                    &mut output,
                )
            }
        };
        if ok == 0 {
            return Err(OsError::Storage("Windows DPAPI operation failed".into()));
        }
        let mut owned = Zeroizing::new(Vec::new());
        if !output.data.is_null() {
            // DPAPI returned an owned allocation containing exactly len initialized bytes.
            unsafe {
                let data = std::slice::from_raw_parts_mut(output.data, output.len as usize);
                owned.extend_from_slice(data);
                data.zeroize();
                LocalFree(output.data.cast());
            }
        }
        Ok(owned)
    }

    fn storage(err: std::io::Error) -> OsError {
        OsError::Storage(err.to_string())
    }

    impl FileCredentialVault {
        fn file(&self, key_ref: &str) -> Result<PathBuf, OsError> {
            vault_entry_path(&self.directory, key_ref)
        }

        fn store(&self, path: &Path, ciphertext: &[u8]) -> Result<(), OsError> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            fs::create_dir_all(&self.directory).map_err(storage)?;
            let (temp, mut f) = loop {
                let seq = NEXT.fetch_add(1, Ordering::Relaxed);
                let temp = self
                    .directory
                    .join(format!(".pending-{}-{seq}", std::process::id()));
                match File::create_new(&temp) {
                    Ok(f) => break (temp, f),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(storage(e)),
                }
            };
            let result = f.write_all(ciphertext).and_then(|_| f.sync_all());
            drop(f);
            if let Err(e) = result.and_then(|_| fs::rename(&temp, path)) {
                let _ = fs::remove_file(temp);
                return Err(storage(e));
            }
            Ok(())
        }
    }

    impl FileCredentialVault {
        pub(super) fn describe_sync(&self, key_ref: &str) -> Result<CredentialStatus, OsError> {
            let configured = self.file(key_ref)?.try_exists().map_err(storage)?;
            Ok(status(key_ref, configured, "windows-dpapi"))
        }

        pub(super) fn resolve_sync(
            &self,
            key_ref: &str,
        ) -> Result<Option<Zeroizing<String>>, OsError> {
            let ciphertext = match fs::read(self.file(key_ref)?) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(storage(e)),
            };
            let plaintext = crypt(&ciphertext, key_ref, false)?;
            let secret = std::str::from_utf8(&plaintext)
                .map_err(|_| OsError::Storage("invalid credential encoding".into()))?;
            Ok(Some(Zeroizing::new(secret.to_owned())))
        }

        pub(super) fn set_sync(
            &self,
            key_ref: &str,
            secret: Zeroizing<String>,
        ) -> Result<(), OsError> {
            let path = self.file(key_ref)?;
            let ciphertext = crypt(secret.as_bytes(), key_ref, true)?;
            self.store(&path, &ciphertext)
        }

        pub(super) fn unset_sync(&self, key_ref: &str) -> Result<bool, OsError> {
            match fs::remove_file(self.file(key_ref)?) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
                Err(e) => Err(storage(e)),
            }
        }
    }

    #[async_trait]
    impl CredentialVault for FileCredentialVault {
        async fn describe(&self, key_ref: &str) -> Result<CredentialStatus, OsError> {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.describe_async(key_ref).await
            } else {
                self.describe_sync(key_ref)
            }
        }

        async fn resolve(&self, key_ref: &str) -> Result<Option<Zeroizing<String>>, OsError> {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.resolve_async(key_ref).await
            } else {
                self.resolve_sync(key_ref)
            }
        }

        async fn set(&self, key_ref: &str, secret: Zeroizing<String>) -> Result<(), OsError> {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.set_async(key_ref, secret).await
            } else {
                self.set_sync(key_ref, secret)
            }
        }

        async fn unset(&self, key_ref: &str) -> Result<bool, OsError> {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.unset_async(key_ref).await
            } else {
                self.unset_sync(key_ref)
            }
        }
    }
}

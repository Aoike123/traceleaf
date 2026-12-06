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

/// One DPAPI-protected file per key in a caller-owned, private vault directory.
pub struct FileCredentialVault {
    directory: PathBuf,
}

impl FileCredentialVault {
    pub fn new(directory: impl AsRef<Path>) -> Self {
        Self {
            directory: directory.as_ref().to_owned(),
        }
    }
}

#[cfg(not(windows))]
#[async_trait]
impl CredentialVault for FileCredentialVault {
    async fn describe(&self, _: &str) -> Result<CredentialStatus, OsError> {
        self.restricted()
    }
    async fn resolve(&self, _: &str) -> Result<Option<Zeroizing<String>>, OsError> {
        self.restricted()
    }
    async fn set(&self, _: &str, _: Zeroizing<String>) -> Result<(), OsError> {
        self.restricted()
    }
    async fn unset(&self, _: &str) -> Result<bool, OsError> {
        self.restricted()
    }
}

#[cfg(not(windows))]
impl FileCredentialVault {
    fn restricted<T>(&self) -> Result<T, OsError> {
        Err(OsError::Unauthorized(
            "file credential storage requires Windows DPAPI".into(),
        ))
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::c_void;
    use std::fmt::Write as _;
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
            if key_ref.is_empty() || key_ref.len() > 125 {
                return Err(OsError::InvalidArgument(
                    "vault key must contain 1 to 125 UTF-8 bytes".into(),
                ));
            }
            let mut name = String::new();
            for b in key_ref.bytes() {
                write!(name, "{b:02x}").expect("writing to String");
            }
            Ok(self.directory.join(name + ".enc"))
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

    #[async_trait]
    impl CredentialVault for FileCredentialVault {
        async fn describe(&self, key_ref: &str) -> Result<CredentialStatus, OsError> {
            let configured = self.file(key_ref)?.try_exists().map_err(storage)?;
            Ok(status(key_ref, configured, "windows-dpapi"))
        }

        async fn resolve(&self, key_ref: &str) -> Result<Option<Zeroizing<String>>, OsError> {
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

        async fn set(&self, key_ref: &str, secret: Zeroizing<String>) -> Result<(), OsError> {
            let path = self.file(key_ref)?;
            let ciphertext = crypt(secret.as_bytes(), key_ref, true)?;
            self.store(&path, &ciphertext)
        }

        async fn unset(&self, key_ref: &str) -> Result<bool, OsError> {
            match fs::remove_file(self.file(key_ref)?) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
                Err(e) => Err(storage(e)),
            }
        }
    }
}

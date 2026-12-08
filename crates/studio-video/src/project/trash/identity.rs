use super::*;

impl ManagedTrashStore {
    fn stream_sha256(path: &Path) -> Result<String, TrashError> {
        let file = open_regular(path).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let mut hasher = Sha256::new();
        let mut chunk = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            hasher.update(&chunk[..n]);
        }
        Ok(hasher.finish())
    }

    pub(super) fn capture_source_identity(
        path: &Path,
        is_dir: bool,
        size_bytes: u64,
    ) -> Result<TrashSourceIdentity, TrashError> {
        let id_pair = file_identity(path).map_err(|e| TrashError::UnsafePath(e.to_string()))?;
        let sha256 = Some(Self::payload_digest(path)?);
        Ok(TrashSourceIdentity {
            is_dir,
            size_bytes,
            sha256,
            volume_serial: id_pair.map(|(vol, _)| vol),
            file_index: id_pair.map(|(_, idx)| idx),
        })
    }

    pub(super) fn verify_candidate_copy(
        path: &Path,
        journal: &TrashJournal,
    ) -> Result<bool, TrashError> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(TrashError::Io(err)),
        };
        if is_link(&meta) {
            return Ok(false);
        }
        let expected_is_dir = journal
            .source_identity
            .as_ref()
            .map_or(journal.entry.is_dir, |i| i.is_dir);
        if meta.is_dir() != expected_is_dir {
            return Ok(false);
        }
        let expected_size = journal
            .source_identity
            .as_ref()
            .map_or(journal.entry.size_bytes, |i| i.size_bytes);
        let actual_size = compute_size(path, &meta)?;
        if actual_size != expected_size {
            return Ok(false);
        }
        if let Some(expected_sha) = journal
            .source_identity
            .as_ref()
            .and_then(|i| i.sha256.as_deref())
        {
            let actual_sha = Self::payload_digest(path)?;
            if !actual_sha.eq_ignore_ascii_case(expected_sha) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // Hash a canonical sequence of (kind, name length, native name, child digest).
    // Empty directories and names that cannot be represented as UTF-8 remain distinct.
    pub(super) fn payload_digest(path: &Path) -> Result<String, TrashError> {
        let meta = fs::symlink_metadata(path)?;
        if is_link(&meta) {
            return Err(TrashError::UnsafePath(path.display().to_string()));
        }
        if !meta.is_dir() {
            return Self::stream_sha256(path);
        }
        let _dir = crate::tools::path_guard::VerifiedDir::open(path)?;
        let mut entries = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        let mut hash = Sha256::new();
        for entry in entries {
            let name = entry.file_name();
            let child = entry.path();
            let meta = fs::symlink_metadata(&child)?;
            let link = is_link(&meta);
            hash.update(if link {
                b"L"
            } else if meta.is_dir() {
                b"D"
            } else {
                b"F"
            });
            hash_name(&mut hash, &name);
            if link {
                // Same-volume renames preserve links as entries. Never open their referents.
                hash_name(&mut hash, fs::read_link(child)?.as_os_str());
            } else {
                hash.update(Self::payload_digest(&child)?.as_bytes());
            }
        }
        Ok(hash.finish())
    }
}

fn hash_name(hash: &mut Sha256, name: &std::ffi::OsStr) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        hash.update(&(name.as_bytes().len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let units: Vec<u16> = name.encode_wide().collect();
        hash.update(&(units.len() as u64).to_le_bytes());
        for unit in units {
            hash.update(&unit.to_le_bytes());
        }
    }
}

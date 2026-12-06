//! Dependency-free deterministic state hashing (no `sha2` / `blake3` crate in this package).
//!
//! The Code Studio only needs a *stable, change-detecting* fingerprint for
//! `StudioContextBlock::state_hash` and worktree identity — never a cryptographic
//! commitment — so a 128-bit FNV-1a pair is sufficient and keeps `studio-code`
//! free of extra Cargo dependencies.

use std::path::Path;

/// FNV-1a 64-bit offset basis.
const FNV_OFFSET_A: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64-bit prime.
const FNV_PRIME_A: u64 = 0x0000_0100_0000_01b3;
/// Second lane offset basis (distinct so the two lanes never collide trivially).
const FNV_OFFSET_B: u64 = 0x9e37_79b9_7f4a_7c15;
/// Second lane prime (odd, per FNV requirement).
const FNV_PRIME_B: u64 = 0x0000_0100_0000_0163;

fn fnv1a_lane(mut acc: u64, prime: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        acc ^= u64::from(*byte);
        acc = acc.wrapping_mul(prime);
    }
    acc
}

/// Stable 128-bit (2 × FNV-1a) incremental hasher.
#[derive(Clone, Debug)]
pub struct StableHasher {
    lane_a: u64,
    lane_b: u64,
}

impl Default for StableHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl StableHasher {
    /// Creates a fresh hasher seeded with the two offset bases.
    pub fn new() -> Self {
        Self {
            lane_a: FNV_OFFSET_A,
            lane_b: FNV_OFFSET_B,
        }
    }

    /// Feeds raw bytes into both lanes.
    pub fn update(&mut self, bytes: &[u8]) -> &mut Self {
        self.lane_a = fnv1a_lane(self.lane_a, FNV_PRIME_A, bytes);
        self.lane_b = fnv1a_lane(self.lane_b, FNV_PRIME_B, bytes);
        self
    }

    /// Feeds a UTF-8 string plus a `0x1f` unit separator (prevents `["ab","c"]` == `["a","bc"]`).
    pub fn update_str(&mut self, value: &str) -> &mut Self {
        self.update(value.as_bytes());
        self.update(&[0x1f])
    }

    /// Feeds a `u64` in little-endian order.
    pub fn update_u64(&mut self, value: u64) -> &mut Self {
        self.update(&value.to_le_bytes())
    }

    /// Finalizes into a 32-char lowercase hex digest.
    pub fn finish(&self) -> String {
        format!("{:016x}{:016x}", self.lane_a, self.lane_b)
    }
}

/// One-shot digest of a list of strings.
pub fn digest_strs<'a, I>(items: I) -> String
where
    I: IntoIterator<Item = &'a str>,
{
    let mut hasher = StableHasher::new();
    for item in items {
        hasher.update_str(item);
    }
    hasher.finish()
}

/// One-shot digest of raw bytes.
pub fn digest_bytes(bytes: &[u8]) -> String {
    let mut hasher = StableHasher::new();
    hasher.update(bytes);
    hasher.finish()
}

/// Computes a content+path fingerprint for a set of already-sorted relative paths.
///
/// `read` is injected so callers can avoid double-reading; unreadable files
/// contribute a deterministic `missing` marker instead of failing the whole digest.
pub fn digest_files<'a, I, F>(root: &Path, rel_paths: I, mut read: F) -> String
where
    I: IntoIterator<Item = &'a str>,
    F: FnMut(&Path) -> Option<Vec<u8>>,
{
    let mut hasher = StableHasher::new();
    for rel in rel_paths {
        hasher.update_str(rel);
        if let Some(bytes) = read(&root.join(rel)) {
            hasher.update_u64(bytes.len() as u64);
            hasher.update(&bytes);
        } else {
            hasher.update_str("<unreadable>");
        }
        hasher.update(&[0x1e]);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_deterministic_and_order_sensitive() {
        let a = digest_strs(["b.rs", "a.rs"]);
        let b = digest_strs(["a.rs", "b.rs"]);
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert_eq!(a, digest_strs(["b.rs", "a.rs"]));
    }

    #[test]
    fn unit_separator_prevents_concatenation_collisions() {
        assert_ne!(digest_strs(["ab", "c"]), digest_strs(["a", "bc"]));
    }

    #[test]
    fn file_digest_tracks_content_changes() {
        let dir = std::env::temp_dir();
        let before = digest_files(&dir, ["a.txt"], |_| Some(b"one".to_vec()));
        let after = digest_files(&dir, ["a.txt"], |_| Some(b"two".to_vec()));
        assert_ne!(before, after);

        let missing = digest_files(&dir, ["a.txt"], |_| None);
        assert_ne!(missing, before);
    }
}

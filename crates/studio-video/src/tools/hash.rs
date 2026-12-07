//! FIPS 180-4 digests of the original bytes, encoded as lowercase hexadecimal.

use sha1::{Digest, Sha1};
use sha2::Sha256 as Sha256Digest;

pub fn sha1_hex(input: impl AsRef<[u8]>) -> String {
    hex::encode(Sha1::digest(input))
}

pub fn sha256_hex(input: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256Digest::digest(input))
}

pub(crate) struct Sha256(Sha256Digest);

impl Sha256 {
    pub(crate) fn new() -> Self {
        Self(Sha256Digest::new())
    }

    pub(crate) fn update(&mut self, input: &[u8]) {
        self.0.update(input);
    }

    pub(crate) fn finish(self) -> String {
        hex::encode(self.0.finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fips_short_and_multiblock_vectors() {
        for (input, sha1, sha256) in [
            (
                "",
                "da39a3ee5e6b4b0d3255bfef95601890afd80709",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                "abc",
                "a9993e364706816aba3e25717850c26c9cd0d89d",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "84983e441c3bd26ebaae4aa1f95129e5e54670f1",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
        ] {
            assert_eq!(sha1_hex(input), sha1);
            assert_eq!(sha256_hex(input), sha256);
        }
    }

    #[test]
    fn nist_million_a_with_unaligned_updates() {
        let million = vec![b'a'; 1_000_000];
        assert_eq!(
            sha1_hex(&million),
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
        );
        let mut digest = Sha256::new();
        for part in million.chunks(71) {
            digest.update(part);
        }
        assert_eq!(
            digest.finish(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }
}

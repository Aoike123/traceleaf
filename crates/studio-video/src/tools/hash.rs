//! FIPS 180-4 digests of the original bytes. No platform or crypto provider is required.

use std::fmt::Write;

#[derive(Clone)]
struct Blocks {
    pending: [u8; 64],
    used: usize,
    bytes: u64,
}

impl Blocks {
    fn new() -> Self {
        Self {
            pending: [0; 64],
            used: 0,
            bytes: 0,
        }
    }

    fn update(&mut self, mut input: &[u8], mut compress: impl FnMut(&[u8; 64])) {
        self.bytes = self.bytes.wrapping_add(input.len() as u64);
        if self.used != 0 {
            let count = input.len().min(64 - self.used);
            self.pending[self.used..self.used + count].copy_from_slice(&input[..count]);
            self.used += count;
            input = &input[count..];
            if self.used < 64 {
                return;
            }
            compress(&self.pending);
        }
        let (blocks, tail) = input.as_chunks::<64>();
        for block in blocks {
            compress(block);
        }
        self.pending[..tail.len()].copy_from_slice(tail);
        self.used = tail.len();
    }

    fn finish(mut self, mut compress: impl FnMut(&[u8; 64])) {
        self.pending[self.used] = 0x80;
        self.pending[self.used + 1..].fill(0);
        if self.used >= 56 {
            compress(&self.pending);
            self.pending.fill(0);
        }
        self.pending[56..].copy_from_slice(&self.bytes.wrapping_mul(8).to_be_bytes());
        compress(&self.pending);
    }
}

fn words(block: &[u8; 64], schedule: &mut [u32]) {
    for (word, bytes) in schedule.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*bytes);
    }
}

fn hex(state: &[u32]) -> String {
    let mut result = String::with_capacity(8 * state.len());
    for word in state {
        write!(result, "{word:08x}").unwrap();
    }
    result
}

fn sha1_block(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut w = [0; 80];
    words(block, &mut w);
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (i, word) in w.into_iter().enumerate() {
        let (f, k) = match i {
            0..20 => ((b & c) | (!b & d), 0x5a827999),
            20..40 => (b ^ c ^ d, 0x6ed9eba1),
            40..60 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6),
        };
        let t = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(word);
        [a, b, c, d, e] = [t, a, b.rotate_left(30), c, d];
    }
    for (s, value) in state.iter_mut().zip([a, b, c, d, e]) {
        *s = s.wrapping_add(value);
    }
}

pub fn sha1_hex(input: impl AsRef<[u8]>) -> String {
    let mut state = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut blocks = Blocks::new();
    blocks.update(input.as_ref(), |b| sha1_block(&mut state, b));
    blocks.finish(|b| sha1_block(&mut state, b));
    hex(&state)
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_block(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0; 64];
    words(block, &mut w);
    for i in 16..64 {
        let x = w[i - 15];
        let y = w[i - 2];
        let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
        let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for (word, k) in w.into_iter().zip(K) {
        let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let t1 = h
            .wrapping_add(sum1)
            .wrapping_add((e & f) ^ (!e & g))
            .wrapping_add(k)
            .wrapping_add(word);
        let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let t2 = sum0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
        [a, b, c, d, e, f, g, h] = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
    }
    for (s, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *s = s.wrapping_add(value);
    }
}

pub(crate) struct Sha256 {
    state: [u32; 8],
    blocks: Blocks,
}

impl Sha256 {
    pub(crate) fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            blocks: Blocks::new(),
        }
    }
    pub(crate) fn update(&mut self, input: &[u8]) {
        self.blocks
            .update(input, |b| sha256_block(&mut self.state, b));
    }
    pub(crate) fn finish(mut self) -> String {
        self.blocks.finish(|b| sha256_block(&mut self.state, b));
        hex(&self.state)
    }
}

pub fn sha256_hex(input: impl AsRef<[u8]>) -> String {
    let mut digest = Sha256::new();
    digest.update(input.as_ref());
    digest.finish()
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

//! SHA accelerator (TRM chapter 20). Message and state are kept as bytes in the order of the standard, which is also how
//! the memory blocks of the registers show them.
#![allow(clippy::many_single_char_names)] // those of the standard
use crate::gdma::dma_peripheral;
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::Soc;
use crate::unit::Unit;

/// First 32 bits of the fractional parts of the cube roots of the first 64 primes, and so on: FIPS 180-4, section 4.2.
/// The 32-bit constants of SHA-256 are the upper halves of these.
const K: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

/// FIPS 180-4, section 5.3.
const START_1: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
const START_224: [u32; 8] = [0xc1059ed8, 0x367cd507, 0x3070dd17, 0xf70e5939, 0xffc00b31, 0x68581511, 0x64f98fa7, 0xbefa4fa4];
const START_256: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
const START_384: [u64; 8] = [
    0xcbbb9d5dc1059ed8,
    0x629a292a367cd507,
    0x9159015a3070dd17,
    0x152fecd8f70e5939,
    0x67332667ffc00b31,
    0x8eb44a8768581511,
    0xdb0c2e0d64f98fa7,
    0x47b5481dbefa4fa4,
];
const START_512: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

fn words<const N: usize>(bytes: &[u8]) -> [u32; N] {
    std::array::from_fn(|n| u32::from_be_bytes([bytes[4 * n], bytes[4 * n + 1], bytes[4 * n + 2], bytes[4 * n + 3]]))
}
fn longs<const N: usize>(bytes: &[u8]) -> [u64; N] {
    let halves = |n: usize| words::<2>(&bytes[8 * n..]);
    std::array::from_fn(|n| u64::from(halves(n)[0]) << 32 | u64::from(halves(n)[1]))
}
fn put(state: &mut [u8; 64], bytes: impl Iterator<Item = u8>) {
    for (to, from) in state.iter_mut().zip(bytes) {
        *to = from;
    }
}

fn block_1(state: &mut [u8; 64], text: &[u8; 128]) {
    let before = words::<5>(state);
    let mut w = [0; 80];
    w[..16].copy_from_slice(&words::<16>(text));
    for t in 16..80 {
        w[t] = (w[t - 3] ^ w[t - 8] ^ w[t - 14] ^ w[t - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = before;
    for (t, w) in w.iter().enumerate() {
        let (f, k) = match t {
            0..20 => (b & c | !b & d, 0x5a827999),
            20..40 => (b ^ c ^ d, 0x6ed9eba1),
            40..60 => (b & c | b & d | c & d, 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6_u32),
        };
        let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
    }
    let after = [a, b, c, d, e];
    put(state, before.into_iter().zip(after).flat_map(|(x, y)| x.wrapping_add(y).to_be_bytes()));
}

macro_rules! sha2 {
    ($name:ident, $int:ty, $rounds:literal, $read:ident, $k:expr, [$a1:literal, $a2:literal, $a3:literal],
     [$e1:literal, $e2:literal, $e3:literal], [$s1:literal, $s2:literal, $s3:literal], [$t1:literal, $t2:literal, $t3:literal]) => {
        fn $name(state: &mut [u8; 64], text: &[u8; 128]) {
            let before = $read::<8>(state);
            let mut w: [$int; $rounds] = [0; $rounds];
            w[..16].copy_from_slice(&$read::<16>(text));
            for t in 16..$rounds {
                let s0 = w[t - 15].rotate_right($s1) ^ w[t - 15].rotate_right($s2) ^ w[t - 15] >> $s3;
                let s1 = w[t - 2].rotate_right($t1) ^ w[t - 2].rotate_right($t2) ^ w[t - 2] >> $t3;
                w[t] = w[t - 16].wrapping_add(s0).wrapping_add(w[t - 7]).wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = before;
            for t in 0..$rounds {
                let s1 = e.rotate_right($e1) ^ e.rotate_right($e2) ^ e.rotate_right($e3);
                let one = h.wrapping_add(s1).wrapping_add(e & f ^ !e & g).wrapping_add($k(t)).wrapping_add(w[t]);
                let s0 = a.rotate_right($a1) ^ a.rotate_right($a2) ^ a.rotate_right($a3);
                let two = s0.wrapping_add(a & b ^ a & c ^ b & c);
                (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(one), c, b, a, one.wrapping_add(two));
            }
            let after = [a, b, c, d, e, f, g, h];
            put(state, before.into_iter().zip(after).flat_map(|(x, y)| x.wrapping_add(y).to_be_bytes()));
        }
    };
}
sha2!(block_256, u32, 64, words, |t: usize| (K[t] >> 32) as u32, [2, 13, 22], [6, 11, 25], [7, 18, 3], [17, 19, 10]);
sha2!(block_512, u64, 80, longs, |t: usize| K[t], [28, 34, 39], [14, 18, 41], [1, 8, 7], [19, 61, 6]);

/// `SHA_MODE` (TRM table 20-2).
const SHA_1: u32 = 0;
const SHA_224: u32 = 1;
const SHA_256: u32 = 2;
const SHA_384: u32 = 3;
const SHA_512: u32 = 4;

#[derive(Debug)]
pub(crate) struct Sha {
    mode: u32,
    blocks: u32,
    irq: bool,
    ena: bool,
    state: [u8; 64],
    text: [u8; 128],
}

impl Sha {
    pub fn new() -> Self {
        Self { mode: 0, blocks: 0, irq: false, ena: false, state: [0; 64], text: [0; 128] }
    }
    fn block_bytes(&self) -> usize {
        if self.mode < SHA_384 { 64 } else { 128 }
    }
    fn begin(&mut self) {
        self.state = [0; 64];
        match self.mode {
            SHA_1 => put(&mut self.state, START_1.into_iter().flat_map(u32::to_be_bytes)),
            SHA_224 => put(&mut self.state, START_224.into_iter().flat_map(u32::to_be_bytes)),
            SHA_256 => put(&mut self.state, START_256.into_iter().flat_map(u32::to_be_bytes)),
            SHA_384 => put(&mut self.state, START_384.into_iter().flat_map(u64::to_be_bytes)),
            _ => put(&mut self.state, START_512.into_iter().flat_map(u64::to_be_bytes)),
        }
    }
    fn block(&mut self) {
        match self.mode {
            SHA_1 => block_1(&mut self.state, &self.text),
            SHA_224 | SHA_256 => block_256(&mut self.state, &self.text),
            _ => block_512(&mut self.state, &self.text),
        }
    }
}

/// A memory block of the registers, read and written by words.
pub(super) fn word(bytes: &[u8], offset: usize) -> u32 {
    bytes.get(offset..offset + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}
pub(super) fn set_word(bytes: &mut [u8], offset: usize, value: u32) {
    if let Some(to) = bytes.get_mut(offset..offset + 4) {
        to.copy_from_slice(&value.to_le_bytes());
    }
}

impl Soc {
    pub(crate) fn sha_reset(&mut self) {
        self.sha = Sha::new();
        self.set_source(source::SHA, false);
    }

    pub(crate) fn sha_read(&mut self, offset: u32) -> u32 {
        let (sha, at) = (&self.sha, offset as usize);
        match at {
            0x00 => sha.mode,
            0x0C => sha.blocks,
            0x28 => u32::from(sha.ena),
            0x2C => 0x2019_0402,
            0x40..0x80 => word(&sha.state, at - 0x40),
            0x80..0x100 => word(&sha.text, at - 0x80),
            _ => 0, // so is BUSY: done at once
        }
    }

    pub(crate) fn sha_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let at = offset as usize;
        match at {
            0x00 => {
                self.sha.mode = value & 7;
                if self.sha.mode > SHA_512 {
                    self.report_feature(Unit::Sha, "SHA-512/224, SHA-512/256 and SHA-512/t");
                }
            }
            0x0C => self.sha.blocks = value & 0x3F,
            0x10 | 0x14 => {
                if at == 0x10 {
                    self.sha.begin();
                }
                self.sha.block();
            }
            0x1C | 0x20 => {
                if at == 0x1C {
                    self.sha.begin();
                }
                let size = self.sha.block_bytes();
                for _ in 0..self.sha.blocks {
                    let mut text = [0; 128];
                    if self.gdma_take(mem, dma_peripheral::SHA, &mut text[..size]) < size {
                        self.report_feature(Unit::Sha, "a DMA transfer shorter than the blocks it was started for");
                        break;
                    }
                    self.sha.text = text;
                    self.sha.block();
                }
                self.sha.irq = true;
            }
            0x24 => self.sha.irq = false,
            0x28 => self.sha.ena = value & 1 != 0,
            0x40..0x80 => set_word(&mut self.sha.state, at - 0x40, value),
            0x80..0x100 => set_word(&mut self.sha.text, at - 0x80, value),
            _ => {}
        }
        let on = self.sha.irq && self.sha.ena;
        self.set_source(source::SHA, on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "abc", the first example of every SHA standard. Reference values: `sha1sum` and its sisters.
    #[test]
    fn digests_match_the_standard() {
        for (mode, expected) in [
            (SHA_1, "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (SHA_224, "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"),
            (SHA_256, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            (SHA_384, "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"),
            (
                SHA_512,
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            ),
        ] {
            let mut sha = Sha::new();
            sha.mode = mode;
            sha.text[..4].copy_from_slice(b"abc\x80");
            let last = sha.block_bytes() - 1;
            sha.text[last] = 24;
            sha.begin();
            sha.block();
            for (n, byte) in sha.state.iter().enumerate().take(expected.len() / 2) {
                assert_eq!(format!("{byte:02x}"), expected[2 * n..2 * n + 2], "mode {mode}");
            }
        }
    }
}

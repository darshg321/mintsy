//! AES accelerator (TRM chapter 19): single blocks through the registers, and whole messages by DMA in the modes ECB, CBC,
//! OFB, CTR, CFB8 and CFB128.
use super::sha::{set_word, word};
use crate::gdma::dma_peripheral;
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::Soc;
use crate::unit::Unit;

const fn times(a: u8, b: u8) -> u8 {
    let (mut a, mut b, mut sum) = (a, b, 0);
    while b != 0 {
        if b & 1 != 0 {
            sum ^= a;
        }
        a = a << 1 ^ if a & 0x80 != 0 { 0x1B } else { 0 };
        b >>= 1;
    }
    sum
}

/// The S-box of FIPS 197, section 5.1.1: inverse in GF(2^8), then an affine map. Computed rather than copied.
const fn boxes() -> ([u8; 256], [u8; 256]) {
    let (mut forward, mut backward) = ([0; 256], [0; 256]);
    let (mut p, mut q) = (1_u8, 1_u8);
    loop {
        p = times(p, 3);
        q = times(q, 0xF6); // the inverse of 3
        let s = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
        forward[p as usize] = s;
        backward[s as usize] = p;
        if p == 1 {
            break;
        }
    }
    forward[0] = 0x63;
    backward[0x63] = 0;
    (forward, backward)
}
static BOXES: ([u8; 256], [u8; 256]) = boxes();

type Block = [u8; 16];

struct Schedule {
    keys: [Block; 15],
    rounds: usize,
}

impl Schedule {
    fn new(key: &[u8]) -> Self {
        let (nk, sub) = (key.len() / 4, &BOXES.0);
        let rounds = nk + 6;
        let mut w = [[0; 4]; 60];
        for (to, from) in w.iter_mut().zip(key.as_chunks::<4>().0) {
            *to = *from;
        }
        let mut round = 1;
        for i in nk..4 * (rounds + 1) {
            let mut t: [u8; 4] = w[i - 1];
            if i % nk == 0 {
                t = [t[1], t[2], t[3], t[0]].map(|b| sub[usize::from(b)]);
                t[0] ^= round;
                round = times(round, 2);
            } else if nk > 6 && i % nk == 4 {
                t = t.map(|b| sub[usize::from(b)]);
            }
            w[i] = std::array::from_fn(|n| w[i - nk][n] ^ t[n]);
        }
        Self { keys: std::array::from_fn(|r| std::array::from_fn(|n| w[4 * r + n / 4][n % 4])), rounds }
    }

    fn encrypt(&self, block: Block) -> Block {
        let mut s = xor(block, self.keys[0]);
        for round in 1..=self.rounds {
            let moved: Block = std::array::from_fn(|n| BOXES.0[usize::from(s[(n + 4 * (n % 4)) % 16])]);
            s = xor(if round == self.rounds { moved } else { mix(moved, [2, 3, 1, 1]) }, self.keys[round]);
        }
        s
    }
    fn decrypt(&self, block: Block) -> Block {
        let mut s = xor(block, self.keys[self.rounds]);
        for round in (0..self.rounds).rev() {
            let moved: Block = std::array::from_fn(|n| BOXES.1[usize::from(s[(n + 16 - 4 * (n % 4)) % 16])]);
            s = xor(moved, self.keys[round]);
            if round > 0 {
                s = mix(s, [14, 11, 13, 9]);
            }
        }
        s
    }
}

fn xor(a: Block, b: Block) -> Block {
    std::array::from_fn(|n| a[n] ^ b[n])
}
fn mix(s: Block, row: [u8; 4]) -> Block {
    std::array::from_fn(|n| (0..4).fold(0, |sum, k| sum ^ times(s[n / 4 * 4 + (n + k) % 4], row[k])))
}

#[derive(Debug)]
pub(crate) struct Aes {
    key: [u8; 32],
    input: Block,
    output: Block,
    iv: Block,
    mode: u32,
    block_mode: u32,
    blocks: u32,
    wide_counter: bool,
    dma: bool,
    /// `AES_STATE`: 0 idle, 2 done (DMA only).
    state: u32,
    irq: bool,
    ena: bool,
}

impl Aes {
    pub fn new() -> Self {
        Self {
            key: [0; 32],
            input: [0; 16],
            output: [0; 16],
            iv: [0; 16],
            mode: 0,
            block_mode: 0,
            blocks: 0,
            wide_counter: false,
            dma: false,
            state: 0,
            irq: false,
            ena: false,
        }
    }

    /// `AES_MODE`: bit 2 decrypts, the rest is the key length (TRM table 19-2; there is no 192 bit).
    fn schedule(&self) -> Schedule {
        Schedule::new(if self.mode & 3 == 0 { &self.key[..16] } else { &self.key })
    }

    /// One block of a message.
    fn step(&mut self, schedule: &Schedule, block: Block) -> Block {
        let decrypts = self.mode & 4 != 0;
        match self.block_mode {
            1 if decrypts => xor(schedule.decrypt(block), std::mem::replace(&mut self.iv, block)),
            1 => {
                self.iv = schedule.encrypt(xor(block, self.iv));
                self.iv
            }
            2 => {
                self.iv = schedule.encrypt(self.iv);
                xor(block, self.iv)
            }
            3 => {
                let out = xor(block, schedule.encrypt(self.iv));
                let counter = u128::from_be_bytes(self.iv);
                // INC_SEL: the last 32 bits count, or all 128
                let next = if self.wide_counter {
                    counter.wrapping_add(1)
                } else {
                    counter & !0xFFFF_FFFF | u128::from((counter as u32).wrapping_add(1))
                };
                self.iv = next.to_be_bytes();
                out
            }
            4 => block.map(|byte| {
                let out = byte ^ schedule.encrypt(self.iv)[0];
                self.iv.rotate_left(1);
                self.iv[15] = if decrypts { byte } else { out };
                out
            }),
            5 => {
                let out = xor(block, schedule.encrypt(self.iv));
                self.iv = if decrypts { block } else { out };
                out
            }
            _ if decrypts => schedule.decrypt(block),
            _ => schedule.encrypt(block),
        }
    }
}

impl Soc {
    pub(crate) fn aes_reset(&mut self) {
        self.aes = Aes::new();
        self.set_source(source::AES, false);
    }

    pub(crate) fn aes_read(&mut self, offset: u32) -> u32 {
        let (aes, at) = (&self.aes, offset as usize);
        match at {
            0x00..0x20 => word(&aes.key, at),
            0x20..0x30 => word(&aes.input, at - 0x20),
            0x30..0x40 => word(&aes.output, at - 0x30),
            0x40 => aes.mode,
            0x4C => aes.state,
            0x50..0x60 => word(&aes.iv, at - 0x50),
            0x90 => u32::from(aes.dma),
            0x94 => aes.block_mode,
            0x98 => aes.blocks,
            0x9C => u32::from(aes.wide_counter),
            0xB0 => u32::from(aes.ena),
            0xB4 => 0x2019_1210,
            _ => 0,
        }
    }

    pub(crate) fn aes_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let (aes, at) = (&mut self.aes, offset as usize);
        match at {
            0x00..0x20 => set_word(&mut aes.key, at, value),
            0x20..0x30 => set_word(&mut aes.input, at - 0x20, value),
            0x30..0x40 => set_word(&mut aes.output, at - 0x30, value),
            0x40 => aes.mode = value & 7,
            0x48 if value & 1 != 0 => self.aes_run(mem),
            0x50..0x60 => set_word(&mut aes.iv, at - 0x50, value),
            0x90 => aes.dma = value & 1 != 0,
            0x94 => {
                aes.block_mode = value & 7;
                if value & 7 > 5 {
                    self.report_feature(Unit::Aes, "GCM");
                }
            }
            0x98 => aes.blocks = value,
            0x9C => aes.wide_counter = value & 1 != 0,
            0xAC => aes.irq = false,
            0xB0 => aes.ena = value & 1 != 0,
            0xB8 => aes.state = 0,
            _ => {}
        }
        let on = self.aes.irq && self.aes.ena;
        self.set_source(source::AES, on);
    }

    fn aes_run(&mut self, mem: &mut Memory) {
        let schedule = self.aes.schedule();
        if !self.aes.dma {
            let aes = &mut self.aes;
            let input = aes.input;
            aes.output = if aes.mode & 4 != 0 { schedule.decrypt(input) } else { schedule.encrypt(input) };
            return;
        }
        for left in (0..self.aes.blocks).rev() {
            let mut block = [0; 16];
            if self.gdma_take(mem, dma_peripheral::AES, &mut block) == 0 {
                self.report_feature(Unit::Aes, "a DMA transfer shorter than the blocks it was started for");
                break;
            }
            let out = self.aes.step(&schedule, block);
            self.gdma_give(mem, dma_peripheral::AES, &out, left == 0);
        }
        self.aes.state = 2;
        self.aes.irq = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;

    /// FIPS 197, appendix C.1 and C.3.
    #[test]
    fn blocks_match_the_standard_both_ways() {
        let text: Block = std::array::from_fn(|n| (n * 0x11) as u8);
        let key: Vec<u8> = (0..32).collect();
        for (length, expected) in [(16, 0x69c4e0d86a7b0430d8cdb78070b4c55a_u128), (32, 0x8ea2b7ca516745bfeafc49904b496089)] {
            let schedule = Schedule::new(&key[..length]);
            let sealed = schedule.encrypt(text);
            assert_eq!(u128::from_be_bytes(sealed), expected);
            assert_eq!(schedule.decrypt(sealed), text);
        }
    }

    /// NIST SP 800-38A, appendix F: second blocks, so that the chaining counts.
    #[test]
    fn modes_match_the_standard() {
        const KEY: u128 = 0x2b7e151628aed2a6abf7158809cf4f3c;
        const TEXT: [u128; 2] = [0x6bc1bee22e409f96e93d7e117393172a, 0xae2d8a571e03ac9c9eb76fac45af8e51];
        const IV: u128 = 0x000102030405060708090a0b0c0d0e0f;
        const COUNTER: u128 = 0xf0f1f2f3f4f5f6f7f8f9fafbfcfdfeff;
        for (mode, iv, second) in [
            (0, 0, 0xf5d3d58503b9699de785895a96fdbaaf_u128),
            (1, IV, 0x5086cb9b507219ee95db113a917678b2),
            (2, IV, 0x7789508d16918f03f53c52dac54ed825),
            (3, COUNTER, 0x9806f66b7970fdff8617187bb9fffdff),
            (5, IV, 0xc8a64537a0b3a93fcde3cdad9f1ce58b),
        ] {
            let mut aes = Aes::new();
            aes.key[..16].copy_from_slice(&KEY.to_be_bytes());
            aes.block_mode = mode;
            aes.iv = iv.to_be_bytes();
            let schedule = aes.schedule();
            let sealed = TEXT.map(|t| aes.step(&schedule, t.to_be_bytes()));
            assert_eq!(u128::from_be_bytes(sealed[1]), second, "mode {mode}");
            aes.mode = 4;
            aes.iv = iv.to_be_bytes();
            assert_eq!(sealed.map(|s| u128::from_be_bytes(aes.step(&schedule, s))), TEXT, "mode {mode}");
        }
    }

    #[test]
    fn the_registers_show_bytes_in_order() {
        let (mut soc, mut mem) = bench::bare();
        let base = 0x6003_A000;
        soc.write_word(&mut mem, 0x600C_001C, 0x602).unwrap(); // clock on, reset off
        soc.write_word(&mut mem, 0x600C_0024, 0x1FC).unwrap();
        for n in 0..4_u32 {
            let bytes = |step: u32| u32::from_le_bytes(std::array::from_fn(|k| ((4 * n + k as u32) * step) as u8));
            soc.write_word(&mut mem, base + 4 * n, bytes(1)).unwrap();
            soc.write_word(&mut mem, base + 0x20 + 4 * n, bytes(0x11)).unwrap();
        }
        soc.write_word(&mut mem, base + 0x48, 1).unwrap();
        assert_eq!(soc.read_word(&mut mem, base + 0x4C), Ok(0));
        assert_eq!(soc.read_word(&mut mem, base + 0x30), Ok(0xD8E0_C469));
    }
}

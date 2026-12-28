//! RSA accelerator (TRM chapter 22): large numbers, for TLS and signatures.
use super::bignum::{Modulus, multiply};
use crate::interrupt::source;
use crate::soc::Soc;

/// Words of each memory block: 4096 bits.
const WORDS: usize = 128;

#[derive(Debug)]
pub(crate) struct Rsa {
    /// The blocks M, Z (also r inverse on the way in), Y, X, one after the other.
    memory: Box<[u32; 4 * WORDS]>,
    /// `M_DASH`, then the registers from `CONSTANT_TIME`.
    m_dash: u32,
    length: usize,
    options: [u32; 3],
    /// `RSA_IDLE_REG`: 0 after a reset, then 1 whenever nothing is computed, which is always as an operation takes no time.
    idle: bool,
    /// The interrupt of the last operation, until it is cleared.
    done: bool,
    ena: bool,
}

const M: usize = 0;
const Z: usize = WORDS;
const Y: usize = 2 * WORDS;
const X: usize = 3 * WORDS;

impl Rsa {
    pub fn new() -> Self {
        Self { memory: Box::new([0; 4 * WORDS]), m_dash: 0, length: 0, options: [1, 0, 0], idle: false, done: false, ena: true }
    }
    fn put(&mut self, result: &[u32]) {
        let to = &mut self.memory[Z..Z + WORDS];
        to.fill(0);
        for (to, from) in to.iter_mut().zip(result) {
            *to = *from;
        }
    }
    fn run(&mut self, operation: u32) {
        let n = (self.length + 1).min(WORDS);
        let block = |at: usize, count: usize| self.memory[at..at + count].to_vec();
        let result = match operation {
            0x80C | 0x810 => {
                let (m, x, y) = (block(M, n), block(X, n), block(Y, n));
                match Modulus::new(&m) {
                    Some(modulus) if operation == 0x80C => modulus.power(&x, &y),
                    Some(modulus) => modulus.multiply(&x, &y),
                    None => vec![0; n],
                }
            }
            // The length is that of the product. X is right-aligned in its block, Y sits in the upper half of the Z block.
            _ => multiply(&block(X, n / 2), &block(Z + n / 2, n / 2)),
        };
        self.put(&result);
        (self.idle, self.done) = (true, true);
    }
}

impl Soc {
    pub(crate) fn rsa_reset(&mut self) {
        self.rsa = Rsa::new();
        self.set_source(source::RSA, false);
    }

    pub(crate) fn rsa_read(&mut self, offset: u32) -> u32 {
        let r = &self.rsa;
        match offset {
            0x000..0x800 => r.memory[offset as usize / 4],
            0x800 => r.m_dash,
            0x804 => r.length as u32,
            0x808 => 1, // QUERY_CLEAN: the memory is ready
            0x818 => u32::from(r.idle),
            0x820..=0x828 => r.options[(offset as usize - 0x820) / 4],
            0x82C => u32::from(r.ena),
            0x830 => 0x2020_0618,
            _ => 0,
        }
    }

    pub(crate) fn rsa_write(&mut self, offset: u32, value: u32) {
        let r = &mut self.rsa;
        match offset {
            0x000..0x800 => {
                r.memory[offset as usize / 4] = value;
                return;
            }
            0x800 => r.m_dash = value,
            0x804 => r.length = (value & 0x7F) as usize,
            0x80C | 0x810 | 0x814 if value & 1 != 0 => r.run(offset),
            0x81C => r.done = false,
            0x820..=0x828 => r.options[(offset as usize - 0x820) / 4] = value,
            0x82C => r.ena = value & 1 != 0,
            _ => {}
        }
        let on = r.done && r.ena;
        self.set_source(source::RSA, on);
    }
}

#[cfg(test)]
mod tests {
    use crate::bench;

    const RSA: u32 = 0x6003_C000;

    #[test]
    fn small_numbers_come_out_right() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, 0x600C_001C, 0x608).unwrap();
        soc.write_word(&mut mem, 0x600C_0024, 0x1F6).unwrap();
        // 7^13 mod 101 = 73, with one word
        for (offset, value) in [(0x804, 0), (0x000, 101), (0x400, 13), (0x600, 7), (0x80C, 1)] {
            soc.write_word(&mut mem, RSA + offset, value).unwrap();
        }
        assert_eq!(soc.read_word(&mut mem, RSA + 0x818), Ok(1));
        // the handler of ESP-IDF clears the interrupt, and the task looks afterwards whether the unit is idle (TRM 20.7)
        soc.write_word(&mut mem, RSA + 0x81C, 1).unwrap();
        assert_eq!(soc.read_word(&mut mem, RSA + 0x818), Ok(1));
        assert_eq!(soc.read_word(&mut mem, RSA + 0x200), Ok(7_u64.pow(13).rem_euclid(101) as u32));
        // 0xFFFFFFFF * 0xFFFFFFFF, a product of two words
        for (offset, value) in [(0x804, 1), (0x600, u32::MAX), (0x204, u32::MAX), (0x814, 1)] {
            soc.write_word(&mut mem, RSA + offset, value).unwrap();
        }
        assert_eq!(soc.read_word(&mut mem, RSA + 0x200), Ok(1));
        assert_eq!(soc.read_word(&mut mem, RSA + 0x204), Ok(0xFFFF_FFFE));
    }
}

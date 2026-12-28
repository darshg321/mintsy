//! The program memory, and the same decoded.
use crate::Shape;
use crate::decode::{LONGEST_DELAY, Op, decode};

pub struct Flash {
    shape: Shape,
    words: Vec<u16>,
    pub(crate) code: Vec<Op>,
    /// LPM and ELPM go through `Bus::load_program`: the program is about to read fuses, or a part of the flash is busy.
    pub guarded: bool,
}

impl Flash {
    /// Erased.
    pub fn new(shape: Shape) -> Self {
        let words = vec![0xFFFF; shape.flash_words as usize];
        let mut flash = Self { shape, code: vec![Op::default(); words.len()], words, guarded: false };
        flash.decode(0, shape.flash_words);
        flash
    }
    pub fn shape(&self) -> Shape {
        self.shape
    }
    pub fn words(&self) -> &[u16] {
        &self.words
    }
    #[inline]
    pub fn word(&self, at: u32) -> u16 {
        self.words[(at & (self.shape.flash_words - 1)) as usize]
    }
    /// A byte, by its address in bytes as LPM has it.
    #[inline]
    pub fn byte(&self, address: u32) -> u8 {
        self.word(address >> 1).to_le_bytes()[(address & 1) as usize]
    }
    /// Replaces words from `at` on, as far as there is flash.
    pub fn set(&mut self, at: u32, words: &[u16]) {
        let start = (at as usize).min(self.words.len());
        let end = (start + words.len()).min(self.words.len());
        self.words[start..end].copy_from_slice(&words[..end - start]);
        self.decode(start as u32, end as u32);
    }
    /// Decodes what these words are part of: an instruction can start one word earlier, and the branch at the end of a loop
    /// knows the loop.
    fn decode(&mut self, start: u32, end: u32) {
        let last = (end + LONGEST_DELAY).min(self.shape.flash_words);
        for at in start.saturating_sub(1)..last {
            self.code[at as usize] = decode(&self.shape, |n| self.word(at.wrapping_add_signed(n)), at);
        }
    }
}

impl std::fmt::Debug for Flash {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Flash of {} words", self.words.len())
    }
}

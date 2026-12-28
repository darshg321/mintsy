//! Outputs that change with nearly every edge of a fast clock. Nobody wants to hear each change of them: the lanes of a video
//! link are collected bit by bit and handed over in pieces, and of an output that does what a clock does only a change of that
//! is told.
use board::Ns;

/// Bits of all chosen outputs, one for each edge of their clock that the circuit needs.
#[derive(Debug, Clone, Default)]
pub struct Streams {
    /// The input whose edges count.
    pub clock: Option<usize>,
    /// Watched wires.
    pub wires: Vec<u32>,
    /// Time of the edge with which the first bit began.
    pub from: Ns,
    pub count: u32,
    /// Bits of each wire, the first one lowest in the first word.
    pub words: Vec<Vec<u64>>,
    /// Watched wires that follow a clock, by its input. They count as changed when they begin to be its opposite or cease to be.
    pub followers: Vec<(u32, usize)>,
}

impl Streams {
    pub fn new(clock: usize, wires: Vec<u32>) -> Self {
        let words = vec![Vec::new(); wires.len()];
        Self { clock: Some(clock), wires, words, ..Self::default() }
    }
    /// The wires that are not to be told as they change.
    pub(crate) fn quiet(&self) -> impl Iterator<Item = u32> {
        self.wires.iter().copied().chain(self.followers.iter().map(|follower| follower.0))
    }
    /// Adds the lowest `count` bits of `bits` to a wire. `begin` and `end` go around the wires.
    pub(crate) fn push(&mut self, wire: usize, bits: u64, count: u32, already: u32) {
        let at = self.count + already;
        let words = &mut self.words[wire];
        words.resize((at + count).div_ceil(64) as usize, 0);
        let (word, shift) = ((at / 64) as usize, at % 64);
        words[word] |= bits << shift;
        if shift > 0 && shift + count > 64 {
            words[word + 1] |= bits >> (64 - shift);
        }
    }
    pub(crate) fn begin(&mut self, time: Ns) {
        if self.count == 0 {
            self.from = time;
        }
    }
    /// What has come together since the last time.
    pub fn take(&mut self) -> Option<Self> {
        if self.count == 0 {
            return None;
        }
        let empty = vec![Vec::new(); self.wires.len()];
        let words = std::mem::replace(&mut self.words, empty);
        let count = std::mem::take(&mut self.count);
        Some(Self { clock: self.clock, wires: self.wires.clone(), from: self.from, count, words, followers: Vec::new() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_follow_each_other_over_the_ends_of_words() {
        let mut streams = Streams::new(0, vec![7]);
        let bits: Vec<bool> = (0_u64..700).map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 61 & 1 == 1).collect();
        let mut at = 0;
        for count in [1, 63, 64, 5, 60, 64, 17, 64, 33, 64, 64, 64, 64, 64] {
            let part = &bits[at..(at + count).min(bits.len())];
            let word = part.iter().rev().fold(0, |word, bit| word << 1 | u64::from(*bit));
            streams.push(0, word, part.len() as u32, 0);
            streams.count += part.len() as u32;
            at += part.len();
        }
        let taken = streams.take().unwrap();
        assert!((0..at).all(|i| (taken.words[0][i / 64] >> (i % 64) & 1 == 1) == bits[i]));
        assert_eq!(taken.count as usize, at);
        assert!(streams.take().is_none());
    }
}

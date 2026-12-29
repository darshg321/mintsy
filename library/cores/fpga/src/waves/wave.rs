//! The levels of a wire at all positions of a block: a word of 256 bits.
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, BitXor, BitXorAssign, Not};

pub const WORDS: usize = 4;
/// Positions in a wave.
pub const POSITIONS: usize = 64 * WORDS;
/// Doublings that lead from one position of a word to all of them.
const STAGES: usize = 6;

/// Positions that have no value of their own, for `Wave::fill`: those left after each doubling, and those that get none from their
/// own word.
#[derive(Debug, Clone, Copy, Default)]
pub struct Gaps {
    stages: [Wave; STAGES],
    left: Wave,
}
impl Gaps {
    pub fn is_none(&self) -> bool {
        self.stages[0].is_low()
    }
}

/// Bit `k` is the level at position `k`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Wave(pub [u64; WORDS]);

macro_rules! by_word {
    ($trait:ident, $function:ident, $assign:ident, $assign_function:ident, $operator:tt) => {
        impl $trait for Wave {
            type Output = Self;
            #[inline(always)]
            #[allow(clippy::inline_always)]
            fn $function(mut self, other: Self) -> Self {
                for (own, other) in self.0.iter_mut().zip(other.0) {
                    *own $operator other;
                }
                self
            }
        }
        impl $assign for Wave {
            #[inline(always)]
            #[allow(clippy::inline_always)]
            fn $assign_function(&mut self, other: Self) {
                for (own, other) in self.0.iter_mut().zip(other.0) {
                    *own $operator other;
                }
            }
        }
    };
}
by_word!(BitAnd, bitand, BitAndAssign, bitand_assign, &=);
by_word!(BitOr, bitor, BitOrAssign, bitor_assign, |=);
by_word!(BitXor, bitxor, BitXorAssign, bitxor_assign, ^=);

impl Not for Wave {
    type Output = Self;
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn not(self) -> Self {
        Self(self.0.map(|word| !word))
    }
}

impl Wave {
    pub const LOW: Self = Self([0; WORDS]);
    pub const HIGH: Self = Self([u64::MAX; WORDS]);

    /// The same level everywhere.
    #[inline]
    pub fn splat(level: bool) -> Self {
        Self([0_u64.wrapping_sub(u64::from(level)); WORDS])
    }
    /// High at one position.
    pub fn only(position: usize) -> Self {
        let mut wave = Self::LOW;
        wave.0[position >> 6] = 1 << (position & 63);
        wave
    }
    #[inline]
    pub fn set(&mut self, position: usize) {
        self.0[position >> 6] |= 1 << (position & 63);
    }
    /// High at the first `count` positions.
    pub fn first(count: usize) -> Self {
        Self(std::array::from_fn(|index| match count.saturating_sub(64 * index) {
            left @ 0..64 => (1 << left) - 1,
            _ => u64::MAX,
        }))
    }
    #[inline]
    pub fn bit(self, position: usize) -> bool {
        self.0[position >> 6] >> (position & 63) & 1 == 1
    }
    pub fn is_low(self) -> bool {
        self == Self::LOW
    }
    /// The same everywhere.
    #[inline]
    pub fn is_level(&self) -> bool {
        // word by word: a wave that is put together in memory first has to be waited for
        let level = (self.0[0] & 1).wrapping_neg();
        self.0.iter().fold(0, |differs, word| differs | (word ^ level)) == 0
    }
    /// The first high position from this one on.
    #[inline]
    pub fn next(self, from: usize) -> Option<usize> {
        let mut mask = u64::MAX << (from & 63);
        for (index, word) in self.0.iter().enumerate().skip(from >> 6) {
            let word = word & mask;
            if word != 0 {
                return Some(index << 6 | word.trailing_zeros() as usize);
            }
            mask = u64::MAX;
        }
        None
    }
    /// The levels at 64 positions from this one on, the first one lowest.
    #[inline]
    pub fn from(self, position: usize) -> u64 {
        let (word, shift) = (position >> 6, position & 63);
        let above = if shift == 0 { 0 } else { self.0.get(word + 1).map_or(0, |next| next << (64 - shift)) };
        self.0[word] >> shift | above
    }
    /// All high positions.
    pub fn positions(self) -> impl Iterator<Item = usize> {
        self.0.into_iter().enumerate().flat_map(|(index, mut word)| {
            std::iter::from_fn(move || {
                let bit = word.trailing_zeros() as usize;
                (word != 0).then(|| {
                    word &= word - 1;
                    index << 6 | bit
                })
            })
        })
    }
    /// Everything `count` positions later, 1 to 63; low at the beginning.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    pub fn later(self, count: u32) -> Self {
        let [a, b, c, d] = self.0;
        Self([a << count, b << count | a >> (64 - count), c << count | b >> (64 - count), d << count | c >> (64 - count)])
    }
    /// Everything one position earlier; low at the end.
    #[inline]
    pub fn earlier(self) -> Self {
        let [a, b, c, d] = self.0;
        Self([a >> 1 | b << 63, b >> 1 | c << 63, c >> 1 | d << 63, d >> 1])
    }
    /// From this position on it stays as it is there.
    #[must_use]
    pub fn held_from(self, position: usize) -> Self {
        let before = Self::first(position);
        self & before | Self::splat(self.bit(position)) & !before
    }
    /// High at `k` when the level changes between the positions `k` and `k + 1`.
    pub fn moves(self) -> Self {
        (self ^ self.earlier()) & Self::first(POSITIONS - 1)
    }

    /// The opposite where `flip` is high, which is the same for all positions.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    pub fn flipped(self, flip: u64) -> Self {
        Self(self.0.map(|word| word ^ flip))
    }
    /// Every word by itself `count` positions later.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn within(self, count: u32) -> Self {
        Self(self.0.map(|word| word << count))
    }
    /// The output of a flip-flop that takes this in at every step.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    pub fn next_from(self, start: bool) -> Self {
        let mut wave = self.later(1);
        wave.0[0] |= u64::from(start);
        wave
    }

    /// The positions without a value of their own when only those in `known` have one.
    pub fn gaps(mut known: Self) -> Gaps {
        let stages = std::array::from_fn(|stage| {
            let gaps = !known;
            known |= known.within(1 << stage);
            gaps
        });
        Gaps { stages, left: !known }
    }
    /// Every position without a value of its own takes that of the one before. The gaps must be low.
    #[inline]
    #[must_use]
    pub fn fill(mut self, gaps: &Gaps) -> Self {
        if gaps.is_none() {
            return self;
        }
        for (stage, gaps) in gaps.stages.iter().enumerate() {
            self |= self.within(1 << stage) & *gaps;
        }
        for word in 1..WORDS {
            self.0[word] |= gaps.left.0[word] & (self.0[word - 1] >> 63).wrapping_neg();
        }
        self
    }
    /// The wave `q` with `q[k + 1] = low[k]` where `q[k]` is low and `high[k]` where it is high: a flip-flop that depends on
    /// itself, solved for all positions at once.
    #[inline]
    pub fn recur(start: bool, low: Self, high: Self) -> Self {
        Self::recur_after::<1>(u64::from(start), low, high)
    }
    /// The same for a flip-flop that depends on what it was `LAG` positions ago, because others stand in between: `q[k + 1]` hangs on
    /// `q[k + 1 - LAG]`. Bit `n` of `starts` is `q` that many positions before the first one. `LAG` is a power of two.
    #[inline]
    pub fn recur_after<const LAG: u32>(starts: u64, low: Self, high: Self) -> Self {
        // q[k] = sets[k] ^ keeps[k] & q[k - LAG]; two such steps in a row are one of the same form
        let mut sets = low.next_from(starts & 1 == 1);
        let mut keeps = (low ^ high).later(1);
        // q[1] to q[LAG - 1] hang on what was before the first position
        for position in 1..LAG {
            let before = starts >> (LAG - position) & 1;
            sets.0[0] ^= keeps.0[0] & before << position;
            keeps.0[0] &= !(1 << position);
        }
        let mut count = LAG;
        while count < 64 {
            sets ^= keeps & sets.within(count);
            keeps &= keeps.within(count) | Self([(1 << count) - 1; WORDS]);
            count *= 2;
        }
        // now q[k] = sets[k] ^ keeps[k] & one of the last ones of the word before
        for word in 1..WORDS {
            let last = sets.0[word - 1] >> (64 - LAG);
            sets.0[word] ^= keeps.0[word] & last.wrapping_mul(u64::MAX / ((1 << LAG) - 1));
        }
        sets
    }
    /// The same for a flip-flop that changes where `moves` is high.
    #[inline]
    pub fn toggle(start: bool, moves: Self) -> Self {
        let mut wave = moves.next_from(start);
        for stage in 0..STAGES {
            wave ^= wave.within(1 << stage);
        }
        for word in 1..WORDS {
            wave.0[word] ^= (wave.0[word - 1] >> 63).wrapping_neg();
        }
        wave
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Different in every bit, and the same in every run.
    fn random(seed: u64) -> Wave {
        let mix =
            |i: u64| (seed * 4 + i + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        Wave(std::array::from_fn(|i| mix(i as u64) ^ mix(i as u64 + 9) >> 31))
    }
    fn wave(level: impl Fn(usize) -> bool) -> Wave {
        (0..POSITIONS).filter(|k| level(*k)).fold(Wave::LOW, |wave, k| wave | Wave::only(k))
    }

    #[test]
    fn shifts_and_searches_agree_with_single_bits() {
        for seed in 0..50 {
            let a = random(seed) & random(seed + 100) & random(seed + 200);
            for count in [1, 2, 31, 63] {
                assert_eq!(a.later(count), wave(|k| k >= count as usize && a.bit(k - count as usize)));
            }
            assert_eq!(a.earlier(), wave(|k| k + 1 < POSITIONS && a.bit(k + 1)));
            for from in [0, 5, 64, 255] {
                assert_eq!(a.held_from(from), wave(|k| a.bit(k.min(from))));
            }
            assert_eq!(a.moves(), wave(|k| k + 1 < POSITIONS && a.bit(k) != a.bit(k + 1)));
            for from in [0, 5, 64, 200, 255] {
                let part = a.from(from);
                assert!((0..64).all(|k| (part >> k & 1 == 1) == (from + k < POSITIONS && a.bit(from + k))));
            }
            for from in [0, 1, 63, 64, 130, 255] {
                assert_eq!(a.next(from), (from..POSITIONS).find(|k| a.bit(*k)));
            }
            assert_eq!(a.is_level(), a == Wave::LOW);
            assert!(!Wave::only(seed as usize).is_level() && Wave::splat(seed % 2 == 0).is_level());
            assert!(a.positions().eq((0..POSITIONS).filter(|k| a.bit(*k))));
        }
        for count in [0, 1, 63, 64, 65, 128, 255, 256] {
            assert_eq!(Wave::first(count), wave(|k| k < count));
        }
    }

    /// `Wave::recur_after`, one position after the other.
    fn lagging(lag: usize, starts: u64, low: Wave, high: Wave) -> Wave {
        let mut levels: Vec<bool> = (0..lag).rev().map(|ago| starts >> ago & 1 == 1).collect();
        for k in 0..POSITIONS - 1 {
            levels.push(if levels[k] { high.bit(k) } else { low.bit(k) });
        }
        wave(|k| levels[k + lag - 1])
    }

    #[test]
    fn filling_and_recurring_agree_with_one_position_after_the_other() {
        for seed in 0..200 {
            let known = random(seed) & random(seed + 300) & random(seed + 600) | Wave::only(0);
            let values = random(seed + 900) & known;
            let mut level = false;
            let expected: Vec<bool> = (0..POSITIONS)
                .map(|k| {
                    level = if known.bit(k) { values.bit(k) } else { level };
                    level
                })
                .collect();
            assert_eq!(values.fill(&Wave::gaps(known)), wave(|k| expected[k]));

            let (low, high) = (random(seed + 1200) & random(seed), random(seed + 1500) | random(seed));
            for start in [false, true] {
                let mut level = start;
                let expected: Vec<bool> = (0..POSITIONS)
                    .map(|k| {
                        let now = level;
                        level = if level { high.bit(k) } else { low.bit(k) };
                        now
                    })
                    .collect();
                assert_eq!(Wave::recur(start, low, high), wave(|k| expected[k]));
                assert_eq!(Wave::recur_after::<2>(seed, low, high), lagging(2, seed, low, high));
                assert_eq!(Wave::recur_after::<4>(seed, low, high), lagging(4, seed, low, high));
                let mut level = start;
                let expected: Vec<bool> = (0..POSITIONS)
                    .map(|k| {
                        let now = level;
                        level ^= low.bit(k);
                        now
                    })
                    .collect();
                assert_eq!(Wave::toggle(start, low), wave(|k| expected[k]));
                assert_eq!(low.next_from(start), wave(|k| if k == 0 { start } else { low.bit(k - 1) }));
            }
        }
    }
}

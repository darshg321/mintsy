//! The levels of a wire at all positions of a block: a word of 256 bits.
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, BitXor, BitXorAssign, Not};

const WORDS: usize = 4;
/// Positions in a wave.
pub const POSITIONS: usize = 64 * WORDS;
/// Doublings that lead from one position to all of them.
pub const STAGES: usize = POSITIONS.ilog2() as usize;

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
    /// `later` by 1, 2, 4 .. 128 positions.
    #[inline(always)]
    #[allow(clippy::inline_always)]
    pub fn later_by_stage(self, stage: usize) -> Self {
        let [a, b, c, _] = self.0;
        match stage {
            0..6 => self.later(1 << stage),
            6 => Self([0, a, b, c]),
            _ => Self([0, 0, a, b]),
        }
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

    /// Which positions have no value of their own, stage by stage, when only those in `known` have one: for `fill`.
    pub fn gaps(mut known: Self) -> [Self; STAGES] {
        std::array::from_fn(|stage| {
            let gaps = !known;
            known |= known.later_by_stage(stage);
            gaps
        })
    }
    /// Every position without a value of its own takes that of the one before. The gaps must be low.
    #[inline]
    #[must_use]
    pub fn fill(mut self, gaps: &[Self; STAGES]) -> Self {
        if gaps[0].is_low() {
            return self;
        }
        for (stage, gaps) in gaps.iter().enumerate() {
            self |= self.later_by_stage(stage) & *gaps;
        }
        self
    }
    /// The wave `q` with `q[k + 1] = low[k]` where `q[k]` is low and `high[k]` where it is high: a flip-flop that depends on
    /// itself, solved for all positions at once.
    #[inline]
    pub fn recur(start: bool, low: Self, high: Self) -> Self {
        // q[k] = sets[k] ^ keeps[k] & q[k - 1]; two such steps in a row are one of the same form
        let mut sets = low.later(1);
        sets.0[0] |= u64::from(start);
        let mut keeps = (low ^ high).later(1);
        for stage in 0..STAGES {
            sets ^= keeps & sets.later_by_stage(stage);
            keeps &= keeps.later_by_stage(stage);
        }
        sets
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
            for stage in 0..STAGES {
                assert_eq!(a.later_by_stage(stage), wave(|k| k >= 1 << stage && a.bit(k - (1 << stage))));
            }
            assert_eq!(a.earlier(), wave(|k| k + 1 < POSITIONS && a.bit(k + 1)));
            for from in [0, 5, 64, 255] {
                assert_eq!(a.held_from(from), wave(|k| a.bit(k.min(from))));
            }
            assert_eq!(a.moves(), wave(|k| k + 1 < POSITIONS && a.bit(k) != a.bit(k + 1)));
            for from in [0, 1, 63, 64, 130, 255] {
                assert_eq!(a.next(from), (from..POSITIONS).find(|k| a.bit(*k)));
            }
            assert!(a.positions().eq((0..POSITIONS).filter(|k| a.bit(*k))));
        }
        for count in [0, 1, 63, 64, 65, 128, 255, 256] {
            assert_eq!(Wave::first(count), wave(|k| k < count));
        }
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
            }
        }
    }
}

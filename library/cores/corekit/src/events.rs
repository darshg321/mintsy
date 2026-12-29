//! When each part of a chip next needs attention. One slot for each, so nothing is allocated and the common question ("is anything
//! due?") is a single comparison.
use crate::Cycles;

/// Later than anything.
pub const NEVER: Cycles = Cycles::MAX;

/// The calendar of a chip with `N` slots. The chip gives them their numbers; of two events in the same cycle the lower one comes first.
#[derive(Debug, Clone)]
pub struct Events<const N: usize> {
    at: [Cycles; N],
    next: Cycles,
}

impl<const N: usize> Default for Events<N> {
    fn default() -> Self {
        Self { at: [NEVER; N], next: NEVER }
    }
}

impl<const N: usize> Events<N> {
    pub fn new() -> Self {
        Self::default()
    }

    /// The earliest of all.
    #[inline]
    pub fn next(&self) -> Cycles {
        self.next
    }

    #[inline]
    pub fn at(&self, slot: usize) -> Cycles {
        self.at[slot]
    }

    /// Ask for a call at `at`, instead of any earlier wish of this slot. `NEVER` cancels.
    #[inline]
    pub fn set(&mut self, slot: usize, at: Cycles) {
        let before = std::mem::replace(&mut self.at[slot], at);
        if at <= self.next {
            self.next = at;
        } else if before == self.next {
            self.next = self.at.iter().copied().fold(NEVER, Cycles::min);
        }
    }

    /// The earliest among some of them.
    #[inline]
    pub fn earliest(&self, counts: impl Fn(usize) -> bool) -> Cycles {
        self.at.iter().enumerate().filter(|(slot, _)| counts(*slot)).fold(NEVER, |least, (_, at)| least.min(*at))
    }

    /// Take the earliest event at or before `now`. Its slot is cleared.
    #[inline]
    pub fn take_due(&mut self, now: Cycles) -> Option<(usize, Cycles)> {
        let at = self.next;
        if at > now || at == NEVER {
            return None;
        }
        let slot = self.at.iter().position(|a| *a == at)?;
        self.set(slot, NEVER);
        Some((slot, at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earliest_first_and_rescheduling_moves_the_deadline() {
        let mut events = Events::<4>::new();
        events.set(3, 50);
        events.set(1, 20);
        assert_eq!(events.next(), 20);
        events.set(1, 80);
        assert_eq!((events.next(), events.earliest(|slot| slot != 3)), (50, 80));
        assert_eq!(events.take_due(49), None);
        assert_eq!(events.take_due(100), Some((3, 50)));
        events.set(2, 80);
        assert_eq!((events.take_due(100), events.take_due(100)), (Some((1, 80)), Some((2, 80))));
        assert_eq!(events.take_due(Cycles::MAX), None);
    }
}

//! Conversion between CPU cycles and board time.
use avr::Cycles;
use board::Ns;

/// Fraction bits of `Clock::ns_per_cycle`.
const SHIFT: u32 = 32;
const SECOND: u64 = 1_000_000_000;

/// A straight line from cycles to nanoseconds, restarted whenever the frequency changes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clock {
    base_cycles: Cycles,
    base_ns: Ns,
    hz: u64,
    ns_per_cycle: u64,
}

impl Clock {
    pub fn new(hz: u64) -> Self {
        let hz = hz.max(1);
        Self { base_cycles: 0, base_ns: 0, hz, ns_per_cycle: ((u128::from(SECOND) << SHIFT) / u128::from(hz)) as u64 }
    }
    pub fn hz(&self) -> u64 {
        self.hz
    }
    pub fn ns(&self, at: Cycles) -> Ns {
        let cycles = at.saturating_sub(self.base_cycles);
        self.base_ns + ((u128::from(cycles) * u128::from(self.ns_per_cycle)) >> SHIFT) as u64
    }
    /// The first cycle at which `ns(cycle) >= time`.
    pub fn cycles_at(&self, time: Ns) -> Cycles {
        let wait = time.saturating_sub(self.base_ns);
        let cycles = (u128::from(wait) * u128::from(self.hz)).div_ceil(u128::from(SECOND)) as u64;
        let mut at = self.base_cycles + cycles;
        while self.ns(at) < time {
            at += 1; // `ns_per_cycle` is rounded down, so the estimate can be a cycle short
        }
        at
    }
    /// Cycles from `now` until `wait` nanoseconds later.
    pub fn after(&self, now: Cycles, wait: Ns) -> Cycles {
        self.cycles_at(self.ns(now) + wait)
    }
    pub fn set_hz(&mut self, now: Cycles, hz: u64) {
        let ns = self.ns(now);
        *self = Self { base_cycles: now, base_ns: ns, ..Self::new(hz) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_both_ways_across_a_frequency_change() {
        let mut clock = Clock::new(1_000_000);
        assert_eq!((clock.ns(1000), clock.cycles_at(1_000_000)), (1_000_000, 1000));
        clock.set_hz(1000, 16_000_000);
        assert!(clock.ns(1000 + 16_000).abs_diff(2_000_000) <= 1);
        for time in [1_000_000, 1_000_001, 1_234_567, 9_000_000_000_000] {
            let at = clock.cycles_at(time);
            assert!(clock.ns(at) >= time && (at == 1000 || clock.ns(at - 1) < time));
        }
        // the slowest: 128 kHz divided by 256
        let slow = Clock::new(500);
        assert_eq!(slow.ns(500), SECOND);
    }
}

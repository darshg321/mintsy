//! Time in the chip is counted in cycles of clk_sys, which the cores, the DMA, the PIOs and the bus run on. Everything that
//! runs on another clock works out its events in these cycles.
use board::Ns;
pub(crate) use corekit::NEVER;
use cortexm::Cycles;

const SECOND: u64 = 1_000_000_000;

/// The relation between cycles of clk_sys and the time of the board. It changes when the firmware changes the clock.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeline {
    hz: u64,
    cycle: Cycles,
    ns: Ns,
}

impl Timeline {
    pub fn new(hz: u64) -> Self {
        Self { hz: hz.max(1), cycle: 0, ns: 0 }
    }
    pub fn hz(&self) -> u64 {
        self.hz
    }
    /// From `cycle` on the clock has this frequency.
    pub fn set_hz(&mut self, cycle: Cycles, hz: u64) {
        let ns = self.ns(cycle);
        *self = Self { hz: hz.max(1), cycle, ns };
    }
    /// The clock stood still until `ns`.
    pub fn resume(&mut self, cycle: Cycles, ns: Ns) {
        *self = Self { hz: self.hz, cycle, ns };
    }
    /// Keeps the numbers small, without rounding: only whole seconds go into the origin.
    pub fn follow(&mut self, now: Cycles) {
        if now.saturating_sub(self.cycle) >= self.hz {
            let seconds = (now - self.cycle) / self.hz;
            self.cycle += seconds * self.hz;
            self.ns += seconds * SECOND;
        }
    }
    #[inline]
    pub fn ns(&self, cycle: Cycles) -> Ns {
        let cycles = cycle.saturating_sub(self.cycle);
        match cycles.checked_mul(SECOND) {
            Some(product) => self.ns + product / self.hz,
            None => self.ns.saturating_add((u128::from(cycles) * u128::from(SECOND) / u128::from(self.hz)) as Ns),
        }
    }
    /// The first cycle that is not before `ns`.
    #[inline]
    pub fn cycle(&self, ns: Ns) -> Cycles {
        let ns = ns.saturating_sub(self.ns);
        match ns.checked_mul(self.hz) {
            Some(product) => self.cycle + product.div_ceil(SECOND),
            None => (u128::from(self.cycle) + (u128::from(ns) * u128::from(self.hz)).div_ceil(u128::from(SECOND)))
                .min(u128::from(NEVER)) as Cycles,
        }
    }
}

/// A counter that runs on another clock: `hz` of it against `sys` of clk_sys.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ticker {
    hz: u64,
    sys: u64,
    origin: Cycles,
    count: u64,
}

impl Ticker {
    pub const STOPPED: Self = Self { hz: 0, sys: 1, origin: 0, count: 0 };

    pub fn is_running(&self) -> bool {
        self.hz != 0
    }
    /// Ticks so far.
    #[inline]
    pub fn count(&self, now: Cycles) -> u64 {
        let cycles = now.saturating_sub(self.origin);
        match cycles.checked_mul(self.hz) {
            Some(product) => self.count + product / self.sys,
            None => self.count.wrapping_add((u128::from(cycles) * u128::from(self.hz) / u128::from(self.sys)) as u64),
        }
    }
    /// The cycle at which the count reaches `count`.
    #[inline]
    pub fn when(&self, count: u64) -> Cycles {
        if self.hz == 0 {
            return if count <= self.count { self.origin } else { NEVER };
        }
        let ticks = count.saturating_sub(self.count);
        let cycles = match ticks.checked_mul(self.sys) {
            Some(product) => product.div_ceil(self.hz),
            None => (u128::from(ticks) * u128::from(self.sys)).div_ceil(u128::from(self.hz)).min(u128::from(NEVER / 2)) as Cycles,
        };
        self.origin.saturating_add(cycles)
    }
    pub fn set_count(&mut self, now: Cycles, count: u64) {
        (self.origin, self.count) = (now, count);
    }
    /// Another rate from now on. `hz` 0 stops it.
    pub fn set_rate(&mut self, now: Cycles, hz: u64, sys: u64) {
        if (hz, sys.max(1)) == (self.hz, self.sys) {
            return;
        }
        *self = Self { hz, sys: sys.max(1), origin: now, count: self.count(now) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_and_nanoseconds_agree_after_a_change_of_clock() {
        let mut line = Timeline::new(6_500_000);
        line.set_hz(650, 125_000_000);
        assert_eq!(line.ns(650), 100_000);
        assert_eq!(line.ns(651), 100_008);
        assert_eq!(line.cycle(100_008), 651);
        assert_eq!(line.cycle(100_009), 652);
        let far = 650 + 125_000_000 * 3_600 * 24 * 30;
        assert_eq!(line.ns(far), 100_000 + SECOND * 3_600 * 24 * 30);
        assert_eq!(line.cycle(line.ns(far)), far);
        let before = line.ns(far + 17);
        line.follow(far);
        assert_eq!(line.ns(far + 17), before);
    }

    #[test]
    fn a_ticker_reaches_its_count_when_it_says_so() {
        let mut ticker = Ticker::STOPPED;
        assert_eq!(ticker.when(1), NEVER);
        ticker.set_rate(1_000, 1_000_000, 133_000_000);
        for count in [1, 2, 7, 1_000_003] {
            let at = ticker.when(count);
            assert_eq!((ticker.count(at - 1), ticker.count(at)), (count - 1, count));
        }
        ticker.set_rate(1_000 + 133 * 5, 1_000_000, 48_000_000);
        assert_eq!(ticker.when(6), 1_000 + 133 * 5 + 48);
    }
}

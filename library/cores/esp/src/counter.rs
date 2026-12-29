//! A counter that is computed when somebody looks, and the four-stage watchdog built on one.
use crate::clock::Ticks;
use crate::events::NEVER;

/// Counts one up every `step` ticks while it runs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Counter {
    value: u64,
    since: Ticks,
    step: Ticks,
    running: bool,
}

impl Counter {
    pub const fn new(step: Ticks) -> Self {
        Self { value: 0, since: 0, step, running: false }
    }

    #[inline]
    pub fn at(&self, now: Ticks) -> u64 {
        if self.running { self.value.wrapping_add(now.saturating_sub(self.since) / self.step) } else { self.value }
    }

    /// Brings `value` up to now, keeping the fraction of a step that has passed.
    fn settle(&mut self, now: Ticks) {
        self.value = self.at(now);
        self.since = if self.running { now - now.saturating_sub(self.since) % self.step } else { now };
    }

    pub fn set(&mut self, now: Ticks, value: u64) {
        self.value = value;
        self.since = now;
    }
    pub fn run(&mut self, now: Ticks, on: bool) {
        if on != self.running {
            self.settle(now);
            self.running = on;
            self.since = now;
        }
    }
    pub fn pace(&mut self, now: Ticks, step: Ticks) {
        if step != self.step {
            self.settle(now);
            self.step = step.max(1);
            self.since = now;
        }
    }

    /// The tick at which it has counted `more` further than it shows now.
    pub fn after(&self, now: Ticks, more: u64) -> Ticks {
        if !self.running {
            return NEVER;
        }
        let shown = now.saturating_sub(self.since) / self.step;
        shown.checked_add(more).and_then(|n| n.checked_mul(self.step)).and_then(|t| t.checked_add(self.since)).unwrap_or(NEVER)
    }
}

/// A register that shows one half of a number.
pub(crate) const fn half(value: u64, high: bool) -> u32 {
    if high { (value >> 32) as u32 } else { value as u32 }
}
/// A number after a write to one half of it.
pub(crate) const fn put_half(old: u64, value: u32, high: bool) -> u64 {
    if high { old & 0xFFFF_FFFF | (value as u64) << 32 } else { old & !0xFFFF_FFFF | value as u64 }
}

/// What a watchdog does when a stage runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bite {
    Nothing,
    Interrupt,
    Cpu,
    Core,
    /// Everything but the power management. Only the RTC watchdog can.
    System,
}

impl Bite {
    pub fn from_bits(bits: u32) -> Self {
        match bits {
            0 => Self::Nothing,
            1 => Self::Interrupt,
            2 => Self::Cpu,
            3 => Self::Core,
            _ => Self::System,
        }
    }
}

/// Four stages in a loop, each with its time and its action (TRM 13.2.2).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Watchdog {
    stage: usize,
    /// When the current stage started.
    since: Ticks,
    on: bool,
}

impl Watchdog {
    pub const fn new() -> Self {
        Self { stage: 0, since: 0, on: false }
    }
    pub fn feed(&mut self, now: Ticks) {
        self.stage = 0;
        self.since = now;
    }
    pub fn switch(&mut self, now: Ticks, on: bool) {
        if on && !self.on {
            self.feed(now);
        }
        self.on = on;
    }
    /// The current stage begins again: its clock changed speed or stood still.
    pub fn restart_stage(&mut self, now: Ticks) {
        self.since = now;
    }
    /// The current stage lasts so much longer: its clock stood still.
    pub fn stood_still(&mut self, ticks: Ticks) {
        self.since += ticks;
    }
    /// `hold` is the length of a stage in ticks.
    pub fn next(&self, hold: impl Fn(usize) -> Ticks) -> Ticks {
        if self.on { self.since.saturating_add(hold(self.stage).max(1)) } else { NEVER }
    }
    /// The stage that ran out, if one did.
    pub fn expire(&mut self, now: Ticks, hold: impl Fn(usize) -> Ticks) -> Option<usize> {
        let at = self.next(hold);
        if at > now {
            return None;
        }
        self.since = at;
        let expired = self.stage;
        self.stage = (expired + 1) % 4;
        Some(expired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_counter_keeps_its_fraction_and_says_when_it_gets_there() {
        let mut counter = Counter::new(30);
        counter.run(100, true);
        assert_eq!((counter.at(129), counter.at(130)), (0, 1));
        assert_eq!(counter.after(135, 2), 100 + 3 * 30);
        counter.run(160, false);
        assert_eq!((counter.at(1000), counter.after(1000, 1)), (2, NEVER));
        counter.run(1000, true);
        counter.pace(1060, 10);
        assert_eq!(counter.at(1080), 2 + 2 + 2);
    }

    #[test]
    fn a_watchdog_walks_through_its_stages_unless_fed() {
        let hold = |stage: usize| [100, 50, 10, 10][stage];
        let mut dog = Watchdog::new();
        assert_eq!(dog.next(hold), NEVER);
        dog.switch(1000, true);
        dog.feed(1050);
        assert_eq!(dog.next(hold), 1150);
        assert_eq!(dog.expire(1149, hold), None);
        assert_eq!(dog.expire(1150, hold), Some(0));
        assert_eq!(dog.next(hold), 1200);
        dog.feed(1190);
        assert_eq!(dog.next(hold), 1290);
    }
}

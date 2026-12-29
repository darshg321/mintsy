//! System timer (TRM chapter 11): two 52-bit counters at 16 MHz and three comparators. FreeRTOS takes its tick from it and
//! `esp_timer`, which `millis()` reads, its time. Owner: espsoc.
use crate::clock::Ticks;
use crate::counter::Counter;
use crate::events::{NEVER, slot};
use crate::interrupt::source;
use crate::soc::Soc;

/// Ticks per count of 16 MHz. The chip alternates between 2 and 3 crystal cycles; only the average is kept.
const STEP: Ticks = 30;
const MASK: u64 = (1 << 52) - 1;

#[derive(Debug, Clone, Copy, Default)]
struct Comparator {
    /// `TARGETx_HI/LO` and `TARGETx_CONF` as written.
    wanted: u64,
    conf: u32,
    /// Count of the next alarm, once loaded.
    target: Option<u64>,
    /// The one alarm of target mode is over until the next load.
    struck: bool,
}

impl Comparator {
    fn period(&self) -> u64 {
        u64::from(self.conf & 0x3FF_FFFF)
    }
    fn periodic(&self) -> bool {
        self.conf >> 30 & 1 != 0
    }
    fn unit(&self) -> usize {
        (self.conf >> 31) as usize
    }
}

#[derive(Debug)]
pub(crate) struct Systimer {
    conf: u32,
    units: [Counter; 2],
    load: [u64; 2],
    /// What `UNITn_OP.UPDATE` latched.
    shown: [u64; 2],
    compare: [Comparator; 3],
    raw: u32,
    ena: u32,
}

const CONF_RESET: u32 = 0x4600_0000;

impl Systimer {
    pub fn new() -> Self {
        Self {
            conf: CONF_RESET,
            units: [Counter::new(STEP); 2],
            load: [0; 2],
            shown: [0; 2],
            compare: [Comparator::default(); 3],
            raw: 0,
            ena: 0,
        }
    }

    fn works(&self, comparator: usize) -> bool {
        self.conf >> (24 - comparator) & 1 != 0
    }

    /// When a comparator next strikes.
    fn next(&self, comparator: usize, now: Ticks) -> Ticks {
        let compare = &self.compare[comparator];
        let Some(target) = compare.target.filter(|_| self.works(comparator) && !compare.struck) else { return NEVER };
        let unit = &self.units[compare.unit()];
        // Passed by less than half the range: now. More: the counter has to come round (TRM table 11.4-2, C3 TRM table 10.4-2). A
        // target ahead is waited for, however far it is: ESP-IDF sets the last one but 15 when no timer runs.
        let count = unit.at(now) & MASK;
        if (target..target + (1 << 51) - 1).contains(&count) && count != target {
            return now;
        }
        unit.after(now, target.wrapping_sub(count) & MASK).max(now)
    }
}

const fn halves(value: u64, high: bool) -> u32 {
    if high { (value >> 32) as u32 & 0xF_FFFF } else { value as u32 }
}
const fn put(old: u64, value: u32, high: bool) -> u64 {
    if high { old & 0xFFFF_FFFF | (value as u64 & 0xF_FFFF) << 32 } else { old & !0xFFFF_FFFF | value as u64 }
}

impl Soc {
    pub(crate) fn systimer_reset(&mut self) {
        self.systimer = Systimer::new();
        self.systimer.units[0].run(self.now, true);
        self.systimer_update();
    }

    /// Light sleep stops the crystal and with it both counters. The firmware makes up for it from the RTC timer.
    pub(crate) fn systimer_pause(&mut self, on: bool) {
        let (now, conf) = (self.now, self.systimer.conf);
        for (n, unit) in self.systimer.units.iter_mut().enumerate() {
            unit.run(now, !on && conf >> (30 - n) & 1 != 0);
        }
        self.systimer_update();
    }

    pub(crate) fn systimer_event(&mut self) {
        let now = self.now;
        for index in 0..3 {
            if self.systimer.next(index, now) > now {
                continue;
            }
            self.systimer.raw |= 1 << index;
            let count = self.systimer.units[self.systimer.compare[index].unit()].at(now);
            let compare = &mut self.systimer.compare[index];
            let period = compare.period();
            let again = compare.periodic() && period != 0;
            compare.struck = !again;
            if again && let Some(target) = &mut compare.target {
                // it may be behind by any number of periods: the counter has been loaded, or the comparator was off
                let periods = (count.wrapping_sub(*target) & MASK) / period + 1;
                *target = (*target + periods * period) & MASK;
            }
        }
        self.systimer_update();
    }

    fn systimer_update(&mut self) {
        let timer = &self.systimer;
        let (next, pending) = ((0..3).map(|n| timer.next(n, self.now)).fold(NEVER, Ticks::min), timer.raw & timer.ena);
        self.events.set(slot::SYSTIMER, next);
        for n in 0..3 {
            self.set_source(source::SYSTIMER + n, pending >> n & 1 != 0);
        }
    }

    pub(crate) fn systimer_read(&mut self, offset: u32) -> u32 {
        let timer = &self.systimer;
        let word = (offset / 4) as usize;
        match offset {
            0x00 => timer.conf,
            0x04 | 0x08 => 1 << 29, // VALUE_VALID: latched at once
            0x0C..=0x18 => halves(timer.load[(word - 3) / 2], word % 2 == 1),
            0x1C..=0x30 => halves(timer.compare[(word - 7) / 2].wanted, word % 2 == 1),
            0x34..=0x3C => timer.compare[word - 13].conf,
            0x40..=0x4C => halves(timer.shown[(word - 16) / 2], word % 2 == 0),
            0x64 => timer.ena,
            0x68 => timer.raw,
            0x70 => timer.raw & timer.ena,
            0x74..=0x88 => halves(timer.compare[(word - 29) / 2].target.unwrap_or(0), word % 2 == 0),
            0xFC => 0x201_2251,
            _ => 0,
        }
    }

    pub(crate) fn systimer_write(&mut self, offset: u32, value: u32) {
        let now = self.now;
        let timer = &mut self.systimer;
        let word = (offset / 4) as usize;
        match offset {
            0x00 => {
                timer.conf = value;
                timer.units[0].run(now, value >> 30 & 1 != 0);
                timer.units[1].run(now, value >> 29 & 1 != 0);
            }
            0x04 | 0x08 => {
                if value >> 30 & 1 != 0 {
                    timer.shown[word - 1] = timer.units[word - 1].at(now) & MASK;
                }
                return; // nothing that anybody waits for moves
            }
            0x0C..=0x18 => {
                let load = &mut timer.load[(word - 3) / 2];
                *load = put(*load, value, word % 2 == 1);
            }
            0x1C..=0x30 => {
                let wanted = &mut timer.compare[(word - 7) / 2].wanted;
                *wanted = put(*wanted, value, word % 2 == 1);
            }
            0x34..=0x3C => {
                let compare = &mut timer.compare[word - 13];
                let before = std::mem::replace(&mut compare.conf, value);
                // FreeRTOS loads the period first and selects the mode afterwards
                if compare.periodic() && before >> 30 & 1 == 0 && compare.target.is_some() {
                    compare.target = Some(timer.units[compare.unit()].at(now).wrapping_add(compare.period()) & MASK);
                    compare.struck = false;
                }
            }
            0x50..=0x58 => {
                if value & 1 != 0 {
                    let compare = &mut timer.compare[word - 20];
                    let start = timer.units[compare.unit()].at(now);
                    compare.struck = false;
                    compare.target =
                        Some(if compare.periodic() { start.wrapping_add(compare.period()) & MASK } else { compare.wanted });
                }
            }
            0x5C | 0x60 => {
                if value & 1 != 0 {
                    timer.units[word - 23].set(now, timer.load[word - 23]);
                }
            }
            0x64 => timer.ena = value & 7,
            0x6C => timer.raw &= !value,
            _ => {}
        }
        self.systimer_update();
    }
}

#[cfg(test)]
mod tests {
    use crate::bench;
    use crate::clock::{TICK_HZ, ns};
    use crate::interrupt::source;

    const BASE: u32 = 0x6002_3000;

    #[test]
    fn counts_16_mhz_and_reads_consistently() {
        let (mut soc, mut mem) = bench::bare();
        soc.run_events(&mut mem, TICK_HZ * 300); // 300 s: more than 32 bits
        soc.write_word(&mut mem, BASE + 4, 1 << 30).unwrap();
        let high = u64::from(soc.read_word(&mut mem, BASE + 0x40).unwrap());
        let low = u64::from(soc.read_word(&mut mem, BASE + 0x44).unwrap());
        assert_eq!(high << 32 | low, 300 * 16_000_000);
    }

    /// The tick of FreeRTOS: a period of 16000 counts is 1 ms.
    #[test]
    fn a_period_strikes_every_millisecond_until_cleared() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, BASE + 0x34, 1 << 30 | 0x3E80).unwrap();
        soc.write_word(&mut mem, BASE + 0x50, 1).unwrap();
        soc.write_word(&mut mem, BASE + 0x64, 1).unwrap();
        soc.write_word(&mut mem, BASE, 0x4600_0000 | 1 << 24).unwrap();
        for tick in 1..=3 {
            assert_eq!(ns(soc.events.next()), tick * 1_000_000);
            soc.run_events(&mut mem, TICK_HZ / 1000 * tick);
            assert!(soc.matrix.level(source::SYSTIMER));
            soc.write_word(&mut mem, BASE + 0x6C, 1).unwrap();
            assert!(!soc.matrix.level(source::SYSTIMER));
        }
    }

    #[test]
    fn a_target_strikes_once_and_at_once_when_it_has_passed() {
        let (mut soc, mut mem) = bench::bare();
        soc.run_events(&mut mem, 3000); // count 100
        soc.write_word(&mut mem, BASE, 0x4600_0000 | 1 << 22).unwrap();
        soc.write_word(&mut mem, BASE + 0x64, 4).unwrap();
        soc.write_word(&mut mem, BASE + 0x30, 150).unwrap();
        soc.write_word(&mut mem, BASE + 0x58, 1).unwrap();
        assert_eq!(soc.events.next(), 150 * 30);
        soc.run_events(&mut mem, 150 * 30);
        assert!(soc.matrix.level(source::SYSTIMER + 2));
        soc.write_word(&mut mem, BASE + 0x6C, 4).unwrap();
        soc.run_events(&mut mem, 10_000);
        assert!(!soc.matrix.level(source::SYSTIMER + 2));
        soc.write_word(&mut mem, BASE + 0x58, 1).unwrap(); // the same target again: long past
        soc.run_events(&mut mem, 10_000);
        assert!(soc.matrix.level(source::SYSTIMER + 2));
    }

    /// `esp_timer` sets this one while no timer runs (TRM table 11.4-2, first row).
    #[test]
    fn the_last_target_of_all_is_waited_for() {
        let (mut soc, mut mem) = bench::bare();
        soc.run_events(&mut mem, 3000);
        soc.write_word(&mut mem, BASE, 0x4600_0000 | 1 << 22).unwrap();
        soc.write_word(&mut mem, BASE + 0x64, 4).unwrap();
        soc.write_word(&mut mem, BASE + 0x2C, 0xF_FFFF).unwrap();
        soc.write_word(&mut mem, BASE + 0x30, 0xFFFF_FFF0).unwrap();
        soc.write_word(&mut mem, BASE + 0x58, 1).unwrap();
        soc.run_events(&mut mem, 1_000_000);
        assert!(!soc.matrix.level(source::SYSTIMER + 2));
    }

    /// The counter is loaded with a number far ahead: the comparator strikes once, and next at the first multiple of its period that
    /// is still to come.
    #[test]
    fn a_period_that_is_far_behind_is_caught_up_with_at_once() {
        let (mut soc, mut mem) = bench::bare();
        for (offset, value) in [(0x34, 1 << 30 | 10), (0x50, 1), (0x64, 1), (0x0C, 0x1000), (0x10, 5), (0x5C, 1)] {
            soc.write_word(&mut mem, BASE + offset, value).unwrap();
        }
        soc.write_word(&mut mem, BASE, 0x4600_0000 | 1 << 24).unwrap();
        soc.run_events(&mut mem, 1);
        assert!(soc.matrix.level(source::SYSTIMER));
        let count = (0x1000_u64 << 32) + 5;
        assert_eq!(soc.events.next(), (10 - count % 10) * 30);
    }
}

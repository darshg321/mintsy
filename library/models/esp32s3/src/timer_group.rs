//! Timer groups 0 and 1 (TRM chapter 12): two 54-bit timers each, the main system watchdog (chapter 13), and the counter
//! that measures the slow RTC clock against the crystal. Owner: espsoc.
use crate::clock::{Ticks, XTAL, ticks_of};
use crate::counter::{Bite, Counter, Watchdog};
use crate::events::{NEVER, slot};
use crate::interrupt::source;
use crate::reset::ResetCause;
use crate::rtc::SlowClock;
use crate::soc::Soc;

const MASK: u64 = (1 << 54) - 1;
/// Opens the registers of the watchdog (TRM 13.2.2.3).
pub(crate) const WATCHDOG_KEY: u32 = 0x50D8_3AA1;

#[derive(Debug, Clone, Copy)]
struct Timer {
    config: u32,
    count: Counter,
    shown: u64,
    alarm: u64,
    load: u64,
}

const CONFIG_RESET: u32 = 0x6000_2000;

impl Timer {
    fn new() -> Self {
        Self { config: CONFIG_RESET, count: Counter::new(2), shown: 0, alarm: 0, load: 0 }
    }
    /// Counting down is counting up from the other end, so that one kind of counter does.
    fn turned(&self, value: u64) -> u64 {
        if self.config >> 30 & 1 != 0 { value } else { value.wrapping_neg() & MASK }
    }
    fn value(&self, now: Ticks) -> u64 {
        self.turned(self.count.at(now) & MASK)
    }
    fn set(&mut self, now: Ticks, value: u64) {
        self.count.set(now, self.turned(value & MASK));
    }
    /// TRM 12.2.1: 0 divides by 65536, 1 by 2.
    fn step(&self, apb: Ticks) -> Ticks {
        let divider = match self.config >> 13 & 0xFFFF {
            0 => 0x1_0000,
            1 => 2,
            n => Ticks::from(n),
        };
        divider * if self.config >> 9 & 1 != 0 { XTAL } else { apb }
    }
    fn next(&self, now: Ticks) -> Ticks {
        if self.config >> 10 & 1 == 0 {
            return NEVER;
        }
        // TRM tables 12.2-1 and 12.2-2: passed by less than half the range strikes at once
        let ahead = self.turned(self.alarm).wrapping_sub(self.count.at(now)) & MASK;
        if ahead > 1 << 53 { now } else { self.count.after(now, ahead).max(now) }
    }
}

/// `RTCCALICFG` and `RTCCALICFG2`, and since when it measures.
#[derive(Debug, Clone, Copy)]
struct Calibration {
    config: u32,
    config2: u32,
    started: Option<Ticks>,
}

#[derive(Debug)]
pub(crate) struct TimerGroup {
    timers: [Timer; 2],
    watchdog: Watchdog,
    /// `WDTCONFIG0..5`.
    dog: [u32; 6],
    key: u32,
    calibration: Calibration,
    raw: u32,
    ena: u32,
}

const DOG_RESET: [u32; 6] = [0x0004_C000, 0x0001_0000, 26_000_000, 0x07FF_FFFF, 0x000F_FFFF, 0x000F_FFFF];

impl TimerGroup {
    pub fn new() -> Self {
        Self {
            timers: [Timer::new(); 2],
            watchdog: Watchdog::new(),
            dog: DOG_RESET,
            key: WATCHDOG_KEY,
            calibration: Calibration { config: 0x0001_3000, config2: 0xFFFF_FF98, started: None },
            raw: 0,
            ena: 0,
        }
    }

    /// Length of a watchdog stage. Its clock is the APB clock through a prescaler.
    fn hold(&self, stage: usize, apb: Ticks) -> Ticks {
        Ticks::from(self.dog[2 + stage]).saturating_mul(Ticks::from((self.dog[1] >> 16).max(1)) * apb)
    }
    fn bite(&self, stage: usize) -> Bite {
        Bite::from_bits(self.dog[0] >> (29 - 2 * stage) & 3)
    }
    /// `WDT_FLASHBOOT_MOD_EN`: on after reset, but only group 0 uses it (TRM 13.2.2.4).
    fn guards_boot(&self) -> bool {
        self.dog[0] >> 14 & 1 != 0
    }
}

const fn half(value: u64, high: bool) -> u32 {
    if high { (value >> 32) as u32 } else { value as u32 }
}
const fn put(old: u64, value: u32, high: bool) -> u64 {
    if high { old & 0xFFFF_FFFF | ((value & 0x3F_FFFF) as u64) << 32 } else { old & !0xFFFF_FFFF | value as u64 }
}

impl Soc {
    pub(crate) fn timer_group_reset(&mut self, n: usize) {
        self.timer_group[n] = TimerGroup::new();
        if n == 0 && self.flash_boot {
            self.timer_group[0].watchdog.switch(self.now, true); // guards the boot from flash
        }
        self.timer_group_update(n);
    }

    /// The APB clock runs at another speed from now on.
    pub(crate) fn timer_groups_reclocked(&mut self) {
        let (now, apb) = (self.now, self.clocks.apb);
        for n in 0..2 {
            let group = &mut self.timer_group[n];
            for timer in &mut group.timers {
                timer.count.pace(now, timer.step(apb));
            }
            group.watchdog.restart_stage(now); // what had passed of it is short in comparison
            self.timer_group_update(n);
        }
    }

    /// Light sleep stops the clocks of both groups.
    pub(crate) fn timer_groups_pause(&mut self, on: bool) {
        let now = self.now;
        for n in 0..2 {
            let group = &mut self.timer_group[n];
            for timer in &mut group.timers {
                timer.count.run(now, !on && timer.config >> 31 != 0);
            }
            if !on {
                group.watchdog.restart_stage(now);
            }
            if on { self.events.set(slot::TIMER_GROUP + n, NEVER) } else { self.timer_group_update(n) }
        }
    }

    pub(crate) fn timer_group_event(&mut self, n: usize) {
        let (now, apb) = (self.now, self.clocks.apb);
        let group = &mut self.timer_group[n];
        for (index, timer) in group.timers.iter_mut().enumerate() {
            if timer.next(now) <= now {
                group.raw |= 1 << index;
                timer.config &= !(1 << 10); // one alarm per ALARM_EN
                if timer.config >> 29 & 1 != 0 {
                    timer.set(now, timer.load);
                }
            }
        }
        let holds: [Ticks; 4] = std::array::from_fn(|stage| group.hold(stage, apb));
        while let Some(stage) = group.watchdog.expire(now, |s| holds[s]) {
            // flash boot protection resets in stage 0, whatever the stage says
            let bite = if stage == 0 && group.guards_boot() { Bite::Core } else { group.bite(stage) };
            match bite {
                Bite::Nothing => {}
                Bite::Interrupt => group.raw |= 4,
                Bite::Cpu => {
                    // WDT_PROCPU_RESET_EN and WDT_APPCPU_RESET_EN
                    let (cause, cores) = ([ResetCause::Mwdt0Cpu, ResetCause::Mwdt1Cpu][n], group.dog[0] >> 12 & 3);
                    self.ask_cpu_reset(cause, [cores & 2 != 0, cores & 1 != 0]);
                    break;
                }
                Bite::Core | Bite::System => {
                    self.ask_reset([ResetCause::Mwdt0Core, ResetCause::Mwdt1Core][n]);
                    break;
                }
            }
        }
        self.timer_group_update(n);
    }

    fn timer_group_update(&mut self, n: usize) {
        let (now, apb) = (self.now, self.clocks.apb);
        let group = &self.timer_group[n];
        let next = group.watchdog.next(|s| group.hold(s, apb));
        let next = group.timers.iter().map(|t| t.next(now)).fold(next, Ticks::min);
        let pending = group.raw & group.ena;
        self.events.set(slot::TIMER_GROUP + n, next);
        for bit in 0..3 {
            self.set_source(source::TIMER_GROUP + 3 * n + bit, pending >> bit & 1 != 0);
        }
    }

    fn calibration_read(&self, n: usize, offset: u32) -> u32 {
        let Calibration { config, config2, started } = self.timer_group[n].calibration;
        let clock =
            [SlowClock::RcSlow, SlowClock::RcFastDiv, SlowClock::Crystal32k, SlowClock::RcSlow][(config >> 13 & 3) as usize];
        // Ticks that RTC_CALI_MAX cycles take. `None`: that clock stands still, and the counter runs into its limit.
        let length = self.slow_clock_hz(clock).map(|hz| ticks_of(u64::from(config >> 16 & 0x7FFF), hz));
        let cycling = config >> 12 & 1 != 0;
        let ready = match (started, length) {
            (Some(start), Some(ticks)) => self.now >= start + ticks,
            (None, Some(_)) => cycling,
            _ => false,
        };
        let count = length.filter(|_| ready).map_or(0, |ticks| (ticks / XTAL) as u32);
        match offset {
            0x68 => config & !(1 << 15) | u32::from(ready) << 15,
            0x6C => count << 7 | u32::from(ready && cycling),
            _ => {
                let limit = XTAL * Ticks::from(config2 >> 7);
                config2 & !1 | u32::from(started.is_some_and(|start| !ready && self.now - start > limit))
            }
        }
    }

    pub(crate) fn timer_group_read(&mut self, n: usize, offset: u32) -> u32 {
        let group = &self.timer_group[n];
        let word = (offset / 4) as usize;
        match offset {
            0x00..=0x44 => {
                let timer = &group.timers[word / 9];
                match word % 9 {
                    0 => timer.config,
                    r @ 1..=2 => half(timer.shown, r == 2),
                    r @ 4..=5 => half(timer.alarm, r == 5),
                    r @ 6..=7 => half(timer.load, r == 7),
                    _ => 0, // UPDATE clears itself: the value is latched at once
                }
            }
            0x48..=0x5C => group.dog[word - 18],
            0x64 => group.key,
            0x68 | 0x6C | 0x80 => self.calibration_read(n, offset),
            0x70 => group.ena,
            0x74 => group.raw,
            0x78 => group.raw & group.ena,
            0xF8 => 0x0200_3071,
            _ => 0,
        }
    }

    pub(crate) fn timer_group_write(&mut self, n: usize, offset: u32, value: u32) {
        let (now, apb) = (self.now, self.clocks.apb);
        let group = &mut self.timer_group[n];
        let word = (offset / 4) as usize;
        match offset {
            0x00..=0x44 => {
                let timer = &mut group.timers[word / 9];
                match word % 9 {
                    0 => {
                        let shown = timer.value(now);
                        timer.config = value;
                        timer.count.pace(now, timer.step(apb));
                        if timer.value(now) != shown {
                            timer.set(now, shown); // the direction changed, not the value
                        }
                        timer.count.run(now, value >> 31 != 0);
                    }
                    3 => {
                        timer.shown = timer.value(now);
                        return;
                    }
                    r @ 4..=5 => timer.alarm = put(timer.alarm, value, r == 5),
                    r @ 6..=7 => timer.load = put(timer.load, value, r == 7),
                    8 => timer.set(now, timer.load),
                    _ => {}
                }
            }
            0x48..=0x5C if group.key == WATCHDOG_KEY => {
                group.dog[word - 18] = value;
                let guards = group.guards_boot() && n == 0 && self.flash_boot;
                group.watchdog.switch(now, group.dog[0] >> 31 != 0 || guards);
            }
            0x60 if group.key == WATCHDOG_KEY => group.watchdog.feed(now),
            0x64 => group.key = value,
            0x68 => {
                group.calibration.config = value & !(1 << 15);
                group.calibration.started = (value >> 31 != 0).then_some(now);
                return;
            }
            0x80 => {
                group.calibration.config2 = value;
                return;
            }
            0x70 => group.ena = value & 7,
            0x7C => group.raw &= !value,
            _ => {}
        }
        self.timer_group_update(n);
    }
}

#[cfg(test)]
mod tests {
    use crate::bench;
    use crate::clock::{TICK_HZ, ns};
    use crate::interrupt::source;
    use crate::reset::ResetCause;

    const GROUP: u32 = 0x6002_0000; // group 1

    #[test]
    fn a_timer_counts_microseconds_and_reloads_at_its_alarm() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, 0x600C_0060, 0x400).unwrap(); // PLL: APB at 80 MHz
        soc.write_word(&mut mem, GROUP + 0x10, 1000).unwrap();
        soc.write_word(&mut mem, GROUP + 0x70, 1).unwrap();
        soc.write_word(&mut mem, GROUP, 1 << 31 | 1 << 30 | 1 << 29 | 80 << 13 | 1 << 10).unwrap();
        assert_eq!(ns(soc.events.next()), 1_000_000);
        soc.run_events(&mut mem, TICK_HZ / 1_000_000 * 1250);
        assert!(soc.matrix.level(source::TIMER_GROUP + 3));
        soc.write_word(&mut mem, GROUP + 0x0C, 1).unwrap();
        assert_eq!(soc.read_word(&mut mem, GROUP + 0x04), Ok(250));
        assert_eq!(soc.read_word(&mut mem, GROUP).unwrap() >> 10 & 1, 0); // ALARM_EN clears itself
    }

    #[test]
    fn counting_down_strikes_when_it_gets_to_the_alarm() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, GROUP + 0x18, 500).unwrap();
        soc.write_word(&mut mem, GROUP, 40 << 13 | 1 << 9).unwrap(); // crystal by 40, down
        soc.write_word(&mut mem, GROUP + 0x20, 1).unwrap();
        soc.write_word(&mut mem, GROUP + 0x10, 200).unwrap();
        soc.write_word(&mut mem, GROUP, 1 << 31 | 40 << 13 | 1 << 10 | 1 << 9).unwrap();
        assert_eq!(ns(soc.events.next()), 300_000);
    }

    #[test]
    fn the_watchdog_interrupts_then_resets_unless_fed() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, 0x600C_0060, 0x400).unwrap();
        soc.write_word(&mut mem, GROUP + 0x4C, 40_000 << 16).unwrap(); // 0.5 ms
        soc.write_word(&mut mem, GROUP + 0x50, 10).unwrap();
        soc.write_word(&mut mem, GROUP + 0x54, 20).unwrap();
        soc.write_word(&mut mem, GROUP + 0x48, 1 << 31 | 1 << 29 | 3 << 27).unwrap(); // interrupt, then core reset
        soc.write_word(&mut mem, GROUP + 0x64, 0).unwrap();
        soc.write_word(&mut mem, GROUP + 0x48, 0).unwrap(); // locked: ignored
        assert_eq!(ns(soc.events.next()), 5_000_000);
        soc.run_events(&mut mem, TICK_HZ / 200);
        assert_eq!(soc.read_word(&mut mem, GROUP + 0x74), Ok(4));
        assert_eq!(soc.take_reset(), None);
        soc.run_events(&mut mem, TICK_HZ / 1000 * 15);
        assert_eq!(soc.take_reset(), Some((ResetCause::Mwdt1Core, [true; 2])));
    }

    #[test]
    fn the_slow_clock_is_measured_against_the_crystal() {
        let (mut soc, mut mem) = bench::bare();
        let config = 0x6001_F068;
        soc.write_word(&mut mem, config, 1024 << 16 | 1 << 31).unwrap(); // RC_SLOW_CLK, 1024 cycles
        assert_eq!(soc.read_word(&mut mem, config).unwrap() >> 15 & 1, 0);
        soc.run_events(&mut mem, TICK_HZ / 100);
        assert_eq!(soc.read_word(&mut mem, config).unwrap() >> 15 & 1, 1);
        let cycles = soc.read_word(&mut mem, config + 4).unwrap() >> 7;
        assert_eq!(1024 * 40_000_000 / u64::from(cycles), 136_000);
        // the 32 kHz crystal is not on this board: never ready, and the limit is reached
        soc.write_word(&mut mem, 0x6001_F080, 1000 << 7).unwrap();
        soc.write_word(&mut mem, config, 1 << 16 | 2 << 13 | 1 << 31).unwrap();
        soc.run_events(&mut mem, TICK_HZ / 50);
        assert_eq!(soc.read_word(&mut mem, config).unwrap() >> 15 & 1, 0);
        assert_eq!(soc.read_word(&mut mem, 0x6001_F080).unwrap() & 1, 1);
    }
}

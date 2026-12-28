//! What counts time: the microsecond timer, the watchdog that gives it its tick, and the clock with a calendar (4.6 to 4.8 of
//! the datasheet).
use crate::clocks;
use crate::soc::{Soc, slot};
use crate::time::{NEVER, Ticker};
use cortexm::Cycles;

// WATCHDOG_CTRL
const ENABLE: u32 = 1 << 30;
const TRIGGER: u32 = 1 << 31;

#[derive(Debug)]
pub(crate) struct Timer {
    /// Microseconds, when the watchdog's tick is set up as it should be.
    ticker: Ticker,
    pause: bool,
    /// TIMEHR after a read of TIMELR, TIMELW before a write of TIMEHW.
    latched: u32,
    low: u32,
    alarms: [u32; 4],
    armed: u32,
    raised: u32,
    enable: u32,
    force: u32,
}

impl Timer {
    pub fn new() -> Self {
        Self {
            ticker: Ticker::STOPPED,
            pause: false,
            latched: 0,
            low: 0,
            alarms: [0; 4],
            armed: 0,
            raised: 0,
            enable: 0,
            force: 0,
        }
    }
    pub fn irq(&self, alarm: usize) -> bool {
        (self.raised & self.enable | self.force) >> alarm & 1 != 0
    }
    /// When this alarm goes off: it compares the lower 32 bits (4.6.3).
    fn alarm_at(&self, alarm: usize, now: Cycles) -> Cycles {
        let count = self.ticker.count(now);
        let ahead = u64::from(self.alarms[alarm].wrapping_sub(count as u32));
        // equal means that it goes off now, or was just set to what it is
        self.ticker.when(count + ahead)
    }
}

#[derive(Debug)]
pub(crate) struct Watchdog {
    ctrl: u32,
    load: u32,
    pub reason: u32,
    pub scratch: [u32; 8],
    tick: u32,
    /// Counts down twice per tick, as the chip does by mistake (RP2040-E1).
    left: Ticker,
    /// The value that `left` counted from.
    top: u64,
}

impl Watchdog {
    pub fn new() -> Self {
        Self { ctrl: 0, load: 0, reason: 0, scratch: [0; 8], tick: 0x200, left: Ticker::STOPPED, top: 0 }
    }
    fn remaining(&self, now: Cycles) -> u64 {
        self.top.saturating_sub(self.left.count(now))
    }
    /// Microseconds per second: clk_ref by TICK_CYCLES, if the tick is on.
    fn tick_rate(&self, reference: f64) -> (u64, u64) {
        let cycles = u64::from(self.tick & 0x1FF);
        if self.tick & 0x200 == 0 || cycles == 0 { (0, 1) } else { (reference.round() as u64, cycles) }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Moment {
    /// Second, minute, hour, day of the week; then day, month, year: as in RTC_0 and RTC_1.
    time: u32,
    date: u32,
}

impl Moment {
    fn days(self, always_common: bool) -> u32 {
        let (year, month) = (self.date >> 12, (self.date >> 8) & 15);
        match month {
            4 | 6 | 9 | 11 => 30,
            // "divisible by 4", nothing more (4.8.3)
            2 if year.is_multiple_of(4) && !always_common => 29,
            2 => 28,
            _ => 31,
        }
    }
    fn tick(&mut self, always_common: bool) {
        let (mut second, mut minute) = (self.time & 63, (self.time >> 8) & 63);
        let (mut hour, mut weekday) = ((self.time >> 16) & 31, (self.time >> 24) & 7);
        let (mut day, mut month, mut year) = (self.date & 31, (self.date >> 8) & 15, self.date >> 12);
        second += 1;
        if second >= 60 {
            (second, minute) = (0, minute + 1);
        }
        if minute >= 60 {
            (minute, hour) = (0, hour + 1);
        }
        if hour >= 24 {
            (hour, weekday) = (0, (weekday + 1) % 7);
            day += 1;
            if day > self.days(always_common) {
                (day, month) = (1, month + 1);
            }
            if month > 12 {
                (month, year) = (1, (year + 1) & 0xFFF);
            }
        }
        *self = Self { time: second | minute << 8 | hour << 16 | weekday << 24, date: day | month << 8 | year << 12 };
    }
}

#[derive(Debug, Default)]
pub(crate) struct Rtc {
    divider: u32,
    setup: Moment,
    ctrl: u32,
    alarm: [u32; 2],
    now: Moment,
    latched: u32,
    enable: u32,
    force: u32,
    matched: bool,
}

impl Rtc {
    /// Does the alarm match, in the fields that are switched on?
    fn matches(&self) -> bool {
        let [date, time] = self.alarm;
        if date & (1 << 28) == 0 {
            return false;
        }
        let same = |on: bool, a: u32, b: u32, mask: u32| !on || (a ^ b) & mask == 0;
        same(date & (1 << 24) != 0, date, self.now.date, 0x1F)
            && same(date & (1 << 25) != 0, date, self.now.date, 0xF00)
            && same(date & (1 << 26) != 0, date, self.now.date, 0xFF_F000)
            && same(time & (1 << 28) != 0, time, self.now.time, 0x3F)
            && same(time & (1 << 29) != 0, time, self.now.time, 0x3F00)
            && same(time & (1 << 30) != 0, time, self.now.time, 0x1F_0000)
            && same(time & (1 << 31) != 0, time, self.now.time, 0x700_0000)
    }
    pub fn irq(&self) -> bool {
        (u32::from(self.matched) & self.enable | self.force) & 1 != 0
    }
}

impl Soc {
    /// clk_ref, clk_sys or clk_rtc changed.
    pub(crate) fn timer_rates(&mut self) {
        let sys = self.line.hz();
        let (hz, cycles) = self.watchdog.tick_rate(self.clocks.hz(clocks::REF));
        let ticks = if self.timer.pause { 0 } else { hz };
        self.timer.ticker.set_rate(self.now, ticks, sys * cycles);
        let counts = if self.watchdog.ctrl & ENABLE != 0 { hz * 2 } else { 0 };
        self.watchdog.left.set_rate(self.now, counts, sys * cycles);
        self.timer_schedule();
        self.watchdog_schedule();
        // SysTick can count the same tick (2.4.5.1.1); its calibration value is not filled in on this chip
        self.reference = (sys * cycles).checked_div(hz).unwrap_or(0);
    }

    fn timer_schedule(&mut self) {
        let armed = (0..4).filter(|alarm| (self.timer.armed >> alarm) & 1 != 0);
        let next = armed.map(|alarm| self.timer.alarm_at(alarm, self.now)).min().unwrap_or(NEVER);
        self.set_due(slot::TIMER, next);
    }

    pub(crate) fn timer_event(&mut self) {
        let count = self.timer.ticker.count(self.now) as u32;
        for alarm in 0..4 {
            if (self.timer.armed >> alarm) & 1 != 0 && self.timer.alarms[alarm] == count {
                self.timer.armed &= !(1 << alarm);
                self.timer.raised |= 1 << alarm;
            }
        }
        self.irq_changed();
        self.timer_schedule();
    }

    pub(crate) fn timer_read(&mut self, offset: u32) -> u32 {
        let count = self.timer.ticker.count(self.now);
        match offset {
            0x08 => self.timer.latched,
            0x0C => {
                self.timer.latched = (count >> 32) as u32;
                count as u32
            }
            0x10..=0x1C => self.timer.alarms[(offset as usize - 0x10) / 4],
            0x20 => self.timer.armed,
            0x24 => (count >> 32) as u32,
            0x28 => count as u32,
            0x2C => 7,
            0x30 => self.timer.pause.into(),
            0x34 => self.timer.raised,
            0x38 => self.timer.enable,
            0x3C => self.timer.force,
            0x40 => self.timer.raised & self.timer.enable | self.timer.force,
            _ => 0,
        }
    }

    pub(crate) fn timer_write(&mut self, offset: u32, value: u32) {
        let now = self.now;
        match offset {
            0x00 => self.timer.ticker.set_count(now, u64::from(value) << 32 | u64::from(self.timer.low)),
            0x04 => self.timer.low = value,
            0x10..=0x1C => {
                let alarm = (offset as usize - 0x10) / 4;
                self.timer.alarms[alarm] = value;
                self.timer.armed |= 1 << alarm;
            }
            0x20 => self.timer.armed &= !value,
            0x30 => {
                self.timer.pause = value & 1 != 0;
                self.timer_rates();
            }
            0x34 => self.timer.raised &= !value,
            0x38 => self.timer.enable = value & 15,
            0x3C => self.timer.force = value & 15,
            _ => {}
        }
        self.timer_schedule();
        self.irq_changed();
    }
    pub(crate) fn timer_reset(&mut self) {
        self.timer = Timer::new();
        self.timer_rates();
        self.irq_changed();
    }

    /// See `Bus::steady`: the counter stays for the rest of the microsecond.
    pub(crate) fn timer_steady(&self, offset: u32) -> Cycles {
        match offset {
            0x0C | 0x28 => self.timer.ticker.when(self.timer.ticker.count(self.now) + 1),
            _ => NEVER,
        }
    }

    // ---- watchdog ------------------------------------------------------------------------------------------------------------------

    /// After it has bitten: it is off, its scratch registers and its tick stay.
    pub(crate) fn watchdog_stop(&mut self) {
        self.watchdog.ctrl &= !ENABLE;
        self.timer_rates();
    }
    fn watchdog_schedule(&mut self) {
        let next = if self.watchdog.left.is_running() { self.watchdog.left.when(self.watchdog.top) } else { NEVER };
        self.set_due(slot::WATCHDOG, next);
    }
    /// It was not fed in time.
    pub(crate) fn watchdog_event(&mut self) {
        self.watchdog.reason = 1;
        self.wants_reset = true;
    }

    pub(crate) fn watchdog_read(&self, offset: u32) -> u32 {
        let watchdog = &self.watchdog;
        match offset {
            0x00 => watchdog.ctrl & !0xFF_FFFF | watchdog.remaining(self.now) as u32 & 0xFF_FFFF,
            0x08 => watchdog.reason,
            0x0C..=0x28 => watchdog.scratch[(offset as usize - 0x0C) / 4],
            // RUNNING, and COUNT as if the tick had just happened
            0x2C => watchdog.tick & 0x3FF | (watchdog.tick & 0x200) << 1,
            _ => 0,
        }
    }
    pub(crate) fn watchdog_write(&mut self, offset: u32, value: u32) {
        match offset {
            0x00 => {
                if value & TRIGGER != 0 {
                    self.watchdog.reason = 2;
                    self.wants_reset = true;
                }
                self.watchdog.ctrl = value & 0x4700_0000;
                self.timer_rates();
            }
            0x04 => {
                self.watchdog.load = value & 0xFF_FFFF;
                self.watchdog.top = self.watchdog.load.into();
                self.watchdog.left.set_count(self.now, 0);
                self.watchdog_schedule();
            }
            0x0C..=0x28 => self.watchdog.scratch[(offset as usize - 0x0C) / 4] = value,
            0x2C => {
                self.watchdog.tick = value & 0x3FF;
                self.timer_rates();
            }
            _ => {}
        }
    }

    // ---- calendar ------------------------------------------------------------------------------------------------------------------

    pub(crate) fn rtc_schedule(&mut self) {
        let hz = self.clocks.hz(clocks::RTC);
        let next = if self.rtc.ctrl & 1 != 0 && hz > 0.0 {
            let second = f64::from(self.rtc.divider + 1) / hz;
            self.now + ((second * self.line.hz() as f64).round() as Cycles).max(1)
        } else {
            NEVER
        };
        self.set_due(slot::RTC, next);
    }
    pub(crate) fn rtc_event(&mut self) {
        self.rtc.now.tick(self.rtc.ctrl & (1 << 8) != 0);
        self.rtc.matched = self.rtc.matches();
        self.irq_changed();
        self.rtc_schedule();
    }
    pub(crate) fn rtc_read(&mut self, offset: u32) -> u32 {
        let rtc = &mut self.rtc;
        match offset {
            0x00 => rtc.divider,
            0x04 => rtc.setup.date,
            0x08 => rtc.setup.time,
            0x0C => rtc.ctrl & 0x101 | (rtc.ctrl & 1) << 1,
            0x10 => rtc.alarm[0] | (rtc.alarm[0] >> 28 & 1) << 29,
            0x14 => rtc.alarm[1],
            0x18 => rtc.latched,
            // the time first, which holds the date (4.8.5)
            0x1C => {
                rtc.latched = rtc.now.date;
                rtc.now.time
            }
            0x20 => rtc.matched.into(),
            0x24 => rtc.enable,
            0x28 => rtc.force,
            0x2C => rtc.irq().into(),
            _ => 0,
        }
    }
    pub(crate) fn rtc_write(&mut self, offset: u32, value: u32) {
        let rtc = &mut self.rtc;
        match offset {
            0x00 => rtc.divider = value & 0xFFFF,
            0x04 => rtc.setup.date = value & 0xFF_FF1F,
            0x08 => rtc.setup.time = value & 0x71F_3F3F,
            0x0C => {
                rtc.ctrl = value & 0x101;
                if value & (1 << 4) != 0 {
                    rtc.now = rtc.setup;
                }
                self.rtc_schedule();
            }
            0x10 => rtc.alarm[0] = value & 0x17FF_FF1F,
            0x14 => rtc.alarm[1] = value & 0xF71F_3F3F,
            0x24 => rtc.enable = value & 1,
            0x28 => rtc.force = value & 1,
            _ => {}
        }
        self.rtc.matched = self.rtc.matched && self.rtc.matches();
        self.irq_changed();
    }
    pub(crate) fn rtc_reset(&mut self) {
        self.rtc = Rtc::default();
        self.rtc_schedule();
        self.irq_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calendar_knows_leap_years() {
        let at = |year: u32, month: u32, day: u32| Moment {
            time: 59 | 59 << 8 | 23 << 16 | 6 << 24,
            date: day | month << 8 | year << 12,
        };
        let mut now = at(2024, 2, 28);
        now.tick(false);
        assert_eq!(now, Moment { time: 0, date: 29 | 2 << 8 | 2024 << 12 });
        let mut now = at(2024, 2, 28);
        now.tick(true);
        assert_eq!(now.date, 1 | 3 << 8 | 2024 << 12);
        let mut now = at(2026, 12, 31);
        now.tick(false);
        assert_eq!(now.date, 1 | 1 << 8 | 2027 << 12);
    }
}

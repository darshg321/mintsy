//! RTC calendar, wake-up timer and backup registers (RM0090 chapter 26). Lives in the backup domain: a reset
//! does not touch it. The alarms, tamper inputs and time stamps are not modelled.
use crate::events::{NEVER, slot};
use crate::exti::LINE_RTC_WAKEUP;
use crate::soc::Soc;
use board::Ns;

const SECOND: Ns = 1_000_000_000;

const WUTE: u32 = 1 << 10;
const WUTIE: u32 = 1 << 14;
const FMT: u32 = 1 << 6;

const WUTWF: u32 = 1 << 2;
const SHPF_RSF: u32 = 1 << 5;
const INITS: u32 = 1 << 4;
const INITF: u32 = 1 << 6;
const INIT: u32 = 1 << 7;
const WUTF: u32 = 1 << 10;

#[derive(Debug)]
pub(crate) struct Rtc {
    /// Calendar as seconds since 2000-01-01 00:00, valid at `since`.
    seconds: u64,
    since: Ns,
    running: bool,
    weekday: u32,
    initialised: bool,
    /// TR and DR as written in initialisation mode.
    time: u32,
    date: u32,
    cr: u32,
    isr: u32,
    prer: u32,
    wutr: u32,
    /// 0x18 to 0x4C: alarms, calibration, tamper and time stamp registers, stored but without effect.
    others: [u32; 14],
    /// Position in the 0xCA, 0x53 unlock sequence; 2 = open.
    unlock: u8,
    backup: [u32; 20],
}

impl Rtc {
    pub fn new() -> Self {
        Self {
            seconds: 0,
            since: 0,
            running: false,
            weekday: 1,
            initialised: false,
            time: 0,
            date: 0x2101,
            cr: 0,
            isr: 0,
            prer: 0x007F_00FF,
            wutr: 0xFFFF,
            others: [0; 14],
            unlock: 0,
            backup: [0; 20],
        }
    }
}

fn to_bcd(value: u64) -> u32 {
    ((value / 10) << 4 | (value % 10)) as u32
}
fn from_bcd(value: u32) -> u64 {
    u64::from((value >> 4) * 10 + (value & 15))
}

const MONTH_DAYS: [u64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// Days in a month of 2000 + `year`. Every fourth year is a leap year until 2099.
fn month_days(year: u64, month: u64) -> u64 {
    MONTH_DAYS[(month as usize - 1).min(11)] + u64::from(month == 2 && year.is_multiple_of(4))
}

/// Days since 2000-01-01 of a date with a two-digit year.
fn days_from_date(year: u64, month: u64, day: u64) -> u64 {
    year * 365 + year.div_ceil(4) + (1..month.clamp(1, 12)).map(|m| month_days(year, m)).sum::<u64>() + day.max(1) - 1
}
fn date_from_days(mut days: u64) -> (u64, u64, u64) {
    let mut year = 0;
    while days >= 365 + u64::from(year % 4 == 0) {
        days -= 365 + u64::from(year % 4 == 0);
        year += 1;
    }
    let mut month = 1;
    while days >= month_days(year, month) {
        days -= month_days(year, month);
        month += 1;
    }
    (year % 100, month, days + 1)
}

impl Soc {
    /// Seconds and the fraction of one, right now.
    fn rtc_now(&self) -> (u64, Ns) {
        let passed = if self.rtc.running { self.ns().saturating_sub(self.rtc.since) } else { 0 };
        (self.rtc.seconds + passed / SECOND, passed % SECOND)
    }

    /// The backup domain lost power or was reset through `RCC_BDCR`.
    pub(crate) fn rtc_backup_reset(&mut self) {
        self.rtc = Rtc::new();
        self.events.set(slot::RTC, NEVER);
    }

    /// RTCEN, RTCSEL or an oscillator changed.
    pub(crate) fn rtc_clock_changed(&mut self) {
        if self.chip.family == crate::chip::Family::F1 {
            self.counter_clocked();
            return;
        }
        let prescaler = u64::from((self.rtc.prer >> 16 & 0x7F) + 1) * u64::from((self.rtc.prer & 0x7FFF) + 1);
        // The calendar counts real seconds only when the prescalers match the clock; anything else is a
        // firmware bug that shows up as a stopped clock here.
        let runs = self.rcc.bdcr >> 15 & 1 != 0
            && self.rcc.rtc_hz().is_some_and(|hz| hz.abs_diff(prescaler) * 10 < prescaler)
            && self.rtc.isr & INIT == 0;
        if runs != self.rtc.running {
            let (seconds, fraction) = self.rtc_now();
            self.rtc.seconds = seconds;
            self.rtc.since = self.ns() - if runs { 0 } else { fraction };
            self.rtc.running = runs;
        }
        self.rtc_schedule();
    }

    fn rtc_schedule(&mut self) {
        let Some(hz) = self.rcc.rtc_hz().filter(|_| self.rtc.cr & WUTE != 0) else {
            self.events.set(slot::RTC, NEVER);
            return;
        };
        let period = match self.rtc.cr & 7 {
            n @ 0..=3 => u64::from(self.rtc.wutr + 1) * (16 >> n) * SECOND / hz.max(1),
            n => (u64::from(self.rtc.wutr + 1) + if n >= 6 { 0x1_0000 } else { 0 }) * SECOND,
        };
        let at = self.clock.cycles_at(self.ns() + period);
        self.events.set(slot::RTC, at);
    }

    pub(crate) fn rtc_event(&mut self) {
        self.rtc.isr |= WUTF;
        if self.rtc.cr & WUTIE != 0 {
            self.exti_line(LINE_RTC_WAKEUP, true);
        }
        self.rtc_schedule();
    }

    pub(crate) fn rtc_read(&self, offset: u32) -> u32 {
        let r = &self.rtc;
        let (seconds, fraction) = self.rtc_now();
        match offset {
            0x00 if r.isr & INIT != 0 => r.time,
            0x04 if r.isr & INIT != 0 => r.date,
            0x00 => {
                let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
                let (hour, afternoon) = if r.cr & FMT == 0 { (hour, false) } else { ((hour + 11) % 12 + 1, hour >= 12) };
                to_bcd(hour) << 16 | to_bcd(minute) << 8 | to_bcd(second) | u32::from(afternoon) << 22
            }
            0x04 => {
                let (year, month, day) = date_from_days(seconds / 86_400);
                let start = r.seconds / 86_400;
                let weekday = (u64::from(r.weekday.max(1)) - 1 + seconds / 86_400 - start) % 7 + 1;
                to_bcd(year) << 16 | (weekday as u32) << 13 | to_bcd(month) << 8 | to_bcd(day)
            }
            0x08 => r.cr,
            0x0C => {
                let init = r.isr & INIT != 0;
                r.isr & (INIT | WUTF)
                    | if init { INITF } else { SHPF_RSF }
                    | if r.initialised { INITS } else { 0 }
                    | if r.cr & WUTE == 0 { WUTWF } else { 0 }
                    | 3 // alarm registers may be written
            }
            0x10 => r.prer,
            0x14 => r.wutr,
            0x28 => {
                let steps = u64::from((r.prer & 0x7FFF) + 1);
                (steps - 1 - fraction * steps / SECOND) as u32
            }
            0x18..=0x4C => r.others[((offset - 0x18) / 4) as usize],
            0x50..=0x9C => r.backup[((offset - 0x50) / 4) as usize],
            _ => 0,
        }
    }

    pub(crate) fn rtc_write(&mut self, offset: u32, value: u32) {
        if self.rcc.pwr_cr >> 8 & 1 == 0 {
            return; // DBP: the backup domain is write-protected
        }
        if let 0x50..=0x9C = offset {
            self.rtc.backup[((offset - 0x50) / 4) as usize] = value;
            return;
        }
        if offset == 0x24 {
            self.rtc.unlock = match (value & 0xFF, self.rtc.unlock) {
                (0xCA, _) => 1,
                (0x53, 1) => 2,
                _ => 0,
            };
            return;
        }
        if offset == 0x0C {
            self.rtc.isr &= value | !WUTF;
        }
        if self.rtc.unlock != 2 {
            return;
        }
        let init = self.rtc.isr & INIT != 0;
        match offset {
            0x00 if init => self.rtc.time = value & 0x007F_7F7F,
            0x04 if init => self.rtc.date = value & 0x00FF_FF3F,
            0x08 => {
                self.rtc.cr = value & 0x00FF_FF7F;
                if value & (3 << 8 | 1 << 11) != 0 {
                    self.report_feature(crate::chip::Unit::Rtc, "alarms and time stamps; they never go off");
                }
                self.rtc_schedule();
            }
            0x0C => self.rtc_init_mode(value & INIT != 0),
            0x10 if init => self.rtc.prer = value & 0x007F_7FFF,
            0x14 => self.rtc.wutr = value & 0xFFFF,
            0x18..=0x4C => self.rtc.others[((offset - 0x18) / 4) as usize] = value,
            _ => {}
        }
    }

    fn rtc_init_mode(&mut self, on: bool) {
        if on == (self.rtc.isr & INIT != 0) {
            return;
        }
        if on {
            (self.rtc.time, self.rtc.date) = (self.rtc_read(0x00), self.rtc_read(0x04));
            self.rtc.isr |= INIT;
        } else {
            let (time, date) = (self.rtc.time, self.rtc.date);
            let mut hour = from_bcd(time >> 16 & 0x3F);
            if self.rtc.cr & FMT != 0 {
                hour = hour % 12 + if time >> 22 & 1 != 0 { 12 } else { 0 };
            }
            let days = days_from_date(from_bcd(date >> 16 & 0xFF), from_bcd(date >> 8 & 0x1F), from_bcd(date & 0x3F));
            self.rtc.seconds = days * 86_400 + hour * 3600 + from_bcd(time >> 8 & 0x7F) * 60 + from_bcd(time & 0x7F);
            self.rtc.weekday = date >> 13 & 7;
            self.rtc.since = self.ns();
            self.rtc.initialised = date >> 16 & 0xFF != 0;
            self.rtc.isr &= !INIT;
        }
        self.rtc_clock_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_convert_both_ways() {
        for (date, days) in [((0, 1, 1), 0), ((0, 2, 29), 59), ((1, 1, 1), 366), ((26, 12, 26), 9856)] {
            assert_eq!(days_from_date(date.0, date.1, date.2), days);
            assert_eq!(date_from_days(days), date);
        }
    }
}

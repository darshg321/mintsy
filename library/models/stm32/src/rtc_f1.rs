//! The clock of the F1 (RM0008 chapter 18): a counter of seconds, 32 bits, with an alarm.
use crate::chip::line;
use crate::events::{NEVER, slot};
use crate::soc::Soc;
use board::Ns;

const SECF: u32 = 1;
const ALRF: u32 = 1 << 1;
const OWF: u32 = 1 << 2;
const RSF: u32 = 1 << 3;
const RTOFF: u32 = 1 << 5;
/// Line of the edge detector that the alarm takes besides its interrupt.
const ALARM_LINE: u32 = 17;
const SECOND: u128 = 1_000_000_000;

#[derive(Debug)]
pub(crate) struct Counter {
    crh: u32,
    crl: u32,
    prescaler: u32,
    alarm: u32,
    /// Count at `since`, and the count up to which the flags are set.
    base: u32,
    since: Ns,
    seen: u32,
    /// Ticks per second of the clock in use, 0 while it stands.
    hz: u64,
}

impl Counter {
    pub fn new() -> Self {
        Self { crh: 0, crl: RTOFF, prescaler: 0x8000, alarm: u32::MAX, base: 0, since: 0, seen: 0, hz: 0 }
    }
    fn ticks(&self, now: Ns) -> u128 {
        u128::from(now.saturating_sub(self.since)) * u128::from(self.hz) / SECOND
    }
    fn count(&self, now: Ns) -> u32 {
        self.base.wrapping_add((self.ticks(now) / u128::from(self.prescaler + 1)) as u32)
    }
    /// When the counter will have gone on by so many.
    fn at(&self, steps: u32) -> Option<Ns> {
        let ticks = u128::from(steps) * u128::from(self.prescaler + 1);
        (self.hz > 0).then(|| self.since + (ticks * SECOND).div_ceil(u128::from(self.hz)) as Ns)
    }
    /// Go on from the present count, with whatever has changed.
    fn rebase(&mut self, now: Ns) {
        (self.base, self.since) = (self.count(now), now);
    }
}

impl Soc {
    /// The clock behind the RTC may be another one now.
    pub(crate) fn counter_clocked(&mut self) {
        let now = self.ns();
        let hz = if self.rcc.bdcr >> 15 & 1 != 0 { self.rcc.rtc_hz().unwrap_or(0) } else { 0 };
        if hz != self.counter.hz {
            self.counter.rebase(now);
            self.counter.hz = hz;
        }
        self.counter_update();
    }

    pub(crate) fn counter_update(&mut self) {
        let now = self.ns();
        let c = &mut self.counter;
        let (count, seen) = (c.count(now), c.seen);
        let is_alarm = count != seen && c.alarm.wrapping_sub(seen).wrapping_sub(1) < count.wrapping_sub(seen);
        if count != seen {
            c.crl |= SECF | if count < seen { OWF } else { 0 } | if is_alarm { ALRF } else { 0 };
            c.seen = count;
        }
        let done = count.wrapping_sub(c.base);
        let next = if c.crh & SECF != 0 { done + 1 } else { c.alarm.wrapping_sub(c.base).max(done + 1) };
        // without an interrupt for them the flags are set when somebody looks
        let at = c.at(next).filter(|_| c.crh != 0 || self.exti.waits_for(ALARM_LINE));
        let on = c.crl & c.crh & 7 != 0;
        self.events.set(slot::RTC, at.map_or(NEVER, |at| self.clock.cycles_at(at)));
        self.set_irq(line::EXTI + 22, on);
        if is_alarm {
            self.exti_line(ALARM_LINE, true);
        }
    }

    pub(crate) fn counter_read(&mut self, offset: u32) -> u32 {
        self.counter_update();
        let now = self.ns();
        let c = &self.counter;
        let count = c.count(now);
        match offset {
            0x00 => c.crh,
            0x04 => c.crl | RSF | RTOFF,
            0x10 => (c.prescaler - (c.ticks(now) % u128::from(c.prescaler + 1)) as u32) >> 16,
            0x14 => (c.prescaler - (c.ticks(now) % u128::from(c.prescaler + 1)) as u32) & 0xFFFF,
            0x18 => count >> 16,
            0x1C => count & 0xFFFF,
            _ => 0,
        }
    }

    pub(crate) fn counter_write(&mut self, offset: u32, value: u32) {
        let now = self.ns();
        self.counter_update();
        let is_open = self.rcc.pwr_cr >> 8 & 1 != 0;
        let c = &mut self.counter;
        let half = value & 0xFFFF;
        match offset {
            0x00 => c.crh = value & 7,
            0x04 => c.crl = c.crl & 7 & value | value & 0x10 | RTOFF,
            _ if !is_open => {} // the backup domain is write-protected (RM0008 5.4.1)
            0x08 | 0x0C => {
                c.rebase(now);
                c.prescaler =
                    if offset == 0x08 { (half & 15) << 16 | c.prescaler & 0xFFFF } else { c.prescaler & 0xF_0000 | half };
            }
            0x18 | 0x1C => {
                c.rebase(now);
                c.base = if offset == 0x18 { half << 16 | c.base & 0xFFFF } else { c.base & 0xFFFF_0000 | half };
                c.seen = c.base;
            }
            0x20 => c.alarm = half << 16 | c.alarm & 0xFFFF,
            0x24 => c.alarm = c.alarm & 0xFFFF_0000 | half,
            _ => {}
        }
        self.counter_update();
    }
}

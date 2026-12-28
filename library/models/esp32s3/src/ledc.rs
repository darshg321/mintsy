//! LEDC, eight PWM outputs on four timers (TRM chapter 35). Owner: espio.
//!
//! Nobody needs five thousand edges a second to dim an LED: a PWM faster than 200 Hz is seen by the board as its average
//! voltage, one of 100 kHz or more at half duty as a clock that runs by itself. Slower ones, and those that something inside
//! the chip looks at, are made edge by edge.
use crate::clock::{RC_FAST_HZ, TICK_HZ, Ticks, XTAL};
use crate::events::{NEVER, slot};
use crate::gpio::{Drive, signal};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::{Soc, Unit};
use board::Clock;

const CHANNELS: usize = 8;
const TIMERS: usize = 4;

/// Longest period that is averaged.
const AVERAGED: Ticks = TICK_HZ / 200;
/// Shortest period of a wave that is no clock.
const CLOCK: Ticks = TICK_HZ / 100_000;
/// Steps of a fade closer than this are taken together.
const FADE_STEP: Ticks = TICK_HZ / 1000;

// LEDC_CHn_CONF0_REG
const SIG_OUT_EN: u32 = 1 << 2;
const IDLE_LV: u32 = 1 << 3;
const PARA_UP: u32 = 1 << 4;
const OVF_CNT_EN: u32 = 1 << 15;
// LEDC_CHn_CONF1_REG
const DUTY_INC: u32 = 1 << 30;
const DUTY_START: u32 = 1 << 31;
// LEDC_TIMERx_CONF_REG
const TIMER_PAUSE: u32 = 1 << 22;
const TIMER_RST: u32 = 1 << 23;
const TIMER_PARA_UP: u32 = 1 << 25;

/// Fractions of a tick in which periods are counted.
const FRACTION: u64 = 1 << 16;

#[derive(Debug, Clone, Copy)]
struct Timer {
    conf: u32,
    /// Bits of the counter and divider (18 bits, 8 of them behind the point) in use.
    bits: u32,
    divider: u32,
    /// When the counter was 0, while it runs; else the value it stands at.
    running: Option<Ticks>,
    stopped_at: u32,
    /// Overflows seen when the interrupt was last cleared.
    cleared: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    conf0: u32,
    hpoint: u32,
    duty: u32,
    conf1: u32,
    /// The values in use: `CONF0`, `HPOINT`, and the duty with its four fractional bits.
    live: [u32; 3],
    fade: Option<Fade>,
    /// Next edge of a slow PWM.
    edge_at: Ticks,
}

#[derive(Debug, Clone, Copy)]
struct Fade {
    steps: u32,
    /// Change of the duty per step.
    change: i32,
    /// Ticks per step.
    every: Ticks,
    /// When the last step that has been made was due.
    since: Ticks,
}

impl Fade {
    /// When the next steps are due, as many as fit into `FADE_STEP`.
    fn at(&self) -> Ticks {
        self.since + self.every * (FADE_STEP / self.every).clamp(1, u64::from(self.steps))
    }
}

#[derive(Debug)]
pub(crate) struct Ledc {
    timers: [Timer; TIMERS],
    channels: [Channel; CHANNELS],
    conf: u32,
    raw: u32,
    ena: u32,
}

impl Default for Ledc {
    fn default() -> Self {
        let timer = Timer { conf: TIMER_RST, bits: 0, divider: 0, running: None, stopped_at: 0, cleared: 0 };
        let channel = Channel { conf1: DUTY_INC, edge_at: NEVER, ..Channel::default() };
        Self { timers: [timer; TIMERS], channels: [channel; CHANNELS], conf: 0, raw: 0, ena: 0 }
    }
}

impl Ledc {
    /// Length of one count of a timer, in fractions of a tick. `None`: it does not count.
    fn count(&self, timer: usize, apb: Ticks) -> Option<u64> {
        let source = match self.conf & 3 {
            1 => apb * FRACTION,
            2 => TICK_HZ * FRACTION / RC_FAST_HZ,
            3 => XTAL * FRACTION,
            _ => return None,
        };
        let divider = u64::from(self.timers[timer].divider);
        (divider >= 0x100).then(|| source * divider / 0x100)
    }
    /// Length of a period in fractions of a tick.
    fn period(&self, timer: usize, apb: Ticks) -> Option<u64> {
        Some(self.count(timer, apb)? << self.timers[timer].bits)
    }
    /// Periods that are over, and the counter.
    fn position(&self, timer: usize, now: Ticks, apb: Ticks) -> (u64, u32) {
        let t = &self.timers[timer];
        let (Some(from), Some(count)) = (t.running, self.count(timer, apb)) else { return (t.cleared, t.stopped_at) };
        let counts = u128::from(now - from) * u128::from(FRACTION) / u128::from(count);
        ((counts >> t.bits) as u64, (counts as u64 & ((1 << t.bits) - 1)) as u32)
    }
    fn raw_at(&self, now: Ticks, apb: Ticks) -> u32 {
        let overflowed = |t: &usize| self.timers[*t].running.is_some() && self.position(*t, now, apb).0 > self.timers[*t].cleared;
        (0..TIMERS).filter(overflowed).fold(self.raw, |raw, t| raw | 1 << t)
    }

    /// What a channel puts out, and when that changes by itself.
    fn output(&self, index: usize, now: Ticks, apb: Ticks, watched: bool) -> (Drive, Ticks) {
        let [conf0, hpoint, duty] = self.channels[index].live;
        if conf0 & SIG_OUT_EN == 0 {
            return (Drive::from(conf0 & IDLE_LV != 0), NEVER);
        }
        let timer = (conf0 & 3) as usize;
        let t = &self.timers[timer];
        let top = 1_u32 << t.bits;
        let high = duty >> 4;
        let steady = duty == 0 || high >= top;
        let (Some(from), Some(count), false) = (t.running, self.count(timer, apb), steady) else {
            let level = if steady { high >= top } else { (hpoint..hpoint + high).contains(&t.stopped_at) };
            return (Drive::from(level), NEVER);
        };
        let period = (count << t.bits) / FRACTION;
        if period < AVERAGED && !watched {
            if period <= CLOCK && high * 2 == top {
                let start = crate::clock::ns(now + period / 2);
                let clock = Clock { start, rising: true, hertz: TICK_HZ as u32, divider: period as u32 };
                return (Drive::Clock(clock), NEVER);
            }
            return (Drive::Average(f64::from(duty) / 16.0 / f64::from(top)), NEVER);
        }
        // high from HPOINT on for as many counts as the duty says; the low point may lie behind the overflow
        let (_, position) = self.position(timer, now, apb);
        let (rise, fall) = (hpoint & (top - 1), (hpoint + high) & (top - 1));
        let since_rise = position.wrapping_sub(rise) & (top - 1);
        let level = since_rise < high;
        let counts = u128::from(now - from) * u128::from(FRACTION) / u128::from(count);
        let next = if level { fall } else { rise };
        let wait = match next.wrapping_sub(position) & (top - 1) {
            0 => top,
            n => n,
        };
        let at = ((counts + u128::from(wait)) * u128::from(count)).div_ceil(u128::from(FRACTION)) as Ticks;
        (Drive::from(level), from + at)
    }
}

impl Soc {
    pub(crate) fn ledc_reset(&mut self, mem: &mut Memory) {
        self.ledc = Ledc::default();
        for channel in 0..CHANNELS {
            self.gpio_drive(mem, signal::LEDC_OUT + channel, Some(Drive::Low));
        }
        self.ledc_schedule();
        self.pump(mem);
    }

    /// Something that shapes the outputs has changed.
    fn ledc_changed(&mut self, mem: &mut Memory, channel: usize) {
        let number = signal::LEDC_OUT + channel;
        let (drive, at) = self.ledc.output(channel, self.now, self.clocks.apb, self.gpio.is_watched(number));
        self.ledc.channels[channel].edge_at = at;
        self.gpio_drive(mem, number, Some(drive));
    }
    /// The same for all of them, also when the pads have been routed anew.
    pub(crate) fn ledc_refresh(&mut self, mem: &mut Memory) {
        for channel in 0..CHANNELS {
            if self.ledc.channels[channel].live[0] & SIG_OUT_EN != 0 {
                self.ledc_changed(mem, channel);
            }
        }
        self.ledc_schedule();
    }

    fn ledc_schedule(&mut self) {
        let (now, apb) = (self.now, self.clocks.apb);
        let l = &self.ledc;
        let fades = l.channels.iter().map(|c| c.fade.as_ref().map_or(NEVER, Fade::at));
        let mut at = l.channels.iter().map(|c| c.edge_at).chain(fades).fold(NEVER, Ticks::min);
        let raw = l.raw_at(now, apb);
        for timer in (0..TIMERS).filter(|t| l.ena & !raw & 1 << t != 0) {
            if let (Some(from), Some(period)) = (l.timers[timer].running, l.period(timer, apb)) {
                let next = u128::from(l.position(timer, now, apb).0 + 1) * u128::from(period);
                at = at.min(from + next.div_ceil(u128::from(FRACTION)) as Ticks);
            }
        }
        self.events.set(slot::LEDC, at);
        self.set_source(source::LEDC, raw & self.ledc.ena != 0);
    }

    pub(crate) fn ledc_event(&mut self, mem: &mut Memory) {
        for channel in 0..CHANNELS {
            if let Some(mut fade) = self.ledc.channels[channel].fade
                && fade.at() <= self.now
            {
                let steps = ((self.now - fade.since) / fade.every).min(u64::from(fade.steps)) as u32;
                let live = &mut self.ledc.channels[channel].live[2];
                let duty = i64::from(*live) + i64::from(fade.change) * i64::from(steps);
                *live = duty.clamp(0, 0x7_FFFF) as u32;
                fade.steps -= steps;
                fade.since += fade.every * u64::from(steps);
                self.ledc.channels[channel].fade = (fade.steps > 0).then_some(fade);
                if fade.steps == 0 {
                    self.ledc.raw |= 1 << (4 + channel); // DUTY_CHNG_END
                    self.ledc.channels[channel].conf1 &= !DUTY_START;
                }
                self.ledc_changed(mem, channel);
            } else if self.ledc.channels[channel].edge_at <= self.now {
                self.ledc_changed(mem, channel);
            }
        }
        self.ledc_schedule();
        self.pump(mem);
    }

    /// `PARA_UP`: the channel takes over what has been written.
    fn ledc_update_channel(&mut self, mem: &mut Memory, channel: usize) {
        let (now, apb) = (self.now, self.clocks.apb);
        let period = self.ledc.period((self.ledc.channels[channel].conf0 & 3) as usize, apb).map(|p| (p / FRACTION).max(1));
        let c = &mut self.ledc.channels[channel];
        (c.live[0], c.live[1]) = (c.conf0, c.hpoint);
        if c.conf1 & DUTY_START != 0 {
            c.live[2] = c.duty;
            // LEDC_DUTY_NUM times, every LEDC_DUTY_CYCLE periods, by LEDC_DUTY_SCALE (TRM 35.3.5)
            let (steps, periods, scale) = (c.conf1 >> 20 & 0x3FF, c.conf1 >> 10 & 0x3FF, c.conf1 & 0x3FF);
            let change = (scale << 4) as i32 * if c.conf1 & DUTY_INC != 0 { 1 } else { -1 };
            c.fade = period.map(|period| {
                let every = period * u64::from(periods.max(1));
                Fade { steps: steps.max(1), change, every, since: now }
            });
        }
        if c.conf0 & OVF_CNT_EN != 0 {
            self.report_feature(Unit::Ledc, "counting overflows");
        }
        self.ledc_changed(mem, channel);
    }

    fn ledc_write_timer(&mut self, mem: &mut Memory, timer: usize, value: u32) {
        let (now, apb) = (self.now, self.clocks.apb);
        let position = self.ledc.position(timer, now, apb).1;
        let t = &mut self.ledc.timers[timer];
        t.conf = value & !TIMER_PARA_UP;
        if value & TIMER_PARA_UP != 0 {
            (t.bits, t.divider) = (value & 15, value >> 4 & 0x3_FFFF);
        }
        t.stopped_at = if value & TIMER_RST != 0 { 0 } else { position & ((1 << t.bits) - 1) };
        t.cleared = 0;
        t.running = None;
        if value & (TIMER_RST | TIMER_PAUSE) == 0 {
            let done = u64::from(t.stopped_at);
            let count = self.ledc.count(timer, apb).unwrap_or(0);
            self.ledc.timers[timer].running = Some(now.saturating_sub(done * count / FRACTION));
        }
        self.ledc_refresh(mem);
        self.pump(mem);
    }

    pub(crate) fn ledc_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        let l = &self.ledc;
        match offset {
            0x00..0xA0 => {
                let c = &l.channels[offset as usize / 0x14];
                match offset % 0x14 {
                    0x00 => c.conf0,
                    0x04 => c.hpoint,
                    0x08 => c.duty,
                    0x0C => c.conf1,
                    _ => c.live[2],
                }
            }
            0xA0..0xC0 => {
                let timer = (offset - 0xA0) as usize / 8;
                if offset % 8 == 0 { l.timers[timer].conf } else { l.position(timer, self.now, self.clocks.apb).1 }
            }
            0xC0 => l.raw_at(self.now, self.clocks.apb),
            0xC4 => l.raw_at(self.now, self.clocks.apb) & l.ena,
            0xC8 => l.ena,
            0xD0 => l.conf,
            0xFC => 0x1906_1700,
            _ => 0,
        }
    }

    pub(crate) fn ledc_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        match offset {
            0x00..0xA0 => {
                let index = offset as usize / 0x14;
                let c = &mut self.ledc.channels[index];
                match offset % 0x14 {
                    0x00 => {
                        c.conf0 = value & !PARA_UP;
                        if value & PARA_UP != 0 {
                            self.ledc_update_channel(mem, index);
                            self.ledc_schedule();
                            self.pump(mem);
                        }
                    }
                    0x04 => c.hpoint = value & 0x3FFF,
                    0x08 => c.duty = value & 0x7_FFFF,
                    0x0C => c.conf1 = value,
                    _ => {}
                }
            }
            0xA0..0xC0 if offset % 8 == 0 => self.ledc_write_timer(mem, (offset - 0xA0) as usize / 8, value),
            0xC8 => {
                self.ledc.ena = value & 0xF_FFFF;
                self.ledc_schedule();
            }
            0xCC => {
                let (now, apb) = (self.now, self.clocks.apb);
                self.ledc.raw &= !value;
                for timer in (0..TIMERS).filter(|t| value >> t & 1 != 0) {
                    self.ledc.timers[timer].cleared = self.ledc.position(timer, now, apb).0;
                }
                self.ledc_schedule();
            }
            0xD0 => {
                self.ledc.conf = value;
                self.ledc_refresh(mem);
                self.pump(mem);
            }
            _ => {}
        }
    }
}

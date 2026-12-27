//! Timer registers, interrupts and input capture: the side of the timers that touches the rest of the chip.
use crate::alternate::Signal;
use crate::dma::{NO_STREAM, source};
use crate::events::slot;
use crate::soc::{Soc, Unit};
use crate::timer::{CC1IF, CEN, DMA_ENABLES, Timer, UIF, URS};
use cortexm::Memory;

const COMIF: u32 = 1 << 5;
const TIF: u32 = 1 << 6;
const BIF: u32 = 1 << 7;
/// Overcapture flags start here.
const CC1OF: u32 = 1 << 9;

/// Interrupt numbers: update, capture/compare, trigger and commutation, break.
const IRQ: [[usize; 4]; 14] = [
    [25, 27, 26, 24],
    [28; 4],
    [29; 4],
    [30; 4],
    [50; 4],
    [54; 4],
    [55; 4],
    [44, 46, 45, 43],
    [24; 4],
    [25; 4],
    [26; 4],
    [43; 4],
    [44; 4],
    [45; 4],
];

/// The flags behind each column of `IRQ`.
const FLAG_GROUPS: [u32; 4] = [UIF, 0x1E, COMIF | TIF, BIF];

/// ADC trigger codes of compare channels: (timer, channel) to EXTSEL, or JEXTSEL for the injected group
/// (RM0090 tables 71 and 72). The update events that arrive through TRGO are in `TRGO`.
const REGULAR_TRIGGERS: [(usize, usize, u32); 12] = [
    (0, 0, 0),
    (0, 1, 1),
    (0, 2, 2),
    (1, 1, 3),
    (1, 2, 4),
    (1, 3, 5),
    (2, 0, 7),
    (3, 3, 9),
    (4, 0, 10),
    (4, 1, 11),
    (4, 2, 12),
    (7, 0, 13),
];
const INJECTED_TRIGGERS: [(usize, usize, u32); 11] =
    [(0, 3, 0), (1, 0, 2), (2, 1, 4), (2, 3, 5), (3, 0, 6), (3, 1, 7), (3, 2, 8), (4, 3, 10), (7, 1, 12), (7, 2, 13), (7, 3, 14)];
/// Timer, EXTSEL code, JEXTSEL code of each trigger output; 16 = not connected.
const TRGO: [(usize, u32, u32); 6] = [(0, 16, 1), (1, 6, 3), (2, 8, 16), (3, 16, 9), (4, 16, 11), (7, 14, 16)];

impl Timer {
    /// CR2.MMS: what goes out as TRGO.
    fn trigger_output(&self) -> u32 {
        self.cr2 >> 4 & 7
    }
    /// Flags whose interrupt is enabled.
    fn pending(&self) -> u32 {
        self.sr & self.dier & 0xFF
    }
}

impl Soc {
    fn timer_divider(&self, t: usize) -> u32 {
        self.rcc.tim_div[usize::from(matches!(t, 0 | 7..=10))]
    }

    fn timer_clocked(&self, t: usize) -> bool {
        Unit::Tim(t as u8).clock_bit().is_none_or(|(bus, bit)| self.rcc.enr[bus] >> bit & 1 != 0)
    }

    /// RCC clock gates moved: a timer without its clock stands still.
    pub(crate) fn timers_gated(&mut self) {
        for t in 0..self.tim.len() {
            let clocked = self.timer_clocked(t);
            if self.tim[t].clocked != clocked {
                self.tim[t].advance(self.now);
                self.tim[t].clocked = clocked;
                self.timer_schedule(t);
            }
        }
    }

    pub(crate) fn timer_reset(&mut self, mem: &mut Memory, t: usize) {
        let streams = self.tim[t].streams;
        self.tim[t] =
            Timer { streams, div: self.timer_divider(t), since: self.now, clocked: self.timer_clocked(t), ..Timer::new(t) };
        self.paced_drop(t);
        self.pwm_routed(mem, t);
        self.timer_schedule(t);
    }

    /// An APB prescaler moved. Phases are brought up to date at the old speed first.
    pub(crate) fn timers_reclocked(&mut self) {
        for t in 0..self.tim.len() {
            let div = self.timer_divider(t);
            self.tim[t].advance(self.now);
            self.tim[t].div = div;
            self.timer_schedule(t);
        }
        for n in 0..self.spi.len() {
            self.spi_reclocked(n);
        }
    }

    /// Bring DMA transfers, flags and count up to `now`.
    pub(crate) fn timer_kick(&mut self, mem: &mut Memory, t: usize) {
        self.paced_run(mem, t);
        self.tim[t].advance(self.now);
        self.timer_schedule(t);
    }

    pub(crate) fn timer_event(&mut self, mem: &mut Memory, t: usize) {
        self.paced_run(mem, t);
        let updates = self.tim[t].updates;
        self.tim[t].advance(self.now);
        self.timer_trigger_adc(t, self.tim[t].updates != updates);
        self.pwm_report(mem, t);
        self.timer_schedule(t);
    }

    /// TIM9 to TIM14 share lines with TIM1 and TIM8; TIM2 to TIM7 have one line for everything.
    fn timer_update_irq(&mut self, t: usize) {
        if let 1..=6 = t {
            let on = self.tim[t].pending() != 0;
            self.set_irq(IRQ[t][0], on);
            return;
        }
        for line in IRQ[t] {
            let on = IRQ.iter().zip(&self.tim).any(|(lines, timer)| {
                let pending = timer.pending();
                pending != 0 && lines.iter().zip(FLAG_GROUPS).any(|(l, flags)| *l == line && pending & flags != 0)
            });
            self.set_irq(line, on);
        }
    }

    pub(crate) fn timer_schedule(&mut self, t: usize) {
        let timer = &self.tim[t];
        let mut at = timer.next_interrupt().min(self.paced_next(t)).min(self.pwm_next(t));
        if self.timer_feeds_adc(t) {
            at = at.min(timer.next_overflow());
        }
        self.events.set(slot::TIM + t, at);
        self.timer_update_irq(t);
    }

    pub(crate) fn timer_read(&mut self, mem: &mut Memory, t: usize, offset: u32) -> u32 {
        if self.paced_active(t) {
            self.timer_kick(mem, t);
        } else {
            self.tim[t].advance(self.now);
        }
        let timer = &mut self.tim[t];
        match offset {
            0x00 => timer.cr1,
            0x04 => timer.cr2,
            0x08 => timer.smcr,
            0x0C => timer.dier,
            0x10 => timer.sr,
            0x18 => timer.ccmr[0],
            0x1C => timer.ccmr[1],
            0x20 => timer.ccer,
            0x24 => timer.count(),
            0x28 => timer.psc,
            0x2C => timer.arr,
            0x30 => timer.rcr,
            0x34..=0x40 => {
                let channel = ((offset - 0x34) / 4) as usize;
                if !timer.is_output(channel) {
                    timer.sr &= !(CC1IF << channel); // reading a capture acknowledges it
                }
                let value = timer.ccr[channel];
                self.timer_schedule(t);
                value
            }
            0x44 => timer.bdtr,
            0x48 => timer.dcr,
            0x4C => {
                let register = (timer.dcr & 31) * 4;
                if register == 0x4C { 0 } else { self.timer_read(mem, t, register) }
            }
            0x50 => timer.or,
            _ => 0,
        }
    }

    pub(crate) fn timer_write(&mut self, mem: &mut Memory, t: usize, offset: u32, value: u32) {
        self.paced_run(mem, t);
        let now = self.now;
        let timer = &mut self.tim[t];
        timer.advance(now);
        let half = value & 0xFFFF;
        let mut outputs = false;
        match offset {
            0x00 => {
                let started = timer.cr1 & CEN == 0 && value & CEN != 0;
                timer.cr1 = half & 0x3FF;
                if started {
                    timer.since = now;
                    if timer.trigger_output() == 1 {
                        self.adc_trigger_output(t);
                    }
                }
                outputs = true;
            }
            0x04 => timer.cr2 = half,
            0x08 => {
                timer.smcr = half;
                if value & 1 << 14 != 0 || !matches!(value & 7, 0) {
                    let what = "slave, encoder and external clock modes; the counter goes on with its internal clock";
                    self.report_feature(Unit::Tim(t as u8), what);
                }
            }
            0x0C => timer.dier = half & 0x7FFF,
            0x10 => timer.sr &= half, // flags are cleared by writing zero
            0x14 => {
                if value & 1 != 0 {
                    timer.force_update(now);
                }
                timer.sr |= value & (0x1E | COMIF | TIF | BIF);
                let quiet = timer.cr1 & URS != 0;
                if value & 1 != 0 && matches!(timer.trigger_output(), 0 | 2) {
                    self.adc_trigger_output(t);
                }
                for event in (0..5).filter(|e| value >> e & 1 != 0 && !(*e == source::UPDATE && quiet)) {
                    self.paced_once(mem, t, event);
                }
                outputs = value & 1 != 0;
            }
            0x18 | 0x1C => {
                timer.ccmr[usize::from(offset == 0x1C)] = half;
                outputs = true;
            }
            0x20 => {
                timer.ccer = half;
                outputs = true;
            }
            0x24 => timer.set_count(value),
            0x28 => timer.psc = half,
            0x2C => {
                timer.arr = value & timer.mask;
                outputs = true;
            }
            0x30 => timer.rcr = if timer.advanced { value & 0xFF } else { 0 },
            0x34..=0x40 => {
                let channel = ((offset - 0x34) / 4) as usize;
                if channel < timer.channels {
                    timer.ccr[channel] = value & timer.mask;
                    outputs = true;
                }
            }
            0x44 if timer.advanced => {
                timer.bdtr = half;
                outputs = true;
            }
            0x48 => timer.dcr = value & 0x1F1F,
            0x4C => {
                let register = (timer.dcr & 31) * 4;
                if register != 0x4C {
                    self.timer_write(mem, t, register, value);
                }
                return;
            }
            0x50 => timer.or = half,
            _ => {}
        }
        self.tim[t].load_direct();
        if outputs {
            self.pwm_changed(mem, t, offset == 0x14);
        }
        self.timer_schedule(t);
    }

    /// A pad routed to a channel changed level: input capture (RM0090 17.3.5).
    pub(crate) fn timer_input(&mut self, mem: &mut Memory, t: usize, input: usize, high: bool) {
        self.timer_kick(mem, t);
        for channel in [input, input ^ 1] {
            let timer = &mut self.tim[t];
            if channel >= timer.channels {
                continue;
            }
            // CCxS: 1 = own input, 2 = the neighbour's
            let wanted = if channel == input { 1 } else { 2 };
            let (mode, enable) = (timer.channel_mode(channel), timer.channel_enable(channel));
            if mode & 3 != wanted || enable & 1 == 0 {
                continue;
            }
            let edge = match enable >> 1 & 5 {
                0 => high,
                1 => !high,
                5 => true,
                _ => false,
            };
            if !edge {
                continue;
            }
            if timer.skip[channel] > 0 {
                timer.skip[channel] -= 1;
                continue;
            }
            timer.skip[channel] = (1 << (mode >> 2 & 3)) - 1;
            let flag = CC1IF << channel;
            if timer.sr & flag != 0 {
                timer.sr |= CC1OF << channel;
            }
            timer.sr |= flag;
            timer.ccr[channel] = timer.count();
            timer.live.ccr[channel] = timer.ccr[channel];
            let request = source::CHANNEL + channel;
            let (stream, value) = (timer.streams[request], timer.ccr[channel]);
            if timer.dier >> DMA_ENABLES >> request & 1 != 0 && stream != NO_STREAM {
                timer.sr &= !flag; // the DMA reads CCRx
                self.dma_push(mem, stream, value);
            }
        }
        self.timer_schedule(t);
    }

    fn timer_feeds_adc(&self, t: usize) -> bool {
        self.tim[t].running()
            && (TRGO.iter().any(|(timer, regular, injected)| {
                *timer == t
                    && self.tim[t].trigger_output() >= 2
                    && (self.adc_waits(*regular, false) || self.adc_waits(*injected, true))
            }) || REGULAR_TRIGGERS.iter().any(|(timer, _, code)| *timer == t && self.adc_waits(*code, false))
                || INJECTED_TRIGGERS.iter().any(|(timer, _, code)| *timer == t && self.adc_waits(*code, true)))
    }

    /// TRGO of this timer pulses.
    fn adc_trigger_output(&mut self, t: usize) {
        for (_, regular, injected) in TRGO.into_iter().filter(|(timer, ..)| *timer == t) {
            self.adc_trigger(regular, false);
            self.adc_trigger(injected, true);
        }
    }

    /// Start the conversions that wait for this timer, at the start of a period. Compare events are taken there
    /// too, a fraction of a period early: the board's voltages do not move in between.
    fn timer_trigger_adc(&mut self, t: usize, updated: bool) {
        let timer = &self.tim[t];
        if timer.phase != 0 || timer.since != self.now || !self.timer_feeds_adc(t) {
            return;
        }
        // 2: update event, 3: compare pulse, 4..7: the reference of a channel
        if timer.trigger_output() >= 3 || timer.trigger_output() == 2 && updated {
            self.adc_trigger_output(t);
        }
        for (triggers, injected) in [(&REGULAR_TRIGGERS[..], false), (&INJECTED_TRIGGERS[..], true)] {
            for (_, channel, code) in triggers.iter().filter(|(timer, ..)| *timer == t) {
                if self.tim[t].channel_enable(*channel) & 1 != 0 {
                    self.adc_trigger(*code, injected);
                }
            }
        }
    }

    /// The timer a pad's signal belongs to moved to or from a pad.
    pub(crate) fn pwm_routed(&mut self, mem: &mut Memory, t: usize) {
        self.pwm_changed(mem, t, false);
        self.timer_schedule(t);
    }

    pub(crate) fn channel_pad(&self, t: usize, channel: usize, inverted: bool) -> Option<board::PinId> {
        let (t, channel) = (t as u8, channel as u8);
        self.gpio.pad(if inverted { Signal::Inverted(t, channel) } else { Signal::Channel(t, channel) })
    }
}

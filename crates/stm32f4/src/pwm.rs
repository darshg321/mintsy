//! What timer channels put on their pads.
//!
//! Steady outputs are levels. PWM slower than about 20 kHz is sent as one `Wave` per period, repeated when
//! something changes and at least every millisecond, which is all a servo or an ESC needs to see. Faster PWM
//! only ever feeds an RC filter, so the pad drives the average voltage.
use crate::events::NEVER;
use crate::gpio::Output;
use crate::soc::Soc;
use crate::timer::Timer;
use board::Wave;
use cortexm::{Cycles, Memory};

const FAST_NS: u64 = 50_000;
const REFRESH_NS: u64 = 1_000_000;

const CCE: u32 = 1;
const CCP: u32 = 1 << 1;
const CCNE: u32 = 1 << 2;
const CCNP: u32 = 1 << 3;
const MOE: u32 = 1 << 15;

#[derive(Debug)]
pub(crate) struct Pwm {
    /// Resting state of `CHx` and `CHxN`.
    pub output: [Output; 4],
    pub inverted: [Output; 4],
    /// Channels that pulse slowly enough to be sent as waves.
    waves: u8,
    /// The next period differs from the last one that was sent.
    changed: bool,
    sent: Cycles,
}

impl Default for Pwm {
    fn default() -> Self {
        Self { output: [Output::Off; 4], inverted: [Output::Off; 4], waves: 0, changed: false, sent: 0 }
    }
}

/// Reference signal of a channel over one period.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    Steady(bool),
    /// High for this part of the period, from its start; or low for it, then high.
    Pulse {
        ticks: u64,
        high_first: bool,
    },
}

/// `CHx` and `CHxN` as (enabled, active low). With both on, `CHxN` carries the complement of the reference;
/// alone it carries the reference itself (RM0090 table 98, 17.3.11).
pub(crate) fn output_pair(enable: u32) -> [(bool, bool); 2] {
    let complement = enable & CCE != 0;
    [(enable & CCE != 0, enable & CCP != 0), (enable & CCNE != 0, (enable & CCNP != 0) != complement)]
}

impl Timer {
    fn shape(&self, channel: usize) -> Shape {
        self.shape_with(channel, self.live.ccr[channel])
    }

    /// The reference signal over one period with this compare value.
    fn shape_with(&self, channel: usize, ccr: u32) -> Shape {
        let arr = self.live.arr;
        let period = self.period(arr);
        // ticks per period with CNT < CCR
        let below = if self.cr1 >> 5 & 3 != 0 { u64::from(ccr) * 2 } else { u64::from(ccr) }.min(period);
        let pulse = |high_first: bool| match below {
            0 => Shape::Steady(!high_first),
            b if b == period => Shape::Steady(high_first),
            _ if !self.running() => Shape::Steady((self.count() < ccr) == high_first),
            ticks => Shape::Pulse { ticks, high_first },
        };
        match self.channel_mode(channel) >> 4 & 7 {
            3 => Shape::Pulse { ticks: period.div_ceil(2), high_first: true }, // toggle: seen as 50 %
            5 => Shape::Steady(true),
            6 => pulse(true),
            7 => pulse(false),
            _ => Shape::Steady(false),
        }
    }

    /// Levels of the reference in a period with this compare value: (tick, level), the first at tick 0.
    pub fn reference(&self, channel: usize, ccr: u32) -> [Option<(u64, bool)>; 2] {
        match self.shape_with(channel, ccr) {
            Shape::Steady(high) => [Some((0, high)), None],
            Shape::Pulse { ticks, high_first } => [Some((0, high_first)), Some((ticks, !high_first))],
        }
    }

    pub fn outputs_on(&self) -> bool {
        self.ccer != 0 && (!self.advanced || self.bdtr & MOE != 0)
    }
    /// Values written to preloaded registers wait for the next update.
    fn waiting(&self) -> bool {
        self.live.psc != self.psc || self.live.arr != self.arr || self.live.ccr != self.ccr
    }
}

impl Soc {
    /// Something that shapes the outputs may have changed. `restarted`: the period began this very moment.
    pub(crate) fn pwm_changed(&mut self, mem: &mut Memory, t: usize, restarted: bool) {
        if self.tim[t].channels == 0 {
            return;
        }
        let timer = &self.tim[t];
        let on = timer.outputs_on();
        let period = self.clock.ns(self.now + timer.period(timer.live.arr) * timer.tick()) - self.ns();
        let (mut output, mut inverted, mut waves) = ([Output::Off; 4], [Output::Off; 4], 0);
        for channel in (0..timer.channels).filter(|c| on && timer.is_output(*c)) {
            let enable = timer.channel_enable(channel);
            let shape = timer.shape(channel);
            let state = |active_low: bool| match shape {
                Shape::Steady(high) => Output::from(high != active_low),
                Shape::Pulse { ticks, high_first } if period < FAST_NS => {
                    let duty = ticks as f64 / timer.period(timer.live.arr) as f64;
                    Output::Average(if high_first == active_low { 1.0 - duty } else { duty })
                }
                Shape::Pulse { .. } => Output::from(active_low), // rests inactive between waves
            };
            let [(on, active_low), (inverted_on, inverted_low)] = output_pair(enable);
            if on {
                output[channel] = state(active_low);
            }
            if inverted_on {
                inverted[channel] = state(inverted_low);
            }
            if matches!(shape, Shape::Pulse { .. }) && period >= FAST_NS && enable & (CCE | CCNE) != 0 {
                waves |= 1 << channel;
            }
        }
        let pwm = &mut self.tim[t].pwm;
        let moved: u8 =
            (0..4).filter(|c| pwm.output[*c] != output[*c] || pwm.inverted[*c] != inverted[*c]).fold(0, |m, c| m | 1 << c);
        (pwm.output, pwm.inverted, pwm.waves, pwm.changed) = (output, inverted, waves, waves != 0);
        if moved != 0 {
            for channel in (0..4).filter(|c| moved >> c & 1 != 0) {
                self.gpio_apply_signal(crate::alternate::Signal::Channel(t as u8, channel as u8));
                self.gpio_apply_signal(crate::alternate::Signal::Inverted(t as u8, channel as u8));
            }
            self.pump(mem);
        }
        if restarted && waves != 0 {
            self.pwm_send(mem, t);
        }
    }

    /// When the outputs next need attention: at the start of a period.
    pub(crate) fn pwm_next(&self, t: usize) -> Cycles {
        let timer = &self.tim[t];
        if !timer.outputs_on() || !timer.running() || self.paced_feeds_channels(t) {
            return NEVER;
        }
        let next = timer.next_overflow();
        if timer.waiting() || timer.pwm.changed {
            return next;
        }
        if timer.pwm.waves == 0 {
            return NEVER;
        }
        let wanted = timer.pwm.sent + REFRESH_NS * self.clock.hz() / 1_000_000_000;
        let period = timer.period(timer.live.arr) * timer.tick();
        next + wanted.saturating_sub(next).div_ceil(period) * period
    }

    /// Called at timer events: at the start of a period, send it if it is due.
    pub(crate) fn pwm_report(&mut self, mem: &mut Memory, t: usize) {
        let timer = &self.tim[t];
        if !timer.outputs_on() || timer.phase != 0 || timer.since != self.now || self.paced_feeds_channels(t) {
            return;
        }
        let refresh = self.now >= timer.pwm.sent + REFRESH_NS * self.clock.hz() / 1_000_000_000;
        if timer.pwm.changed || refresh || timer.pwm.waves == 0 {
            self.pwm_changed(mem, t, true);
        }
    }

    fn pwm_send(&mut self, mem: &mut Memory, t: usize) {
        let timer = &self.tim[t];
        let (start, tick) = (self.ns(), timer.tick());
        let length = self.clock.ns(self.now + timer.period(timer.live.arr) * tick) - start;
        self.fabric.advance_to(start);
        let waves = timer.pwm.waves;
        for channel in (0..4).filter(|c| waves >> c & 1 != 0) {
            let timer = &self.tim[t];
            let Shape::Pulse { ticks, high_first } = timer.shape(channel) else { continue };
            let enable = timer.channel_enable(channel);
            let turn = (self.clock.ns(self.now + ticks * tick) - start) as u32;
            for ((on, active_low), is_inverted) in output_pair(enable).into_iter().zip([false, true]) {
                let Some(pad) = self.channel_pad(t, channel, is_inverted).filter(|_| on) else { continue };
                let first = high_first != active_low;
                let wave = Wave { start, length, idle_high: active_low, edges: vec![(0, first), (turn, !first)] };
                self.fabric.mcu_send_wave(pad, wave);
            }
        }
        let pwm = &mut self.tim[t].pwm;
        (pwm.sent, pwm.changed) = (self.now, false);
        self.pump(mem);
    }
}

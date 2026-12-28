//! DMA transfers paced by a timer (`TIMx_UP`, `TIMx_CHy` requests).
//!
//! Betaflight bit-bangs `DShot` this way: 51 words from memory to a port's BSRR, one per compare match, then a
//! few hundred reads of IDR to record the ESC's answer. The whole transfer is worked out at its end: outgoing
//! words become one `Wave` per pad, and incoming samples are read out of the waves other parts sent.
use crate::chip::{Family, Unit};
use crate::dma::{Cursor, NO_STREAM, source};
use crate::events::NEVER;
use crate::gpio::MODE_INPUT;
use crate::pwm::output_pair;
use crate::soc::Soc;
use crate::timer::{DMA_ENABLES, Train};
use board::Wave;
use cortexm::{Cycles, Memory};

/// A transfer that takes longer is handed to the board in pieces.
const PIECE_NS: u64 = 1_000_000;

const IDR: u32 = 0x10;
const ODR: u32 = 0x14;
const BSRR: u32 = 0x18;
const CCR1: u32 = 0x34;
const DMAR: u32 = 0x4C;

/// Where the paced items go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// ODR or BSRR of a port.
    Port(usize, u32),
    /// Compare registers of the pacing timer: first register, registers per event.
    Channels(u32, u32),
    Other(u32),
}

/// Items already taken from memory but not yet shown to the board.
#[derive(Debug, Default)]
pub(crate) struct Feed {
    target: Option<Target>,
    /// Moment, value, register.
    items: Vec<(Cycles, u32, u32)>,
    step: Cycles,
}

/// The F1 has the data registers of its ports elsewhere.
fn older_pads(unit: Unit, family: Family) -> bool {
    family == Family::F1 && matches!(unit, Unit::Gpio(_))
}

impl Soc {
    /// The stream serving `event` of timer `t`, if the timer requests it.
    fn paced_stream(&self, t: usize, event: usize) -> Option<usize> {
        let timer = &self.tim[t];
        let stream = timer.streams[event];
        (stream != NO_STREAM && timer.dier >> DMA_ENABLES >> event & 1 != 0).then_some(usize::from(stream))
    }

    pub(crate) fn paced_active(&self, t: usize) -> bool {
        self.tim[t].dier >> DMA_ENABLES != 0 && (0..source::COUNT).any(|event| self.paced_stream(t, event).is_some())
    }

    fn paced_target(&self, t: usize, stream: usize) -> Target {
        let address = self.dma.streams[stream].par;
        let unit = self.chip.block(address).unit;
        let offset = match address & 0x3FF {
            0x0C if older_pads(unit, self.chip.family) => ODR,
            0x10 if older_pads(unit, self.chip.family) => BSRR,
            0x08 if older_pads(unit, self.chip.family) => IDR,
            offset if older_pads(unit, self.chip.family) => offset | 0x400, // none of the data registers
            offset => offset,
        };
        match unit {
            Unit::Gpio(port) if matches!(offset, ODR | BSRR) => Target::Port(usize::from(port), offset),
            Unit::Tim(n) if usize::from(n) == t && offset == DMAR => {
                let dcr = self.tim[t].dcr;
                Target::Channels((dcr & 31) * 4, (dcr >> 8 & 31) + 1)
            }
            Unit::Tim(n) if usize::from(n) == t && (CCR1..CCR1 + 16).contains(&offset) => Target::Channels(offset, 1),
            _ => Target::Other(address),
        }
    }

    /// True while DMA writes this timer's compare values, so that `pwm` leaves the pads to us.
    pub(crate) fn paced_feeds_channels(&self, t: usize) -> bool {
        self.tim[t].dier >> DMA_ENABLES != 0
            && (0..source::COUNT).any(|event| {
                self.paced_stream(t, event)
                    .is_some_and(|s| self.dma.streams[s].outgoing() && matches!(self.paced_target(t, s), Target::Channels(..)))
            })
    }

    /// Timer events that will happen with one stream serving them, and how many items each moves.
    fn paced_train(&self, t: usize, event: usize) -> Option<(usize, Train, u32)> {
        let stream = self.paced_stream(t, event)?;
        Some((stream, self.tim[t].train(event)?, self.paced_per_event(t, stream)))
    }

    /// Items one request moves: more than one only for bursts through DMAR.
    fn paced_per_event(&self, t: usize, stream: usize) -> u32 {
        match self.paced_target(t, stream) {
            Target::Channels(_, count) => count,
            _ => 1,
        }
    }

    /// EGR raised an event by hand: its request moves one round of items right away.
    pub(crate) fn paced_once(&mut self, mem: &mut Memory, t: usize, event: usize) {
        let Some(stream) = self.paced_stream(t, event) else { return };
        let per_event = self.paced_per_event(t, stream);
        let timer = &self.tim[t];
        let train = Train::once(self.now, timer.period(timer.live.arr) * timer.tick());
        self.paced_move(mem, (t, event), stream, (&train, per_event), 0, per_event);
    }

    /// Next moment a paced transfer needs attention.
    pub(crate) fn paced_next(&self, t: usize) -> Cycles {
        if self.tim[t].dier >> DMA_ENABLES == 0 {
            return NEVER;
        }
        let piece = self.now + PIECE_NS * self.clock.hz() / 1_000_000_000;
        (0..source::COUNT)
            .filter_map(|event| self.paced_train(t, event))
            .map(|(stream, train, per_event)| {
                let events = self.dma.streams[stream].until_flag().div_ceil(per_event).max(1);
                train.at(events - 1).min(piece.max(train.at(0)))
            })
            .fold(NEVER, Cycles::min)
    }

    /// Move every item that was due by `now`. Must run before the timer's phase is advanced.
    pub(crate) fn paced_run(&mut self, mem: &mut Memory, t: usize) {
        if self.tim[t].dier >> DMA_ENABLES == 0 && self.tim[t].feeds.iter().all(|f| f.items.is_empty()) {
            return;
        }
        for event in 0..source::COUNT {
            while let Some((stream, train, per_event)) = self.paced_train(t, event) {
                let moved = self.tim[t].moved[event];
                let due = train.due(self.now).saturating_mul(per_event).saturating_sub(moved);
                if due == 0 || !self.paced_move(mem, (t, event), stream, (&train, per_event), moved, due) {
                    break;
                }
            }
            self.tim[t].moved[event] = 0;
            let first = self.tim[t].feeds[event].items.first().map(|(at, ..)| *at);
            let stopped = self.paced_stream(t, event).is_none();
            if first.is_some_and(|at| stopped || self.clock.ns(self.now) - self.clock.ns(at) >= PIECE_NS) {
                self.paced_flush(mem, t, event);
            }
        }
    }

    /// Move up to `due` items, at most to the end of the buffer. False if the stream broke down.
    fn paced_move(
        &mut self,
        mem: &mut Memory,
        (t, event): (usize, usize),
        stream: usize,
        (train, per_event): (&Train, u32),
        moved: u32,
        due: u32,
    ) -> bool {
        let cursor = self.dma.streams[stream].cursor();
        let count = due.min(cursor.left);
        let done = if self.dma.streams[stream].outgoing() {
            self.paced_send(mem, (t, event), &cursor, (train, per_event), moved, count)
        } else {
            self.paced_capture(mem, stream, &cursor, train, moved, count)
        };
        if !done {
            self.dma_fail(stream);
            return false;
        }
        self.tim[t].moved[event] = moved + count;
        self.dma_advance(stream, count);
        if count == cursor.left {
            self.paced_flush(mem, t, event);
        }
        true
    }

    fn paced_send(
        &mut self,
        mem: &mut Memory,
        (t, event): (usize, usize),
        cursor: &Cursor,
        (train, per_event): (&Train, u32),
        moved: u32,
        count: u32,
    ) -> bool {
        let Some(stream) = self.paced_stream(t, event) else { return false };
        let target = self.paced_target(t, stream);
        for item in 0..count {
            let Some(value) = cursor.load(mem, item) else { return false };
            let index = moved + item;
            match target {
                Target::Other(address) => {
                    let _ = self.write_word(mem, address & !3, value); // the bridge ignores what is not there
                }
                Target::Port(_, register) => self.paced_keep(t, event, (train.at(index), value, register)),
                Target::Channels(first, _) => {
                    let register = first + index % per_event * 4;
                    self.paced_keep(t, event, (train.at(index / per_event), value, register));
                }
            }
        }
        let feed = &mut self.tim[t].feeds[event];
        (feed.target, feed.step) = (Some(target), train.step);
        true
    }

    fn paced_keep(&mut self, t: usize, event: usize, item: (Cycles, u32, u32)) {
        self.tim[t].feeds[event].items.push(item);
    }

    /// Show the collected items to the board.
    fn paced_flush(&mut self, mem: &mut Memory, t: usize, event: usize) {
        let feed = std::mem::take(&mut self.tim[t].feeds[event]);
        if !feed.items.is_empty() {
            match feed.target {
                Some(Target::Port(port, _)) => self.paced_port(mem, port, &feed),
                Some(Target::Channels(..)) => self.paced_channels(mem, t, &feed),
                _ => {}
            }
        }
        let Feed { mut items, .. } = feed;
        items.clear();
        self.tim[t].feeds[event].items = items; // keep the storage
    }

    fn paced_port(&mut self, mem: &mut Memory, port: usize, feed: &Feed) {
        let [(first, ..), .., (last, ..)] = feed.items[..] else {
            let (_, value, register) = feed.items[0];
            return self.gpio_write(mem, port, register, value);
        };
        let before = self.gpio.ports[port].odr;
        let start = self.clock.ns(first);
        let length = self.clock.ns(last + feed.step) - start;
        let apply = |odr: u32, value: u32, register: u32| {
            if register == ODR { value & 0xFFFF } else { odr & !(value >> 16) | value & 0xFFFF }
        };
        let (mut touched, mut after) = (0, before);
        for (_, value, register) in &feed.items {
            let next = apply(after, *value, *register);
            touched |= next ^ after;
            after = next;
        }
        touched &= self.gpio.ports[port].output_pins();
        self.fabric.advance_to(self.clock.ns(self.now));
        for pin in (0..16).filter(|p| touched >> p & 1 != 0) {
            let Some(pad) = self.gpio.ports[port].pads[pin] else { continue };
            let idle_high = before >> pin & 1 != 0;
            let mut level = idle_high;
            let mut edges = Vec::with_capacity(34);
            let mut odr = before;
            for (at, value, register) in &feed.items {
                odr = apply(odr, *value, *register);
                if (odr >> pin & 1 != 0) != level {
                    level = !level;
                    edges.push(((self.clock.ns(*at) - start) as u32, level));
                }
            }
            self.fabric.send_wave(pad, Wave { start, length, idle_high, edges });
        }
        self.gpio_write(mem, port, ODR, after);
    }

    /// Compare values written once per period: each takes effect in the period after it was written.
    fn paced_channels(&mut self, mem: &mut Memory, t: usize, feed: &Feed) {
        let timer = &self.tim[t];
        let (tick, period) = (timer.tick(), timer.period(timer.live.arr) * timer.tick());
        if !timer.running() {
            // nothing to see on the pads, but the registers have their values
            for (_, value, register) in &feed.items {
                self.timer_write(mem, t, *register, *value);
            }
            return;
        }
        // any overflow marks the grid the periods lie on
        let grid = timer.next_overflow() % period;
        for channel in 0..timer.channels {
            let register = CCR1 + channel as u32 * 4;
            let values: Vec<u32> = feed.items.iter().filter(|(.., r)| *r == register).map(|(_, value, _)| *value).collect();
            let Some(written) = feed.items.iter().find(|(.., r)| *r == register).map(|(at, ..)| *at) else { continue };
            let begin = written + period - (written + period - grid) % period;
            let start = self.clock.ns(begin);
            let length = self.clock.ns(begin + values.len() as Cycles * period) - start;
            let timer = &self.tim[t];
            let on = timer.outputs_on() && timer.is_output(channel);
            for ((enabled, active_low), is_inverted) in output_pair(timer.channel_enable(channel)).into_iter().zip([false, true])
            {
                let Some(pad) = self.channel_pad(t, channel, is_inverted).filter(|_| on && enabled) else { continue };
                let mut edges = Vec::with_capacity(values.len() * 2);
                let mut level = active_low;
                for (n, value) in values.iter().enumerate() {
                    for (ticks, reference) in self.tim[t].reference(channel, *value).into_iter().flatten() {
                        if (reference != active_low) != level {
                            level = !level;
                            edges.push(((self.clock.ns(begin + n as Cycles * period + ticks * tick) - start) as u32, level));
                        }
                    }
                }
                if !edges.is_empty() {
                    self.fabric.advance_to(self.clock.ns(self.now));
                    self.fabric.send_wave(pad, Wave { start, length, idle_high: active_low, edges });
                }
            }
            let last = values.last().copied().unwrap_or(0);
            self.tim[t].ccr[channel] = last;
            self.tim[t].live.ccr[channel] = last;
        }
        self.pwm_changed(mem, t, false); // whatever the last value left on the pads
        self.pump(mem);
    }

    /// Store samples of a register, one per timer event. IDR sees the waves on its pads.
    fn paced_capture(&mut self, mem: &mut Memory, stream: usize, cursor: &Cursor, train: &Train, moved: u32, count: u32) -> bool {
        let address = self.dma.streams[stream].par;
        let Ok(word) = self.read_word(mem, address & !3) else { return false };
        let word = word >> ((address & 3) * 8);
        let mut waves: [Option<(u32, std::rc::Rc<Wave>)>; 16] = Default::default();
        let mut used = 0;
        if let Unit::Gpio(port) = self.chip.block(address).unit
            && address & 0x3FC == IDR
        {
            let port = &self.gpio.ports[usize::from(port)];
            let (from, to) = (self.clock.ns(train.at(moved)), self.clock.ns(train.at(moved + count - 1)) + 1);
            for (pin, pad) in port.pads.iter().enumerate() {
                if let Some(pad) = pad.filter(|_| port.mode(pin) == MODE_INPUT)
                    && let Some(wave) = self.fabric.wave_between(pad, from, to)
                {
                    waves[used] = Some((1 << pin, wave));
                    used += 1;
                }
            }
        }
        for item in 0..count {
            let mut value = word;
            if used > 0 {
                let time = self.clock.ns(train.at(moved + item));
                for (mask, wave) in waves[..used].iter().flatten() {
                    if time >= wave.start && time < wave.start + wave.length {
                        value = if wave.level_at(time) { value | mask } else { value & !mask };
                    }
                }
            }
            if !cursor.store(mem, item, value) {
                return false;
            }
        }
        true
    }

    /// Forget collected items: the timer was reset.
    pub(crate) fn paced_drop(&mut self, t: usize) {
        for feed in &mut self.tim[t].feeds {
            feed.items.clear();
        }
    }
}

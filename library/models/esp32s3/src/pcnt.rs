//! PCNT, four counters of edges with two channels each (TRM chapter 38). Owner: espio.
//!
//! Works on level changes at the pads, so it costs nothing while they are quiet.
use crate::clock::Ticks;
use crate::gpio::signal;
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::Soc;

const UNITS: usize = 4;

// PCNT_Un_CONF0_REG
const FILTER_EN: u32 = 1 << 10;
/// Enables of the five watch points: zero, high limit, low limit, threshold 0, threshold 1.
const WATCH: [u32; 5] = [1 << 11, 1 << 12, 1 << 13, 1 << 14, 1 << 15];
/// Bits of `PCNT_Un_STATUS_REG` that say which of them was reached.
const REACHED: [u32; 5] = [1 << 6, 1 << 5, 1 << 4, 1 << 3, 1 << 2];

#[derive(Debug, Clone)]
struct Counter {
    conf: [u32; 3],
    count: i16,
    status: u32,
    /// Levels of the two signal inputs as counted, and when they changed.
    levels: [bool; 2],
    changed: [Ticks; 2],
}

#[derive(Debug)]
pub(crate) struct Pcnt {
    units: [Counter; UNITS],
    raw: u32,
    ena: u32,
    ctrl: u32,
}

impl Default for Pcnt {
    fn default() -> Self {
        let unit = Counter { conf: [0x3C10, 0, 0], count: 0, status: 0, levels: [false; 2], changed: [0; 2] };
        Self { units: std::array::from_fn(|_| unit.clone()), raw: 0, ena: 0, ctrl: 0x55 }
    }
}

impl Counter {
    /// The value a watch point waits for.
    fn point(&self, index: usize) -> i16 {
        let word = [0, self.conf[2], self.conf[2] >> 16, self.conf[1], self.conf[1] >> 16][index];
        word as u16 as i16
    }

    /// Counts one step. True if a watch point was reached that is switched on.
    fn step(&mut self, change: i16) -> bool {
        let before = self.count;
        self.count = self.count.wrapping_add(change);
        self.status &= !0x7F;
        let mut event = false;
        for index in 0..WATCH.len() {
            if self.conf[0] & WATCH[index] != 0 && self.count == self.point(index) {
                self.status |= REACHED[index];
                event = true;
            }
        }
        // a limit sends the counter back to zero, whether or not it is watched (TRM 38.2)
        let limits = [self.point(1), self.point(2)];
        if limits[0] > 0 && self.count == limits[0] || limits[1] < 0 && self.count == limits[1] {
            self.count = 0;
        }
        // how zero was reached, or on which side of it the counter is
        self.status |= match self.count {
            0 if before > 0 => 0,
            0 => 1,
            ..0 => 2,
            _ => 3,
        };
        event
    }
}

impl Soc {
    pub(crate) fn pcnt_reset(&mut self, _mem: &mut Memory) {
        self.pcnt = Pcnt::default();
        self.pcnt_interrupt();
    }
    fn pcnt_interrupt(&mut self) {
        let on = self.pcnt.raw & self.pcnt.ena != 0;
        self.set_source(source::PCNT, on);
    }

    /// An input moved. `wire` counts signal 0, signal 1, control 0, control 1 of each unit. Control inputs are only looked
    /// at when a signal has an edge.
    pub(crate) fn pcnt_input(&mut self, wire: usize, high: bool) {
        let (index, channel) = (wire / 4, wire % 4);
        if channel > 1 {
            return;
        }
        let controls = [2, 3].map(|n| self.gpio.input(signal::PCNT_IN + index * 4 + n));
        let (now, apb) = (self.now, self.clocks.apb);
        let unit = &mut self.pcnt.units[index];
        if unit.levels[channel] == high {
            return;
        }
        let shortest = if unit.conf[0] & FILTER_EN != 0 { u64::from(unit.conf[0] & 0x3FF) * apb } else { 0 };
        let width = now - std::mem::replace(&mut unit.changed[channel], now);
        unit.levels[channel] = high;
        let halted = self.pcnt.ctrl >> (index * 2) & 3 != 0; // reset or pause
        if halted || width < shortest {
            return;
        }
        // four fields of two bits per channel: falling edge, rising edge, and what a high or low control level makes of it
        let modes = unit.conf[0] >> (16 + channel * 8);
        let action = if high { modes >> 2 } else { modes } & 3;
        let control = if controls[channel] { modes >> 4 } else { modes >> 6 } & 3;
        let change = match (action, control) {
            (1, 0) | (2, 1) => 1,
            (2, 0) | (1, 1) => -1,
            _ => return,
        };
        if unit.step(change) {
            self.pcnt.raw |= 1 << index;
            self.pcnt_interrupt();
        }
    }

    pub(crate) fn pcnt_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        let p = &self.pcnt;
        let unit = (offset / 4 % 4) as usize;
        match offset {
            0x00..0x30 => p.units[offset as usize / 12].conf[offset as usize / 4 % 3],
            0x30..0x40 => u32::from(p.units[unit].count as u16),
            0x40 => p.raw,
            0x44 => p.raw & p.ena,
            0x48 => p.ena,
            0x50..0x60 => p.units[unit].status,
            0x60 => p.ctrl,
            0xFC => 0x1907_2601,
            _ => 0,
        }
    }

    pub(crate) fn pcnt_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        let p = &mut self.pcnt;
        match offset {
            0x00..0x30 => p.units[offset as usize / 12].conf[offset as usize / 4 % 3] = value,
            0x48 => p.ena = value & 15,
            0x4C => p.raw &= !value,
            0x60 => {
                p.ctrl = value;
                for (index, unit) in p.units.iter_mut().enumerate() {
                    if value >> (index * 2) & 1 != 0 {
                        unit.count = 0;
                    }
                    // the levels at the start are no edges
                    unit.levels = [0, 1].map(|channel| self.gpio.input(signal::PCNT_IN + index * 4 + channel));
                }
            }
            _ => {}
        }
        self.pcnt_interrupt();
    }

    pub(crate) fn pcnt_event(&mut self, _mem: &mut Memory) {}
}

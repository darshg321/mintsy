//! The single-cycle IO block: GPIO, mailboxes, spinlocks, dividers and interpolators (2.3.1 of the datasheet). Divider and
//! interpolators exist once for each core.
use crate::gpio::{BANK0, QSPI, function};
use crate::soc::Soc;
use crate::time::NEVER;
use cortexm::Cycles;
use std::collections::VecDeque;

const FIFO: usize = 8;
/// The divider needs this long (2.3.1.5).
const DIVIDE: Cycles = 8;

// CTRL_LANEx
const SIGNED: u32 = 1 << 15;
const CROSS_INPUT: u32 = 1 << 16;
const CROSS_RESULT: u32 = 1 << 17;
const ADD_RAW: u32 = 1 << 18;
const BLEND: u32 = 1 << 21;
const CLAMP: u32 = 1 << 22;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Divider {
    dividend: u32,
    divisor: u32,
    quotient: u32,
    remainder: u32,
    ready_at: Cycles,
    dirty: bool,
}

impl Divider {
    fn start(&mut self, signed: bool, now: Cycles) {
        let (n, d) = (self.dividend, self.divisor);
        (self.quotient, self.remainder) = if signed {
            let (n, d) = (n as i32, d as i32);
            // what the hardware makes of a division by zero, as the SDK documents it (hardware/divider.h)
            if d == 0 {
                (if n < 0 { 1 } else { u32::MAX }, n as u32)
            } else {
                (n.wrapping_div(d) as u32, n.wrapping_rem(d) as u32)
            }
        } else {
            (n.checked_div(d).unwrap_or(u32::MAX), n.checked_rem(d).unwrap_or(n))
        };
        self.ready_at = now + DIVIDE;
        self.dirty = true;
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Interpolator {
    accum: [u32; 2],
    base: [u32; 3],
    ctrl: [u32; 2],
    /// Only the first of a core blends, only the second clamps.
    clamps: bool,
}

struct Results {
    /// What the lanes and the full result give.
    lanes: [u32; 3],
    overflow: [bool; 2],
    masked: [u32; 2],
}

impl Interpolator {
    fn work_out(&self) -> Results {
        let (mut input, mut lane, mut overflow) = ([0; 2], [0; 2], [false; 2]);
        for index in 0..2 {
            let ctrl = self.ctrl[index];
            input[index] = self.accum[index ^ usize::from(ctrl & CROSS_INPUT != 0)];
            let shifted = input[index] >> (ctrl & 31);
            let (lsb, msb) = ((ctrl >> 5) & 31, (ctrl >> 10) & 31);
            let below = u32::MAX >> (31 - msb);
            overflow[index] = shifted & !below != 0;
            let value = shifted & below & (u32::MAX << lsb);
            lane[index] = if ctrl & SIGNED != 0 && (value >> msb) & 1 != 0 { value | !below } else { value };
        }
        let [base0, base1, base2] = self.base;
        let added = |index: usize| {
            let own = if self.ctrl[index] & ADD_RAW != 0 { input[index] } else { lane[index] };
            self.base[index].wrapping_add(own)
        };
        let mut results = [added(0), added(1), base2.wrapping_add(lane[0]).wrapping_add(lane[1])];
        if self.clamps && self.ctrl[0] & CLAMP != 0 {
            let value = lane[0];
            results[0] = if self.ctrl[0] & SIGNED != 0 {
                let (value, low, high) = (value as i32, base0 as i32, base1 as i32);
                (if value < low { low } else { value.min(high) }) as u32
            } else if value < base0 {
                base0
            } else {
                value.min(base1)
            };
        }
        if !self.clamps && self.ctrl[0] & BLEND != 0 {
            let alpha = i64::from(lane[1] & 0xFF);
            let wide = |value: u32| if self.ctrl[1] & SIGNED != 0 { i64::from(value as i32) } else { i64::from(value) };
            results[0] = lane[1] & 0xFF;
            results[1] = (wide(base0) + ((alpha * (wide(base1) - wide(base0))) >> 8)) as u32;
            results[2] = base2.wrapping_add(lane[0]);
        }
        Results { lanes: results, overflow, masked: lane }
    }

    fn read(&mut self, register: u32) -> u32 {
        let results = self.work_out();
        // FORCE_MSB only shows on the bus
        let shown = |index: usize| results.lanes[index] | self.ctrl.get(index).map_or(0, |ctrl| ((ctrl >> 19) & 3) << 28);
        match register {
            0 | 1 => self.accum[register as usize],
            2..=4 => self.base[register as usize - 2],
            5..=7 => {
                let value = shown(register as usize - 5);
                let [first, second, _] = results.lanes;
                self.accum = [
                    if self.ctrl[0] & CROSS_RESULT != 0 { second } else { first },
                    if self.ctrl[1] & CROSS_RESULT != 0 { first } else { second },
                ];
                value
            }
            8..=10 => shown(register as usize - 8),
            11 => {
                let [zero, one] = results.overflow;
                self.ctrl[0] | u32::from(zero) << 23 | u32::from(one) << 24 | u32::from(zero || one) << 25
            }
            12 => self.ctrl[1],
            // the masked values, without the base
            13 | 14 => results.masked[register as usize - 13],
            _ => 0,
        }
    }

    fn write(&mut self, register: u32, value: u32) {
        match register {
            0 | 1 => self.accum[register as usize] = value,
            2..=4 => self.base[register as usize - 2] = value,
            11 => self.ctrl[0] = value & if self.clamps { 0x005F_FFFF } else { 0x003F_FFFF },
            12 => self.ctrl[1] = value & 0x001F_FFFF,
            13 | 14 => {
                let accum = &mut self.accum[register as usize - 13];
                *accum = accum.wrapping_add(value & 0xFF_FFFF);
            }
            // BASE_1AND0: two halves, each extended by the sign setting of its lane, of lane 1 for both when blending
            15 => {
                let blends = !self.clamps && self.ctrl[0] & BLEND != 0;
                let half = |half: u32, ctrl: u32| if ctrl & SIGNED != 0 { half as u16 as i16 as u32 } else { half & 0xFFFF };
                self.base[0] = half(value, if blends { self.ctrl[1] } else { self.ctrl[0] });
                self.base[1] = half(value >> 16, self.ctrl[1]);
            }
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Sio {
    /// Mailboxes, by who reads them.
    fifo: [VecDeque<u32>; 2],
    /// WOF and ROE, bits 2 and 3 of FIFO_ST.
    status: [u32; 2],
    locks: u32,
    dividers: [Divider; 2],
    interpolators: [[Interpolator; 2]; 2],
}

impl Sio {
    pub fn new() -> Self {
        let mut sio = Self::default();
        for core in &mut sio.interpolators {
            core[1].clamps = true;
        }
        sio
    }
    /// SIO_IRQ_PROCx: something in the mailbox, or a mistake.
    pub fn irq(&self, core: usize) -> bool {
        !self.fifo[core].is_empty() || self.status[core] != 0
    }
    /// The other core is about to be reset: what it left behind goes too.
    pub fn reset_core(&mut self, core: usize) {
        self.fifo[core].clear();
        self.status[core] = 0;
        self.dividers[core] = Divider::default();
        for (index, interpolator) in self.interpolators[core].iter_mut().enumerate() {
            *interpolator = Interpolator { clamps: index == 1, ..Interpolator::default() };
        }
    }
}

/// What a core can change here without anybody else noticing it, if it puts everything back.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Private {
    locks: u32,
    divider: Divider,
    interpolators: [Interpolator; 2],
    pins: [u64; 2],
}

impl Soc {
    pub(crate) fn sio_private(&self, core: usize, now: Cycles) -> Private {
        let divider = self.sio.dividers[core];
        Private {
            locks: self.sio.locks,
            divider: Divider { ready_at: divider.ready_at.saturating_sub(now), ..divider },
            interpolators: self.sio.interpolators[core],
            pins: [self.gpio.out[function::SIO], self.gpio.oe[function::SIO]],
        }
    }

    /// A write to the GPIO registers: level words of bank 0 or QSPI, as value, set, clear, toggle.
    fn sio_pins(&mut self, offset: u32, value: u32) {
        let (word, bank) = match offset {
            0x10..=0x1C => (&mut self.gpio.out[function::SIO], 0),
            0x20..=0x2C => (&mut self.gpio.oe[function::SIO], 0),
            0x30..=0x3C => (&mut self.gpio.out[function::SIO], QSPI),
            _ => (&mut self.gpio.oe[function::SIO], QSPI),
        };
        let mask = if bank == 0 { BANK0 } else { 0x3F << QSPI };
        let value = (u64::from(value) << bank) & mask;
        *word = match (offset >> 2) & 3 {
            0 => *word & !mask | value,
            1 => *word | value,
            2 => *word & !value,
            _ => *word ^ value,
        };
        self.gpio_update();
    }

    pub(crate) fn sio_read(&mut self, offset: u32) -> u32 {
        let (now, core) = (self.now, self.core);
        match offset {
            0x00 => core as u32,
            0x04 => (self.gpio_read_inputs() & BANK0) as u32,
            0x08 => (self.gpio_read_inputs() >> QSPI) as u32,
            0x10 => (self.gpio.out[function::SIO] & BANK0) as u32,
            0x20 => (self.gpio.oe[function::SIO] & BANK0) as u32,
            0x30 => (self.gpio.out[function::SIO] >> QSPI) as u32,
            0x40 => (self.gpio.oe[function::SIO] >> QSPI) as u32,
            0x50 => {
                let sio = &self.sio;
                sio.status[core] | u32::from(!sio.fifo[core].is_empty()) | u32::from(sio.fifo[core ^ 1].len() < FIFO) << 1
            }
            0x58 => {
                let value = self.sio.fifo[core].pop_front();
                if value.is_none() {
                    self.sio.status[core] |= 8; // ROE
                }
                self.irq_changed();
                value.unwrap_or(0)
            }
            0x5C => self.sio.locks,
            0x60 | 0x68 => self.sio.dividers[core].dividend,
            0x64 | 0x6C => self.sio.dividers[core].divisor,
            0x70 => {
                self.sio.dividers[core].dirty = false;
                self.sio.dividers[core].quotient
            }
            0x74 => self.sio.dividers[core].remainder,
            0x78 => {
                let divider = &self.sio.dividers[core];
                u32::from(now >= divider.ready_at) | u32::from(divider.dirty) << 1
            }
            0x80..=0xFC => {
                let unit = (offset >> 6) as usize & 1;
                self.sio.interpolators[core][unit].read((offset & 0x3F) >> 2)
            }
            0x100..=0x17C => {
                let bit = 1 << ((offset - 0x100) / 4);
                let free = self.sio.locks & bit == 0;
                self.sio.locks |= bit;
                if free { bit } else { 0 }
            }
            _ => 0,
        }
    }

    pub(crate) fn sio_write(&mut self, offset: u32, value: u32) {
        let (now, core) = (self.now, self.core);
        match offset {
            0x10..=0x4C => self.sio_pins(offset, value),
            0x50 => {
                self.sio.status[core] &= !value;
                self.irq_changed();
            }
            0x54 => {
                if self.sio.fifo[core ^ 1].len() < FIFO {
                    self.sio.fifo[core ^ 1].push_back(value);
                } else {
                    self.sio.status[core] |= 4; // WOF
                }
                self.irq_changed();
            }
            0x60..=0x6C => {
                let divider = &mut self.sio.dividers[core];
                *(if offset & 4 == 0 { &mut divider.dividend } else { &mut divider.divisor }) = value;
                divider.start(offset & 8 != 0, now);
            }
            0x70 | 0x74 => {
                let divider = &mut self.sio.dividers[core];
                *(if offset == 0x70 { &mut divider.quotient } else { &mut divider.remainder }) = value;
                (divider.dirty, divider.ready_at) = (true, now);
            }
            0x80..=0xFC => {
                let unit = (offset >> 6) as usize & 1;
                self.sio.interpolators[core][unit].write((offset & 0x3F) >> 2, value);
            }
            0x100..=0x17C => {
                self.sio.locks &= !(1 << ((offset - 0x100) / 4));
            }
            _ => {}
        }
    }

    /// See `Bus::steady`. Called after the read.
    pub(crate) fn sio_steady(&self, offset: u32) -> Cycles {
        match offset {
            0x04 | 0x08 => self.gpio_steady(),
            0x58 => 0,
            // locks, dividers and interpolators change when they are read, which `Private` knows about
            _ => NEVER,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LANE: u32 = 31 << 10; // the default of the SDK: no shift, all bits

    /// `simple_blend1`, `simple_blend2` and `clamp` of `hello_interp.c` with the results that 2.3.1.8 and 2.3.1.9 print.
    #[test]
    fn the_examples_of_the_datasheet() {
        let mut blend = Interpolator { ctrl: [LANE | BLEND, LANE], base: [500, 1000, 0], ..Interpolator::default() };
        let got: Vec<u32> = (0..=6)
            .map(|i| {
                blend.write(1, 255 * i / 6);
                blend.read(9)
            })
            .collect();
        assert_eq!(got, [500, 582, 666, 748, 832, 914, 998]);
        blend.ctrl = [LANE | BLEND, LANE | SIGNED];
        blend.write(2, (-1000_i32) as u32);
        blend.write(3, 1000);
        blend.write(1, 128);
        assert_eq!(blend.read(9), 0);
        let mut clamp = Interpolator { clamps: true, base: [0, 255, 0], ..Interpolator::default() };
        clamp.write(11, 2 | (29 << 10) | SIGNED | CLAMP);
        let got: Vec<u32> = [-1024, -256, 0, 256, 512, 1024]
            .into_iter()
            .map(|i: i32| {
                clamp.write(0, i as u32);
                clamp.read(8)
            })
            .collect();
        assert_eq!(got, [0, 0, 0, 64, 128, 255]);
    }

    #[test]
    fn popping_feeds_the_results_back() {
        // the times table of hello_interp.c: accumulator 0 grows by 9 with each pop
        let mut lanes = Interpolator { ctrl: [LANE, LANE], base: [9, 0, 0], ..Interpolator::default() };
        let got: Vec<u32> = (0..4).map(|_| lanes.read(5)).collect();
        assert_eq!(got, [9, 18, 27, 36]);
        // overflow and FORCE_MSB
        lanes.write(11, (3 << 10) | (2 << 19));
        assert_eq!(lanes.read(11) >> 23, 0b101);
        assert_eq!(lanes.read(8), (9 + 4) | (2 << 28)); // 36 & 15 is 4
    }

    #[test]
    fn division() {
        let run = |n: u32, d: u32, signed: bool| {
            let mut divider = Divider { dividend: n, divisor: d, ..Divider::default() };
            divider.start(signed, 100);
            (divider.quotient, divider.remainder)
        };
        assert_eq!(run(123_456, 321, false), (384, 192));
        assert_eq!(run((-123_456_i32) as u32, 321, true), ((-384_i32) as u32, (-192_i32) as u32));
        assert_eq!(run(7, 0, false), (u32::MAX, 7));
        assert_eq!(run((-7_i32) as u32, 0, true), (1, (-7_i32) as u32));
        assert_eq!(run(0x8000_0000, u32::MAX, true), (0x8000_0000, 0));
    }
}

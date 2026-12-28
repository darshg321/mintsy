//! PWM: eight slices with two outputs each (4.5 of the datasheet).
//!
//! Counters are worked out when somebody asks. Outputs reach the board as in the other chips here: slower than 200 Hz edge by
//! edge, faster as an average voltage, which is what an LED, a motor or a filter makes of them, and at 100 kHz or more with half duty as
//! a clock.
use crate::dma::request;
use crate::gpio::function;
use crate::soc::{Soc, slot};
use crate::time::{NEVER, Ticker};
use board::Clock;
use cortexm::Cycles;

pub(crate) const SLICES: usize = 8;

// CHx_CSR
const EN: u32 = 1;
const PH_CORRECT: u32 = 1 << 1;
const A_INV: u32 = 1 << 2;

#[derive(Debug, Clone, Copy)]
struct Slice {
    csr: u32,
    div: u32,
    /// CC and TOP as written, and as in use since the last wrap.
    cc: u32,
    top: u32,
    live: (u32, u32),
    /// Counter steps since the counter was 0 on its way up, in a free-running slice.
    steps: Ticker,
    /// The counter, when input B drives it or nothing does.
    counter: u32,
    /// Input B, which lets the counter run in DIVMODE 1.
    gate: bool,
    prescale: u32,
    /// The wrap that was announced last, in steps.
    wrapped: u64,
}

impl Slice {
    const RESET: Self = Self {
        csr: 0,
        div: 1 << 4,
        cc: 0,
        top: 0xFFFF,
        live: (0, 0xFFFF),
        steps: Ticker::STOPPED,
        counter: 0,
        gate: false,
        prescale: 0,
        wrapped: 0,
    };

    /// The counter runs by itself.
    fn is_free(&self) -> bool {
        self.csr & EN != 0 && ((self.csr >> 4) & 3 == 0 || (self.csr >> 4) & 3 == 1 && self.gate)
    }
    /// Steps from one wrap to the next (4.5.2.2 and 4.5.2.3).
    fn period(&self) -> u64 {
        let top = u64::from(self.live.1);
        if self.csr & PH_CORRECT != 0 { (2 * top).max(1) } else { top + 1 }
    }
    fn count(&self, now: Cycles) -> u32 {
        if !self.is_free() {
            return self.counter;
        }
        let at = (self.steps.count(now) - self.wrapped) % self.period();
        let top = u64::from(self.live.1);
        (if self.csr & PH_CORRECT != 0 && at > top { 2 * top - at } else { at }) as u32
    }
    fn compare(&self, channel: usize) -> u32 {
        (self.live.0 >> (channel * 16)) & 0xFFFF
    }
    /// Part of the time that an output is high.
    fn duty(&self, channel: usize) -> f64 {
        let high = if self.csr & PH_CORRECT != 0 {
            f64::from(self.compare(channel)) / f64::from(self.live.1.max(1))
        } else {
            f64::from(self.compare(channel)) / (f64::from(self.live.1) + 1.0)
        };
        let high = high.min(1.0);
        if self.csr & (A_INV << channel) != 0 { 1.0 - high } else { high }
    }
    fn level(&self, channel: usize, now: Cycles) -> bool {
        (self.count(now) < self.compare(channel)) != (self.csr & (A_INV << channel) != 0)
    }
    /// Counts of the next moment at which an output or the wrap changes something.
    fn next_step(&self, now: Cycles) -> u64 {
        let (count, period) = (self.steps.count(now) - self.wrapped, self.period());
        let top = u64::from(self.live.1);
        let mut next = period;
        for channel in 0..2 {
            let compare = u64::from(self.compare(channel));
            let mut at = |step: u64| {
                if step > count && step < next {
                    next = step;
                }
            };
            at(compare);
            if self.csr & PH_CORRECT != 0 && compare <= top {
                at(2 * top - compare + 1);
            }
        }
        self.wrapped + next
    }
}

/// How a slice shows on its pads.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Show {
    Edges,
    Average,
}

#[derive(Debug)]
pub(crate) struct Pwm {
    slices: [Slice; SLICES],
    raised: u32,
    enable: u32,
    force: u32,
    /// What the averaged pads were told last, so that only changes go to the board.
    told: [Option<f64>; 30],
}

impl Pwm {
    pub fn new() -> Self {
        Self { slices: [Slice::RESET; SLICES], raised: 0, enable: 0, force: 0, told: [None; 30] }
    }
    pub fn irq(&self) -> bool {
        self.raised & self.enable | self.force != 0
    }
}

/// GPIOs of an output: they repeat after 16 (table 279).
fn pads(slice: usize, channel: usize) -> impl Iterator<Item = usize> {
    let first = slice * 2 + channel;
    [first, first + 16].into_iter().filter(|pad| *pad < 30)
}

impl Soc {
    fn pwm_show(&self, slice: usize) -> Show {
        let unit = &self.pwm.slices[slice];
        let hz = self.line.hz() as f64 * 16.0 / f64::from(unit.div.max(1)) / unit.period() as f64;
        if unit.is_free() && hz > 200.0 { Show::Average } else { Show::Edges }
    }

    /// Settings of a slice, or the function of a pad, changed: say what the pads do from now on.
    fn pwm_output(&mut self, slice: usize) {
        let show = self.pwm_show(slice);
        let unit = self.pwm.slices[slice];
        let selected = self.gpio.selected(function::PWM);
        for channel in 0..2 {
            // B is an input when it counts or gates
            let drives = channel == 0 || (unit.csr >> 4) & 3 == 0;
            let level = unit.level(channel, self.now);
            for pad in pads(slice, channel) {
                let bit = 1_u64 << pad;
                let averaged = show == Show::Average && drives && !matches!(unit.duty(channel), 0.0 | 1.0) && selected & bit != 0;
                let steady = if show == Show::Average { unit.duty(channel) == 1.0 } else { level };
                let set = |word: &mut u64, on: bool| *word = *word & !bit | if on { bit } else { 0 };
                set(&mut self.gpio.out[function::PWM], steady);
                set(&mut self.gpio.oe[function::PWM], drives);
                if averaged {
                    self.gpio.analog |= bit;
                    if self.pwm.told[pad] != Some(unit.duty(channel)) {
                        self.pwm.told[pad] = Some(unit.duty(channel));
                        self.pwm_average(slice, channel, pad);
                    }
                } else if self.pwm.told[pad].take().is_some() {
                    self.gpio_give_back(bit);
                }
            }
        }
        self.gpio_update();
    }

    fn pwm_average(&mut self, slice: usize, channel: usize, pad: usize) {
        let unit = self.pwm.slices[slice];
        let duty = unit.duty(channel);
        // 16 * hz(sys) / (div * period), exactly
        let (hertz, divider) = (self.line.hz() * 16, u64::from(unit.div) * unit.period());
        let fast_square = duty == 0.5 && hertz / divider >= 100_000;
        if let (true, Ok(hertz), Ok(divider), Some(pin)) =
            (fast_square, u32::try_from(hertz), u32::try_from(divider), self.gpio.pins[pad])
        {
            self.at_board();
            let start = self.line.ns(self.now);
            let rising = unit.csr & (A_INV << channel) == 0;
            self.fabric.send_clock(pin, self.gpio.vdd, Clock { start, rising, hertz, divider });
            self.pump();
        } else {
            self.gpio_average(pad, duty);
        }
    }

    /// FUNCSEL of some pad changed.
    pub(crate) fn pwm_routes(&mut self) {
        for pad in 0..30 {
            if self.pwm.told[pad].is_some() && self.gpio.selected(function::PWM) >> pad & 1 == 0 {
                self.pwm.told[pad] = None;
                self.gpio_give_back(1 << pad);
            }
        }
        if self.gpio.selected(function::PWM) != 0 {
            for slice in 0..SLICES {
                self.pwm_output(slice);
                self.pwm_schedule(slice);
            }
        }
    }

    pub(crate) fn pwm_rates(&mut self) {
        for slice in 0..SLICES {
            self.pwm_rate(slice);
            self.pwm.told.fill(None);
            self.pwm_output(slice);
        }
    }
    fn pwm_rate(&mut self, slice: usize) {
        let now = self.now;
        let unit = &mut self.pwm.slices[slice];
        // 8.4 bits; an integer part of 0 stands for 256
        let div = if unit.div >> 4 == 0 { 256 << 4 } else { unit.div };
        unit.steps.set_rate(now, if unit.is_free() { 16 } else { 0 }, div.into());
        self.pwm_schedule(slice);
    }

    /// Whether anybody hears the wraps of this slice.
    fn pwm_schedule(&mut self, slice: usize) {
        let unit = &self.pwm.slices[slice];
        let selected =
            (0..2).flat_map(|channel| pads(slice, channel)).any(|pad| self.gpio.selected(function::PWM) >> pad & 1 != 0);
        // on a pad that shows the average, a wrap is no more than on one that shows nothing
        let selected = selected && self.pwm_show(slice) == Show::Edges;
        let next = if !unit.is_free() {
            NEVER
        } else if selected {
            unit.steps.when(unit.next_step(self.now))
        } else {
            // the wrap: for the interrupt, the DMA, and new values of CC and TOP
            unit.steps.when(unit.wrapped + unit.period())
        };
        let quiet = self.pwm.enable >> slice & 1 == 0
            && !selected
            && unit.live == (unit.cc, unit.top)
            && !self.dma_hears(request::PWM + slice);
        self.set_due(slot::PWM + slice, if quiet { NEVER } else { next });
    }

    pub(crate) fn pwm_event(&mut self, slice: usize) {
        self.pwm_catch_up(slice);
        let unit = &self.pwm.slices[slice];
        if unit.is_free() && self.pwm_show(slice) == Show::Edges {
            self.pwm_output(slice);
        }
        self.pwm_schedule(slice);
    }

    /// Account for the wraps up to now.
    fn pwm_catch_up(&mut self, slice: usize) {
        let now = self.now;
        let unit = &mut self.pwm.slices[slice];
        if !unit.is_free() {
            return;
        }
        let (count, period) = (unit.steps.count(now), unit.period());
        let wraps = (count - unit.wrapped) / period;
        if wraps > 0 {
            unit.wrapped += period;
            let new = unit.live != (unit.cc, unit.top);
            unit.live = (unit.cc, unit.top);
            unit.wrapped += (count - unit.wrapped) / unit.period() * unit.period();
            if new {
                self.pwm_output(slice);
            }
            self.pwm_wrapped(slice);
        }
    }
    fn pwm_wrapped(&mut self, slice: usize) {
        self.pwm.raised |= 1 << slice;
        self.dma_pulse(request::PWM + slice);
        self.irq_changed();
    }

    /// The gate of a slice opens or closes: the counter goes on from where it stood.
    fn pwm_gate(&mut self, slice: usize, open: bool) {
        self.pwm_catch_up(slice);
        let now = self.now;
        let unit = &mut self.pwm.slices[slice];
        let count = unit.count(now);
        unit.gate = open;
        if open {
            unit.steps.set_count(now, count.into());
            unit.wrapped = 0;
        } else {
            unit.counter = count;
        }
        self.pwm_rate(slice);
    }

    /// Input B moved, which may count: DIVMODE 2 rising edges, 3 falling ones. 1, the gate, counts only while it is high.
    pub(crate) fn pwm_inputs(&mut self, changed: u64, levels: u64) {
        for slice in 0..SLICES {
            let mode = (self.pwm.slices[slice].csr >> 4) & 3;
            if mode == 0 || self.pwm.slices[slice].csr & EN == 0 {
                continue;
            }
            let moved = pads(slice, 1).find(|pad| (changed & self.gpio.selected(function::PWM)) >> pad & 1 != 0);
            let Some(pad) = moved else { continue };
            let high = levels >> pad & 1 != 0;
            if mode == 1 {
                self.pwm_gate(slice, high);
                continue;
            }
            if high != (mode == 2) {
                continue;
            }
            let unit = &mut self.pwm.slices[slice];
            unit.prescale += 16;
            if unit.prescale < unit.div.max(16) {
                continue;
            }
            unit.prescale -= unit.div.max(16);
            unit.counter += 1;
            if unit.counter > unit.live.1 {
                (unit.counter, unit.live) = (0, (unit.cc, unit.top));
                self.pwm_wrapped(slice);
            }
            self.pwm_output(slice);
        }
    }

    pub(crate) fn pwm_read(&mut self, offset: u32) -> u32 {
        let now = self.now;
        for slice in 0..SLICES {
            self.pwm_catch_up(slice);
        }
        let pwm = &self.pwm;
        match offset {
            0x00..=0x9F => {
                let unit = &pwm.slices[(offset / 0x14) as usize];
                match offset % 0x14 {
                    0x00 => unit.csr,
                    0x04 => unit.div,
                    0x08 => unit.count(now),
                    0x0C => unit.cc,
                    _ => unit.top,
                }
            }
            0xA0 => pwm.slices.iter().enumerate().fold(0, |all, (index, unit)| all | (unit.csr & EN) << index),
            0xA4 => pwm.raised,
            0xA8 => pwm.enable,
            0xAC => pwm.force,
            0xB0 => pwm.raised & pwm.enable | pwm.force,
            _ => 0,
        }
    }

    fn pwm_enable(&mut self, slice: usize, csr: u32) {
        let now = self.now;
        let input = pads(slice, 1).fold(0, |all, pad| all | 1 << pad) & self.gpio.selected(function::PWM);
        let high = self.gpio.inputs.at(now) & input != 0;
        let unit = &mut self.pwm.slices[slice];
        let count = unit.count(now);
        let was_free = unit.is_free();
        unit.csr = csr & 0x3F;
        unit.gate = high;
        // PH_RET and PH_ADV shift the counter by one
        let count = match csr >> 6 & 3 {
            1 => count.saturating_sub(1),
            2 => count + 1,
            _ => count,
        };
        if !unit.is_free() {
            unit.counter = count;
        } else if !was_free || csr >> 6 & 3 != 0 {
            unit.steps.set_count(now, count.into());
            unit.wrapped = 0;
        }
        if unit.csr & EN == 0 {
            unit.live = (unit.cc, unit.top);
        }
        self.pwm_rate(slice);
        self.pwm_output(slice);
    }

    pub(crate) fn pwm_write(&mut self, offset: u32, value: u32) {
        let now = self.now;
        match offset {
            0x00..=0x9F => {
                let slice = (offset / 0x14) as usize;
                self.pwm_catch_up(slice);
                let unit = &mut self.pwm.slices[slice];
                match offset % 0x14 {
                    0x00 => return self.pwm_enable(slice, value),
                    0x04 => unit.div = value & 0xFFF,
                    0x08 => {
                        unit.counter = value & 0xFFFF;
                        unit.steps.set_count(now, (value & 0xFFFF).into());
                        unit.wrapped = 0;
                    }
                    0x0C => unit.cc = value,
                    _ => unit.top = value & 0xFFFF,
                }
                // without a counter there is no wrap to wait for
                if !unit.is_free() {
                    unit.live = (unit.cc, unit.top);
                }
                self.pwm_rate(slice);
                self.pwm_output(slice);
            }
            0xA0 => {
                for slice in 0..SLICES {
                    let csr = self.pwm.slices[slice].csr;
                    if (csr ^ value >> slice) & EN != 0 {
                        self.pwm_enable(slice, csr ^ EN);
                    }
                }
            }
            0xA4 => self.pwm.raised &= !value,
            0xA8 => self.pwm.enable = value & 0xFF,
            0xAC => self.pwm.force = value & 0xFF,
            _ => {}
        }
        if offset >= 0xA0 {
            for slice in 0..SLICES {
                self.pwm_schedule(slice);
            }
        }
        self.irq_changed();
    }

    pub(crate) fn pwm_reset(&mut self) {
        let told = std::mem::replace(&mut self.pwm, Pwm::new()).told;
        let pads = (0..30).filter(|pad| told[*pad].is_some()).fold(0, |all, pad| all | 1 << pad);
        self.gpio.out[function::PWM] = 0;
        self.gpio.oe[function::PWM] = 0;
        self.gpio_give_back(pads);
        self.gpio_update();
        for slice in 0..SLICES {
            self.pwm_schedule(slice);
        }
        self.irq_changed();
    }
}

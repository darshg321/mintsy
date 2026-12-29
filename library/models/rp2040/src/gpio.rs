//! The pins: IO_BANK0, IO_QSPI and the pad banks (2.19 of the datasheet, 5.5.3 for what they do electrically).
//!
//! All pads are bits of one `u64`: GPIO0 to GPIO29 are bits 0 to 29, the QSPI pads (SCLK, SS, SD0 to SD3) are bits 32 to 37, as in the
//! SIO. What a function puts out is a word of levels and one of output enables; a pad is only touched when its own bits
//! change.
use crate::soc::Soc;
use crate::time::NEVER;
use board::{Clock, Level, PinId, SerialByte};
use cortexm::Cycles;

/// Bits of the words, and where the QSPI pads begin.
pub(crate) const PADS: usize = 38;
pub(crate) const QSPI: usize = 32;
/// QSPI_SS.
const SELECT: u64 = 1 << (QSPI + 1);
pub(crate) const BANK0: u64 = (1 << 30) - 1;
const ALL: u64 = BANK0 | (0x3F << QSPI);

/// Functions, by the number that FUNCSEL takes (table 278).
pub(crate) mod function {
    pub const XIP: usize = 0;
    pub const SPI: usize = 1;
    pub const UART: usize = 2;
    pub const I2C: usize = 3;
    pub const PWM: usize = 4;
    pub const SIO: usize = 5;
    pub const PIO0: usize = 6;
    pub const PIO1: usize = 7;
    pub const CLOCK: usize = 8;
    pub const COUNT: usize = 10;
}
use function::COUNT;

// PADS_BANK0_GPIOx
const PDE: u32 = 1 << 2;
const PUE: u32 = 1 << 3;
const IE: u32 = 1 << 6;
const OD: u32 = 1 << 7;

/// Pull-up and pull-down: 50 to 80 kOhm (table 646).
const PULL_OHMS: f64 = 65e3;
/// Output resistance for DRIVE of 2, 4, 8 and 12 mA. The datasheet only promises to stay within 0.5 V at that current (table 646);
/// half of that is a typical pin.
const DRIVE_OHMS: [f64; 4] = [125.0, 62.0, 32.0, 21.0];

/// Four events per pad in the interrupt registers.
#[derive(Debug, Clone, Copy, Default)]
struct Edges {
    fell: u64,
    rose: u64,
}

/// What the inputs were a moment ago. The synchronisers in front of the SIO and the PIOs show it two cycles later (3.5.6.3).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Past {
    /// Newest first: the value, and since when.
    steps: [(u64, Cycles); 8],
}

impl Past {
    pub fn push(&mut self, value: u64, now: Cycles) {
        if self.steps[0].1 == now {
            self.steps[0].0 = value;
            return;
        }
        self.steps.rotate_right(1);
        self.steps[0] = (value, now);
    }
    #[inline]
    pub fn at(&self, cycle: Cycles) -> u64 {
        for (value, since) in self.steps {
            if since <= cycle {
                return value;
            }
        }
        self.steps[7].0
    }
    pub fn changed(&self) -> Cycles {
        self.steps[0].1
    }
}

/// An override field: normal, inverted, low, high.
#[derive(Debug, Clone, Copy, Default)]
struct Override {
    invert: u64,
    low: u64,
    high: u64,
}

impl Override {
    fn set(&mut self, pad: usize, choice: u32) {
        let bit = 1_u64 << pad;
        for (word, on) in
            [(&mut self.invert, choice & 3 == 1), (&mut self.low, choice & 3 == 2), (&mut self.high, choice & 3 == 3)]
        {
            *word = *word & !bit | if on { bit } else { 0 };
        }
    }
    #[inline]
    fn apply(self, value: u64) -> u64 {
        (value ^ self.invert) & !self.low | self.high
    }
}

#[derive(Debug)]
pub(crate) struct Gpio {
    /// The pad on the board, if the package or module has it.
    pub pins: [Option<PinId>; PADS],
    pub vdd: f64,
    ctrl: [u32; PADS],
    pads: [u32; PADS],
    /// VOLTAGE_SELECT of the two banks, and the pads of SWCLK and SWD.
    voltage: [u32; 2],
    debug_pads: [u32; 2],
    /// Levels and output enables that the functions put out.
    pub out: [u64; COUNT],
    pub oe: [u64; COUNT],
    select: [u64; COUNT],
    out_over: Override,
    oe_over: Override,
    in_over: Override,
    irq_over: Override,
    disabled: u64,
    input_on: u64,
    /// What the pads do now.
    driven: (u64, u64),
    /// Pads whose level somebody else sets: an averaged PWM, a clock.
    pub analog: u64,
    /// Frequencies that the clock outputs send.
    clocks: [Option<u32>; 4],
    /// Levels on the board.
    levels: u64,
    pub inputs: Past,
    edges: Edges,
    /// INTE and INTF of processor 0, processor 1 and DORMANT_WAKE: four words for bank 0 and one for QSPI.
    enable: [[u32; 5]; 3],
    force: [[u32; 5]; 3],
    /// Pads that raise an interrupt or a wake-up on something.
    watched: u64,
}

impl Gpio {
    pub fn new() -> Self {
        let mut gpio = Self {
            pins: [None; PADS],
            vdd: 0.0,
            ctrl: [31; PADS],
            pads: [0x56; PADS],
            voltage: [0; 2],
            debug_pads: [0xDA, 0x5A],
            out: [0; COUNT],
            oe: [0; COUNT],
            select: [0; COUNT],
            out_over: Override::default(),
            oe_over: Override::default(),
            in_over: Override::default(),
            irq_over: Override::default(),
            disabled: 0,
            input_on: 0,
            driven: (0, 0),
            analog: 0,
            clocks: [None; 4],
            levels: 0,
            inputs: Past::default(),
            edges: Edges::default(),
            enable: [[0; 5]; 3],
            force: [[0; 5]; 3],
            watched: 0,
        };
        gpio.reset_pads(false);
        gpio.reset_pads(true);
        gpio
    }

    /// 2.19.6.3 and .4: pull-down on every GPIO and SCLK, pull-up on SS, nothing on the data lines.
    fn reset_pads(&mut self, qspi: bool) {
        for pad in Self::bank(qspi) {
            self.pads[pad] = if pad == QSPI + 1 {
                0x5A
            } else if pad > QSPI + 1 {
                0x52
            } else {
                0x56
            };
            self.pad_changed(pad);
        }
    }
    /// Each bank has a reset of its own: writing to the flash begins with one of the QSPI pads and leaves all others alone.
    fn bank(qspi: bool) -> std::ops::Range<usize> {
        if qspi { QSPI..PADS } else { 0..30 }
    }
    fn reset_bank(&mut self, qspi: bool) {
        for pad in Self::bank(qspi) {
            self.ctrl[pad] = 31;
            self.ctrl_changed(pad);
            self.edges.fell &= !(1 << pad);
            self.edges.rose &= !(1 << pad);
        }
        let words = if qspi { 4..5 } else { 0..4 };
        for who in self.enable.iter_mut().chain(&mut self.force) {
            who[words.clone()].fill(0);
        }
        self.watch();
    }

    fn pad_changed(&mut self, pad: usize) {
        let (bit, value) = (1_u64 << pad, self.pads[pad]);
        self.disabled = self.disabled & !bit | if value & OD != 0 { bit } else { 0 };
        self.input_on = self.input_on & !bit | if value & IE != 0 { bit } else { 0 };
    }

    fn ctrl_changed(&mut self, pad: usize) {
        let (bit, value) = (1_u64 << pad, self.ctrl[pad]);
        let function = (value & 31) as usize;
        for (index, word) in self.select.iter_mut().enumerate() {
            *word = *word & !bit | if index == function { bit } else { 0 };
        }
        self.out_over.set(pad, value >> 8);
        self.oe_over.set(pad, value >> 12);
        self.in_over.set(pad, value >> 16);
        self.irq_over.set(pad, value >> 28);
    }

    /// The level at a pad whose output the program has switched off, whatever its function wants.
    pub fn rests(&self, pad: usize) -> Option<bool> {
        ((self.disabled | self.oe_over.low) >> pad & 1 != 0).then(|| self.levels >> pad & 1 != 0)
    }
    /// CTRL of the pads of the flash.
    pub fn flash_ctrl(&self) -> [u32; PADS - QSPI] {
        std::array::from_fn(|line| self.ctrl[QSPI + line])
    }
    /// Pads that carry this function.
    pub fn selected(&self, function: usize) -> u64 {
        self.select[function]
    }

    fn mixed(&self, words: &[u64; COUNT]) -> u64 {
        words.iter().zip(&self.select).fold(0, |all, (word, select)| all | word & select)
    }
    fn wanted(&self) -> (u64, u64) {
        let out = self.out_over.apply(self.mixed(&self.out)) & ALL;
        (out, self.oe_over.apply(self.mixed(&self.oe)) & !self.disabled & ALL)
    }
    /// Levels as the peripherals see them, before the synchronisers.
    fn seen(&self) -> u64 {
        self.in_over.apply(self.levels & self.input_on)
    }

    /// Pads that match a word of the interrupt registers, which has four bits per pad.
    fn events(&self, word: usize) -> u32 {
        let shift = if word == 4 { QSPI } else { word * 8 };
        let level = self.irq_over.apply(self.levels & self.input_on);
        let spread =
            |bits: u64, at: u32| (0..8).fold(0, |all, pad| all | (((bits >> (shift + pad)) & 1) as u32) << (pad as u32 * 4 + at));
        let all = spread(!level, 0) | spread(level, 1) | spread(self.edges.fell, 2) | spread(self.edges.rose, 3);
        all & Self::existing(word)
    }
    fn existing(word: usize) -> u32 {
        if word >= 3 { 0x00FF_FFFF } else { u32::MAX }
    }
    /// Which of processor 0, processor 1 and the wake-up from DORMANT are called by bank 0 (word 0 to 3) or QSPI (4).
    pub fn irq(&self, who: usize, qspi: bool) -> bool {
        if self.watched == 0 {
            return false;
        }
        let words = if qspi { 4..5 } else { 0..4 };
        words.into_iter().any(|word| self.events(word) & self.enable[who][word] | self.force[who][word] != 0)
    }
    fn watch(&mut self) {
        self.watched = 0;
        for word in 0..5 {
            let any = self.enable.iter().chain(&self.force).fold(0, |all, words| all | words[word]);
            let shift = if word == 4 { QSPI } else { word * 8 };
            for pad in 0..8 {
                if (any >> (pad * 4)) & 15 != 0 {
                    self.watched |= 1 << (shift + pad);
                }
            }
        }
    }

    pub fn describe(&self) -> serde_json::Value {
        const NAMES: [&str; COUNT] = ["XIP", "SPI", "UART", "I2C", "PWM", "SIO", "PIO0", "PIO1", "CLOCK", "USB"];
        let pins = (0..30).filter_map(|pad| {
            let name = NAMES.get((self.ctrl[pad] & 31) as usize)?;
            let what = if (self.driven.1 >> pad) & 1 == 0 {
                "input"
            } else if (self.driven.0 >> pad) & 1 != 0 {
                "high"
            } else {
                "low"
            };
            Some((format!("GPIO{pad}"), serde_json::json!(format!("{name} {what}"))))
        });
        serde_json::Value::Object(pins.collect())
    }
}

impl Soc {
    /// A function changed what it puts out, or the pads were set up differently: tell the board what is new.
    #[inline]
    pub(crate) fn gpio_update(&mut self) {
        let wanted = self.gpio.wanted();
        let changed = ((wanted.0 ^ self.gpio.driven.0) & wanted.1 | (wanted.1 ^ self.gpio.driven.1)) & !self.gpio.analog;
        if changed == 0 {
            self.gpio.driven = wanted;
            return;
        }
        self.gpio.driven = wanted;
        self.gpio_touch(changed);
    }

    /// Put these pads into the state they should be in.
    fn gpio_touch(&mut self, mut pads: u64) {
        // the select line of the flash is looked at in `rounds.rs`
        self.moves += u64::from(pads & BANK0 != 0);
        self.at_board();
        while pads != 0 {
            let pad = pads.trailing_zeros() as usize;
            pads &= pads - 1;
            self.gpio_drive(pad);
        }
        self.pump();
    }

    /// Supply came, went or changed, and with it every level.
    pub(crate) fn gpio_supply(&mut self, volts: f64) {
        self.gpio.vdd = volts;
        self.gpio_touch(ALL & !self.gpio.analog);
    }

    fn gpio_drive(&mut self, pad: usize) {
        let gpio = &self.gpio;
        let config = gpio.pads[pad];
        let bit = 1_u64 << pad;
        let (high, on) = (gpio.driven.0 & bit != 0, gpio.driven.1 & bit != 0);
        let state = if gpio.vdd == 0.0 {
            None
        } else if on {
            Some((high, DRIVE_OHMS[((config >> 4) & 3) as usize]))
        } else {
            match (config & PUE != 0, config & PDE != 0) {
                (true, false) => Some((true, PULL_OHMS)),
                (false, true) => Some((false, PULL_OHMS)),
                // both: the pad keeps its level (2.19.4)
                (true, true) => Some((gpio.levels & bit != 0, PULL_OHMS)),
                (false, false) => None,
            }
        };
        match (gpio.pins[pad], state) {
            (Some(pin), Some((high, ohms))) => self.fabric.drive(pin, if high { gpio.vdd } else { 0.0 }, ohms),
            (Some(pin), None) => self.fabric.release(pin),
            // the pad leads nowhere, but it still hears itself
            (None, Some((high, _))) => self.gpio_moved(bit, if high { bit } else { 0 }),
            (None, None) => {}
        }
    }

    /// A pad gets a voltage that is not a level: an averaged PWM.
    pub(crate) fn gpio_average(&mut self, pad: usize, share: f64) {
        self.at_board();
        let ohms = DRIVE_OHMS[((self.gpio.pads[pad] >> 4) & 3) as usize];
        if let Some(pin) = self.gpio.pins[pad].filter(|_| self.gpio.vdd > 0.0) {
            self.fabric.drive(pin, self.gpio.vdd * share, ohms);
        }
        self.pump();
    }
    /// The pad belongs to its function again.
    pub(crate) fn gpio_give_back(&mut self, pads: u64) {
        let pads = pads & self.gpio.analog;
        self.gpio.analog &= !pads;
        if pads != 0 {
            self.gpio.driven = self.gpio.wanted();
            self.gpio_touch(pads);
        }
    }

    /// The board says that a pin moved.
    pub(crate) fn gpio_level(&mut self, pin: PinId, level: Level) {
        let Some(pad) = self.gpio.pins.iter().position(|other| *other == Some(pin)) else { return };
        let bit = 1_u64 << pad;
        match level {
            Level::High => self.gpio_moved(bit, bit),
            Level::Low => self.gpio_moved(bit, 0),
            // somewhere between the thresholds an input stays what it was, more or less
            Level::Floating => {}
        }
    }

    fn gpio_moved(&mut self, mask: u64, levels: u64) {
        let gpio = &mut self.gpio;
        let levels = gpio.levels & !mask | levels;
        if levels == gpio.levels {
            return;
        }
        let changed = std::mem::replace(&mut gpio.levels, levels) ^ levels;
        if changed & SELECT != 0
            && let Some(nor) = &mut self.nor
        {
            if levels & SELECT == 0 { nor.select() } else { nor.deselect(self.line.ns(self.now)) }
        }
        self.gpio_look();
    }

    /// The inputs may read differently now.
    fn gpio_look(&mut self) {
        let gpio = &mut self.gpio;
        let seen = gpio.seen();
        let before = gpio.inputs.steps[0].0;
        let changed = seen ^ before;
        if changed == 0 {
            return;
        }
        gpio.inputs.push(seen, self.now);
        gpio.edges.rose |= seen & changed;
        gpio.edges.fell |= !seen & changed;
        if changed & gpio.watched != 0 {
            self.irq_changed();
        }
        if changed & BANK0 != 0 {
            self.pio_inputs(changed as u32);
        }
        if changed & self.gpio.select[function::PWM] != 0 {
            self.pwm_inputs(changed, seen);
        }
    }

    /// Levels as a register shows them now, two cycles late.
    #[inline]
    pub(crate) fn gpio_read_inputs(&self) -> u64 {
        self.gpio.inputs.at(self.now.saturating_sub(2))
    }
    /// Until when that stays so.
    pub(crate) fn gpio_steady(&self) -> Cycles {
        if self.gpio.inputs.changed() + 2 > self.now { 0 } else { NEVER }
    }

    /// Characters leave from every pad that carries this signal. They end now.
    pub(crate) fn gpio_send(&mut self, pads: u64, byte: SerialByte) {
        self.at_board();
        let mut pads = pads & self.gpio.driven.1;
        while pads != 0 {
            let pad = pads.trailing_zeros() as usize;
            pads &= pads - 1;
            let byte = SerialByte { inverted: byte.inverted != ((self.gpio.out_over.invert >> pad) & 1 != 0), ..byte };
            if let Some(pin) = self.gpio.pins[pad] {
                self.fabric.send_serial(pin, byte);
            }
        }
        self.pump();
    }
    /// The pads among these that the board knows.
    pub(crate) fn gpio_pin(&self, pads: u64) -> Option<PinId> {
        (0..PADS).filter(|pad| (pads >> pad) & 1 != 0).find_map(|pad| self.gpio.pins[pad])
    }
    pub(crate) fn gpio_pad_of(&self, pin: PinId) -> Option<usize> {
        self.gpio.pins.iter().position(|other| *other == Some(pin))
    }
    pub(crate) fn gpio_input_inverted(&self, pad: usize) -> bool {
        (self.gpio.in_over.invert >> pad) & 1 != 0
    }

    pub(crate) fn gpio_reset(&mut self, qspi: bool, pads: bool) {
        if pads {
            self.gpio.reset_pads(qspi);
        } else {
            self.gpio.reset_bank(qspi);
        }
        self.gpio_refresh(ALL);
    }

    fn gpio_refresh(&mut self, pads: u64) {
        self.gpio_look();
        self.gpio.driven = self.gpio.wanted();
        self.gpio_touch(pads & !self.gpio.analog);
        // on the pads of the flash there is neither; the ROM selects the flash with an override of its pad, thousands of times while it waits
        if pads & BANK0 != 0 {
            self.pwm_routes();
            self.clock_outputs();
        }
    }

    /// CLK_GPOUT0 to 3 on GPIO21, 23, 24 and 25 (table 279).
    pub(crate) fn clock_outputs(&mut self) {
        for (output, pad) in [21, 23, 24, 25].into_iter().enumerate() {
            let bit = 1_u64 << pad;
            let hertz = self.clocks.hz(output);
            if self.gpio.selected(function::CLOCK) & bit == 0 || hertz <= 0.0 {
                if self.gpio.clocks[output].take().is_some() {
                    self.gpio_give_back(bit);
                }
                continue;
            }
            let hertz = hertz.round() as u32;
            if self.gpio.clocks[output].replace(hertz) == Some(hertz) {
                continue;
            }
            self.gpio.analog |= bit;
            if let Some(pin) = self.gpio.pins[pad].filter(|_| self.gpio.vdd > 0.0) {
                self.at_board();
                let start = self.line.ns(self.now);
                self.fabric.send_clock(pin, self.gpio.vdd, Clock { start, rising: true, hertz, divider: 1 });
                self.pump();
            }
        }
    }

    // ---- registers ---------------------------------------------------------------------------------------------------------------

    fn gpio_status(&self, pad: usize) -> u32 {
        let gpio = &self.gpio;
        let bit = |word: u64, at: u32| (((word >> pad) & 1) as u32) << at;
        let levels = gpio.levels & gpio.input_on;
        let seen = gpio.seen();
        let irq = gpio.irq_over.apply(levels);
        bit(gpio.mixed(&gpio.out), 8)
            | bit(gpio.driven.0, 9)
            | bit(gpio.mixed(&gpio.oe), 12)
            | bit(gpio.driven.1, 13)
            | bit(levels, 17)
            | bit(seen, 19)
            | bit(levels, 24)
            | bit(irq, 26)
    }

    /// IO_BANK0, or IO_QSPI, which is the same for six pads.
    pub(crate) fn io_read(&self, qspi: bool, offset: u32) -> u32 {
        let (count, first) = if qspi { (6, QSPI) } else { (30, 0) };
        let word = (offset / 4) as usize;
        if word < count * 2 {
            let pad = first + word / 2;
            return if word % 2 == 0 { self.gpio_status(pad) } else { self.gpio.ctrl[pad] };
        }
        let (words, base) = if qspi { (1, 4) } else { (4, 0) };
        let index = word - count * 2;
        let at = base + index % words;
        match index / words {
            0 => self.gpio.events(at),
            group @ 1..=9 => {
                let who = (group - 1) / 3;
                match (group - 1) % 3 {
                    0 => self.gpio.enable[who][at],
                    1 => self.gpio.force[who][at],
                    _ => self.gpio.events(at) & self.gpio.enable[who][at] | self.gpio.force[who][at],
                }
            }
            _ => 0,
        }
    }

    pub(crate) fn io_write(&mut self, qspi: bool, offset: u32, value: u32) {
        let (count, first) = if qspi { (6, QSPI) } else { (30, 0) };
        let word = (offset / 4) as usize;
        if word < count * 2 {
            if word % 2 == 1 {
                let pad = first + word / 2;
                self.gpio.ctrl[pad] = value & 0x3003_331F;
                self.gpio.ctrl_changed(pad);
                self.gpio_refresh(1 << pad);
            }
            return;
        }
        let (words, base) = if qspi { (1, 4) } else { (4, 0) };
        let index = word - count * 2;
        let at = base + index % words;
        let value = value & Gpio::existing(at);
        match index / words {
            0 => {
                let shift = if qspi { QSPI } else { index * 8 };
                for pad in 0..8 {
                    self.gpio.edges.fell &= !(u64::from((value >> (pad * 4 + 2)) & 1) << (shift + pad));
                    self.gpio.edges.rose &= !(u64::from((value >> (pad * 4 + 3)) & 1) << (shift + pad));
                }
            }
            group @ 1..=9 => {
                let who = (group - 1) / 3;
                match (group - 1) % 3 {
                    0 => self.gpio.enable[who][at] = value,
                    1 => self.gpio.force[who][at] = value,
                    _ => {}
                }
                self.gpio.watch();
            }
            _ => {}
        }
        self.irq_changed();
    }

    pub(crate) fn pads_read(&self, qspi: bool, offset: u32) -> u32 {
        match (offset / 4) as usize {
            0 => self.gpio.voltage[usize::from(qspi)],
            index => match Self::pad_at(qspi, index) {
                Some(pad) => self.gpio.pads[pad],
                None if !qspi && index < 33 => self.gpio.debug_pads[index - 31],
                None => 0,
            },
        }
    }
    pub(crate) fn pads_write(&mut self, qspi: bool, offset: u32, value: u32) {
        match (offset / 4) as usize {
            0 => self.gpio.voltage[usize::from(qspi)] = value & 1,
            index => match Self::pad_at(qspi, index) {
                Some(pad) => {
                    self.gpio.pads[pad] = value & 0xFF;
                    self.gpio.pad_changed(pad);
                    self.gpio_refresh(1 << pad);
                }
                None if !qspi && index < 33 => self.gpio.debug_pads[index - 31] = value & 0xFF,
                None => {}
            },
        }
    }
    /// The QSPI pads come as SCLK, SD0 to SD3, SS here, but as SCLK, SS, SD0 to SD3 everywhere else.
    fn pad_at(qspi: bool, index: usize) -> Option<usize> {
        match index {
            1..=30 if !qspi => Some(index - 1),
            1 if qspi => Some(QSPI),
            2..=5 if qspi => Some(QSPI + index),
            6 if qspi => Some(QSPI + 1),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The interrupts that a program asked for are gone with the reset of their bank, or the next program is called by them.
    #[test]
    fn a_reset_takes_the_interrupts_of_a_bank_along() {
        let mut gpio = Gpio::new();
        gpio.edges.rose = 1 << 3 | 1 << QSPI;
        for word in [0, 4] {
            gpio.enable[0][word] = 8 << (if word == 0 { 12 } else { 0 });
        }
        gpio.force[1][2] = 1;
        gpio.watch();
        assert!(gpio.irq(0, false) && gpio.irq(0, true) && gpio.irq(1, false));
        gpio.reset_bank(false);
        assert_eq!((gpio.irq(0, false), gpio.irq(1, false), gpio.irq(0, true)), (false, false, true));
        assert_eq!(gpio.edges.rose, 1 << QSPI);
        gpio.reset_bank(true);
        assert_eq!(gpio.watched, 0);
    }
}

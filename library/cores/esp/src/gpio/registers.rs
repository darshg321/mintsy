//! Registers of the GPIO matrix, the sigma delta outputs (both TRM 6.14.1) and IO MUX (6.14.2).
use super::{Drive, PADS, signal};
use crate::chips::Chip;
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

// IO_MUX_GPIOn_REG
const FUN_WPD: u32 = 1 << 7;
const FUN_WPU: u32 = 1 << 8;
pub(super) const FUN_IE: u32 = 1 << 9;
const FUN_DRV: u32 = 10;
const MCU_SEL: u32 = 12;

// GPIO_PINn_REG
const PAD_DRIVER: u32 = 1 << 2;
const INT_TYPE: u32 = 7 << 7;
const INT_ENA: u32 = 1 << 13;
const NMI_ENA: u32 = 1 << 14;

/// Bits of the pads that exist.
const EXIST: u64 = 0x1_FFFF_FC3F_FFFF;

const SIGMA_DELTA_CLOCK: u32 = 1 << 30;

#[derive(Debug, Clone)]
pub(super) struct Registers {
    pub out: u64,
    pub enable: u64,
    status: u64,
    /// Pads whose interrupt is on, and those that raise the non-maskable one.
    int_ena: u64,
    nmi_ena: u64,
    pub pins: [u32; PADS],
    /// `FUNCn_IN_SEL_CFG`
    inputs: [u8; signal::GPIO],
    /// `FUNCn_OUT_SEL_CFG`
    outputs: [u16; PADS],
    pub strap: u32,
    /// `BT_SELECT`, `SDIO_SELECT` and `CLOCK_GATE`, which do nothing here.
    others: [u32; 3],
    sigma_delta: [u32; 10],
    pub mux: [u32; PADS],
    /// `Chip::function`
    direct: fn(usize, u32) -> usize,
    pin_ctrl: u32,
}

impl Registers {
    pub fn new(chip: &Chip) -> Self {
        let mut sigma_delta = [0xFF00; 10];
        sigma_delta[8..].fill(0);
        Self {
            out: 0,
            enable: 0,
            status: 0,
            int_ena: 0,
            nmi_ena: 0,
            pins: [0; PADS],
            inputs: [0; signal::GPIO],
            outputs: [0x100; PADS],
            strap: 0,
            others: [0, 0, 1],
            sigma_delta,
            mux: std::array::from_fn(chip.mux_after_reset),
            direct: chip.function,
            pin_ctrl: 0x2 << 12,
        }
    }

    pub fn function(&self, pad: usize) -> u32 {
        self.mux[pad] >> MCU_SEL & 7
    }
    pub fn strength(&self, pad: usize) -> usize {
        (self.mux[pad] >> FUN_DRV & 3) as usize
    }
    /// Up, down.
    pub fn pulls(&self, pad: usize) -> (bool, bool) {
        (self.mux[pad] & FUN_WPU != 0, self.mux[pad] & FUN_WPD != 0)
    }
    pub fn open_drain(&self, pad: usize) -> bool {
        self.pins[pad] & PAD_DRIVER != 0
    }
    pub fn output_signal(&self, pad: usize) -> usize {
        usize::from(self.outputs[pad] & 0x1FF).min(signal::NONE)
    }
    pub fn output_inverted(&self, pad: usize) -> bool {
        self.outputs[pad] >> 9 & 1 != 0
    }
    /// The peripheral decides when the pad drives, not `GPIO_ENABLE`. IO MUX leaves it no choice.
    pub fn enable_from_peripheral(&self, pad: usize) -> bool {
        (self.direct)(pad, self.function(pad)) != signal::GPIO || self.outputs[pad] & 0x500 == 0
    }
    pub fn enable_inverted(&self, pad: usize) -> bool {
        self.outputs[pad] >> 11 & 1 != 0
    }
    /// Pad or constant level that the matrix gives this input, `None` when it comes from IO MUX.
    pub fn input_select(&self, number: usize) -> Option<u8> {
        (self.inputs[number] >> 7 != 0).then_some(self.inputs[number] & 0x3F)
    }
    pub fn input_inverted(&self, number: usize) -> bool {
        self.inputs[number] & 0xC0 == 0xC0
    }
    pub fn interrupt_type(&self, pad: usize) -> u32 {
        self.pins[pad] >> 7 & 7
    }

    /// A pad went to another level. True if that raised its interrupt.
    pub fn edge(&mut self, pad: usize, high: bool) -> bool {
        let raises = match self.interrupt_type(pad) {
            1 | 5 => high,
            2 | 4 => !high,
            3 => true,
            _ => false,
        };
        self.status |= u64::from(raises) << pad;
        raises
    }
    /// Level interrupts come back at once while the level lasts.
    fn level_interrupts(&mut self, seen: u64) {
        for pad in 0..PADS {
            let high = seen >> pad & 1 != 0;
            if matches!((self.interrupt_type(pad), high), (4, false) | (5, true)) {
                self.status |= 1 << pad;
            }
        }
    }
}

/// `IO_MUX_GPIOn_REG` as the chip leaves it after reset: datasheet table 2-1, "after reset", and note 5 below it about the
/// drive strength (1 and 2 mean the opposite on GPIO17 and GPIO18).
pub(crate) fn mux_after_reset(pad: usize) -> u32 {
    let input = matches!(pad, 0..=3 | 9..=14 | 17 | 18 | 26..=48);
    let up = matches!(pad, 0 | 26..=32 | 39 | 43 | 44);
    let down = matches!(pad, 45 | 46);
    let strength = if matches!(pad, 19 | 20) { 3 } else { 2 };
    let on = |bit: u32, set: bool| if set { bit } else { 0 };
    strength << FUN_DRV | on(FUN_IE, input) | on(FUN_WPU, up) | on(FUN_WPD, down)
}

/// Half `word` (0 or 1) of a register pair with one bit per pad.
fn half(bits: u64, word: u32) -> u32 {
    (bits >> (word * 32)) as u32
}

/// What a write to a group of registers "value, set, clear" (for each half) makes of `old`.
fn merge(old: u64, register: u32, value: u32) -> u64 {
    let shift = register / 3 * 32;
    let (value, mask) = (u64::from(value) << shift & EXIST, 0xFFFF_FFFF << shift);
    match register % 3 {
        0 => old & !mask | value,
        1 => old | value,
        _ => old & !value,
    }
}

impl Soc {
    pub(super) fn gpio_interrupt(&mut self) {
        let regs = &self.gpio.regs;
        let (on, nmi) = (regs.status & regs.int_ena != 0, regs.status & regs.nmi_ena != 0);
        self.set_source(source::GPIO, on);
        self.set_source(source::GPIO_NMI, nmi);
    }

    pub(crate) fn gpio_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        let regs = &self.gpio.regs;
        let index = |base: u32| ((offset - base) / 4) as usize;
        match offset {
            0x00 => regs.others[0],
            0x04 => half(regs.out, 0),
            0x10 => half(regs.out, 1),
            0x1C => regs.others[1],
            0x20 => half(regs.enable, 0),
            0x2C => half(regs.enable, 1),
            0x38 => regs.strap,
            0x3C => half(self.gpio.seen, 0),
            0x40 => half(self.gpio.seen, 1),
            0x44 | 0x14C => half(regs.status, 0),
            0x50 | 0x150 => half(regs.status, 1),
            0x5C => half(regs.status & regs.int_ena, 0),
            0x68 => half(regs.status & regs.int_ena, 1),
            0x60 => half(regs.status & regs.nmi_ena, 0),
            0x6C => half(regs.status & regs.nmi_ena, 1),
            0x74..0x138 => regs.pins[index(0x74)],
            0x154..0x554 => u32::from(regs.inputs[index(0x154)]),
            0x554..0x618 => u32::from(regs.outputs[index(0x554)]),
            0x62C => regs.others[2],
            0x6FC => 0x190_7040,
            0xF00..0xF28 => regs.sigma_delta[index(0xF00)],
            0xF28 => 0x180_2260,
            _ => 0,
        }
    }

    pub(crate) fn gpio_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let index = |base: u32| ((offset - base) / 4) as usize;
        match offset {
            0x00 => self.gpio.regs.others[0] = value,
            0x04..=0x18 => {
                let new = merge(self.gpio.regs.out, (offset - 4) / 4, value);
                let changed = std::mem::replace(&mut self.gpio.regs.out, new) ^ new;
                self.gpio_apply_some(mem, changed);
            }
            0x1C => self.gpio.regs.others[1] = value,
            0x20..=0x34 => {
                let new = merge(self.gpio.regs.enable, (offset - 0x20) / 4, value);
                let changed = std::mem::replace(&mut self.gpio.regs.enable, new) ^ new;
                self.gpio_apply_some(mem, changed);
            }
            0x44..=0x58 => {
                self.gpio.regs.status = merge(self.gpio.regs.status, (offset - 0x44) / 4, value);
                self.gpio.regs.level_interrupts(self.gpio.seen);
                self.gpio_interrupt();
            }
            0x74..0x138 => {
                let pad = index(0x74);
                let regs = &mut self.gpio.regs;
                let changed = std::mem::replace(&mut regs.pins[pad], value) ^ value;
                regs.int_ena = regs.int_ena & !(1 << pad) | u64::from(value & INT_ENA != 0) << pad;
                regs.nmi_ena = regs.nmi_ena & !(1 << pad) | u64::from(value & NMI_ENA != 0) << pad;
                regs.level_interrupts(self.gpio.seen);
                self.gpio_interrupt();
                if changed & PAD_DRIVER != 0 {
                    self.gpio_apply_some(mem, 1 << pad);
                }
                if changed & INT_TYPE != 0 {
                    self.gpio_listeners_changed(mem);
                    self.pump(mem);
                }
            }
            0x154..0x554 => {
                let number = index(0x154);
                self.gpio.regs.inputs[number] = value as u8;
                self.gpio.connect_input(number);
                self.gpio.list_inputs();
                self.gpio_listeners_changed(mem);
                let level = self.gpio.input(number);
                self.gpio_signal(mem, number, level);
                self.pump(mem);
            }
            0x554..0x618 => {
                let pad = index(0x554);
                self.gpio.regs.outputs[pad] = value as u16 & 0xFFF;
                self.gpio_reconfigure(mem, pad);
                self.pump(mem);
            }
            0x62C => self.gpio.regs.others[2] = value,
            0xF00..0xF28 => {
                self.gpio.regs.sigma_delta[index(0xF00)] = value;
                self.sigma_delta_changed(mem);
            }
            _ => {}
        }
    }

    fn gpio_apply_some(&mut self, mem: &mut Memory, mut pads: u64) {
        if pads == 0 {
            return;
        }
        while pads != 0 {
            let pad = pads.trailing_zeros() as usize;
            pads &= pads - 1;
            self.gpio_apply(mem, pad);
        }
        self.pump(mem);
    }

    /// Pulse density outputs, seen by the board as their average (TRM 6.5.4).
    fn sigma_delta_changed(&mut self, mem: &mut Memory) {
        let regs = self.gpio.regs.sigma_delta;
        if regs[9] & SIGMA_DELTA_CLOCK == 0 {
            return;
        }
        for (channel, value) in regs[..8].iter().enumerate() {
            let density = (f64::from(*value as u8 as i8) + 128.0) / 256.0;
            self.gpio_drive(mem, signal::SIGMA_DELTA + channel, Some(Drive::Average(density)));
        }
        self.pump(mem);
    }

    pub(crate) fn io_mux_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        match offset {
            0 => self.gpio.regs.pin_ctrl,
            0x04..=0xC4 => self.gpio.regs.mux[offset as usize / 4 - 1],
            0xFC => 0x190_7160,
            _ => 0,
        }
    }

    pub(crate) fn io_mux_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        match offset {
            0 => self.gpio.regs.pin_ctrl = value,
            0x04..=0xC4 => {
                let pad = offset as usize / 4 - 1;
                let old = self.gpio.regs.function(pad);
                self.gpio.regs.mux[pad] = value & 0xFFFF;
                let new = self.gpio.regs.function(pad);
                if old != new {
                    for number in [old, new].map(|select| (self.chip.function)(pad, select)) {
                        if number < signal::GPIO {
                            self.gpio.connect_input(number);
                        }
                    }
                    self.gpio.list_inputs();
                    if (self.chip.function)(pad, new) == signal::NONE {
                        self.report_feature(Unit::IoMux, &format!("function {new} of GPIO{pad}"));
                    }
                }
                self.gpio_reconfigure(mem, pad);
                self.gpio.regs.level_interrupts(self.gpio.seen);
                self.gpio_interrupt();
                self.pump(mem);
            }
            _ => {}
        }
    }
}

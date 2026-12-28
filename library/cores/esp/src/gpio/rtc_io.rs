//! RTC IO: the low-power side of GPIO0 to GPIO21 (TRM 6.7 and 6.14.4). A pad belongs to it while its `MUX_SEL` is set.
use super::{Drive, Line, Pad};
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

const RTC_PADS: usize = 22;
/// The registers with one bit per pad start at bit 10.
const SHIFT: u32 = 10;

// RTC_IO_TOUCH_PADn_REG and its likes
const FUN_IE: u32 = 1 << 13;
const FUN_SEL: u32 = 17;
const MUX_SEL: u32 = 1 << 19;
const RUE: u32 = 1 << 27;
const RDE: u32 = 1 << 28;
const DRV: u32 = 29;

#[derive(Debug, Clone)]
pub(super) struct RtcIo {
    out: u32,
    enable: u32,
    status: u32,
    pins: [u32; RTC_PADS],
    pads: [u32; RTC_PADS],
    /// `EXT_WAKEUP0`, `XTL_EXT_CTR`, `SAR_I2C_IO`, `TOUCH_CTRL`.
    others: [u32; 4],
}

impl RtcIo {
    pub fn new() -> Self {
        // the crystal pins start without the pull-down of the others (TRM registers 6.52 to 6.55)
        let pads = std::array::from_fn(|pad| 2 << DRV | if matches!(pad, 15 | 16) { 0 } else { RDE });
        Self { out: 0, enable: 0, status: 0, pins: [0; RTC_PADS], pads, others: [0; 4] }
    }

    #[inline]
    pub fn owns(&self, pad: usize) -> bool {
        self.pads.get(pad).is_some_and(|p| p & MUX_SEL != 0)
    }
    /// What drives the pad, open drain, strength, and pull-up and pull-down.
    pub fn state(&self, pad: usize) -> (Line, bool, usize, (bool, bool)) {
        let config = self.pads[pad];
        let is_gpio = config & 3 << FUN_SEL == 0;
        let line = Line { drive: Drive::from(self.out >> pad & 1 != 0), enabled: self.enable >> pad & 1 != 0 && is_gpio };
        (line, self.pins[pad] >> 2 & 1 != 0, (config >> DRV & 3) as usize, (config & RUE != 0, config & RDE != 0))
    }
    /// Pads that the RTC side sees high, one bit each.
    fn seen(&self, levels: u64) -> u32 {
        (0..RTC_PADS).filter(|p| self.pads[*p] & (MUX_SEL | FUN_IE) == MUX_SEL | FUN_IE).fold(0, |all, p| all | 1 << p)
            & levels as u32
    }
}

/// What a write to a group of registers "value, set, clear" makes of `old`.
fn merge(old: u32, register: u32, value: u32) -> u32 {
    match register {
        0 => value >> SHIFT,
        1 => old | value >> SHIFT,
        _ => old & !(value >> SHIFT),
    }
}

impl Soc {
    /// RTC IO: survives a reset of the core.
    pub(crate) fn rtc_io_reset(&mut self, mem: &mut Memory) {
        self.gpio.rtc = RtcIo::new();
        for pad in 0..RTC_PADS {
            self.gpio_reconfigure(mem, pad);
        }
        self.pump(mem);
    }

    /// Offset from 0x60008400.
    pub(crate) fn rtc_io_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        let rtc = &self.gpio.rtc;
        let index = |base: u32| ((offset - base) / 4) as usize;
        match offset {
            0x00 => rtc.out << SHIFT,
            0x0C => rtc.enable << SHIFT,
            0x18 => rtc.status << SHIFT,
            0x24 => rtc.seen(self.gpio.levels) << SHIFT,
            0x28..0x80 => rtc.pins[index(0x28)],
            0x84..0xDC => rtc.pads[index(0x84)],
            0xDC..0xEC => rtc.others[index(0xDC)],
            0x1FC => 0x190_3170,
            _ => 0,
        }
    }

    pub(crate) fn rtc_io_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let index = |base: u32| ((offset - base) / 4) as usize;
        let rtc = &mut self.gpio.rtc;
        let changed = match offset {
            0x00..=0x08 => {
                let new = merge(rtc.out, offset / 4, value);
                std::mem::replace(&mut rtc.out, new) ^ new
            }
            0x0C..=0x14 => {
                let new = merge(rtc.enable, (offset - 0x0C) / 4, value);
                std::mem::replace(&mut rtc.enable, new) ^ new
            }
            0x18..=0x20 => {
                rtc.status = merge(rtc.status, (offset - 0x18) / 4, value);
                0
            }
            0x28..0x80 => {
                rtc.pins[index(0x28)] = value;
                1 << index(0x28)
            }
            0x84..0xDC => {
                rtc.pads[index(0x84)] = value;
                if value & MUX_SEL != 0 && value >> FUN_SEL & 3 != 0 {
                    self.report_feature(Unit::RtcIo, "the I2C controller of the ULP coprocessor");
                }
                1 << index(0x84)
            }
            0xDC..0xEC => {
                rtc.others[index(0xDC)] = value;
                0
            }
            _ => 0,
        };
        if changed != 0 {
            for pad in (0..RTC_PADS).filter(|p| changed >> p & 1 != 0) {
                self.gpio_reconfigure(mem, pad);
            }
            self.pump(mem);
        }
    }

    /// Pad that `EXT_WAKEUP0_SEL` chose to wake the chip.
    pub(crate) fn gpio_ext0_pad(&self) -> usize {
        (self.gpio.rtc.others[0] >> 27) as usize
    }
    /// A pad is at the level that its wake-up setting waits for: `GPIO_PINn_WAKEUP_ENABLE` or, all that is left in deep
    /// sleep, `RTC_GPIO_PINn_WAKEUP_ENABLE`. Bits and interrupt types are the same in both.
    pub(crate) fn gpio_wakes(&self, deep: bool) -> bool {
        if deep && self.chip.wakes_by_rtc_cntl {
            return self.gpio_waking_pads() != 0;
        }
        let wakes = |(pad, config): (usize, &u32)| {
            let wanted = match config >> 7 & 7 {
                4 => 0,
                5 => 1,
                _ => return false,
            };
            config >> 10 & 1 != 0 && self.gpio.levels >> pad & 1 == wanted
        };
        self.gpio.rtc.pins.iter().enumerate().any(wakes) || !deep && self.gpio.regs.pins.iter().enumerate().any(wakes)
    }

    /// The pads that end deep sleep now, by `RTC_CNTL_GPIO_WAKEUP_REG` (C3 TRM register 9.52): enable and type of GPIO0 to GPIO5 from
    /// the top down.
    pub(crate) fn gpio_waking_pads(&self) -> u32 {
        let conf = self.rtc.reg(crate::rtc::reg::GPIO_WAKEUP);
        let wakes = |pad: &u32| {
            let high = self.gpio.levels >> pad & 1 != 0;
            conf >> (31 - pad) & 1 != 0 && matches!((conf >> (23 - 3 * pad) & 7, high), (4, false) | (5, true))
        };
        (0..6).filter(wakes).fold(0, |all, pad| all | 1 << pad)
    }

    /// Voltage at a pad for the converters, `None` when it floats.
    pub(crate) fn gpio_volts(&mut self, pad: usize) -> Option<f64> {
        if self.gpio.soldered >> pad & 1 != 0 {
            return self.gpio.pin(pad).and_then(|pin| self.fabric.volts_now(pin));
        }
        if let Pad::Drives(volts, _) = self.gpio.applied[pad] { Some(volts) } else { None }
    }
}

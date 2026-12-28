//! LCD_CAM, the interface for parallel displays and cameras (TRM chapter 29), as far as a driver needs it to go on. Owner: espio.
//!
//! A transfer to a display takes its data through DMA, lasts as long as the real one and ends with its interrupt, but nothing
//! moves on the pads, and a finding says so. The same goes for a camera: no frame ever arrives.
use crate::clock::{Ticks, XTAL};
use crate::events::{NEVER, slot};
use crate::gdma::dma_peripheral;
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

const LCD_CLOCK: usize = 0x00;
const CAM_CTRL1: usize = 0x08;
const LCD_USER: usize = 0x14;
const LCD_CTRL: usize = 0x1C;

// LCD_CAM_LCD_USER_REG
const DOUT_CYCLES: u32 = 0x1FFF;
const ALWAYS_OUT: u32 = 1 << 13;
const TWO_BYTES: u32 = 1 << 23;
const DOUT: u32 = 1 << 24;
const DUMMY: u32 = 1 << 25;
const CMD: u32 = 1 << 26;
const LCD_START: u32 = 1 << 27;
const LCD_RESET: u32 = 1 << 28;
const CMD_2_CYCLES: u32 = 1 << 31;
// LCD_CAM_LCD_CTRL_REG
const RGB_MODE: u32 = 1 << 31;
// LCD_CAM_CAM_CTRL1_REG
const CAM_START: u32 = 1 << 29;

const TRANS_DONE: u32 = 1 << 1;

/// The largest picture: a list of descriptors that ends in itself would never end otherwise.
const LONGEST: usize = 8 << 20;

#[derive(Debug)]
pub(crate) struct LcdCam {
    regs: [u32; 0x40],
    raw: u32,
    ena: u32,
}

impl Default for LcdCam {
    fn default() -> Self {
        Self { regs: [0; 0x40], raw: 0, ena: 0 }
    }
}

impl LcdCam {
    /// Ticks per word on the bus (TRM 29.3.3.1): the source by `CLKM_DIV_NUM` + B/A, then by `CLKCNT_N` + 1.
    fn word(&self) -> Ticks {
        let clock = u64::from(self.regs[LCD_CLOCK / 4]);
        let source = match clock >> 29 & 3 {
            2 => 2, // 240 MHz
            3 => 3, // 160 MHz
            _ => XTAL,
        };
        let whole = match clock >> 9 & 0xFF {
            0 => 256,
            n => n.max(2),
        };
        let (b, a) = (clock >> 17 & 0x3F, (clock >> 23 & 0x3F).max(1));
        let divided = (source * (whole * a + b)).div_ceil(a);
        if clock >> 6 & 1 != 0 { divided } else { divided * ((clock & 0x3F) + 1) }
    }
}

impl Soc {
    pub(crate) fn lcd_cam_reset(&mut self) {
        self.lcd_cam = LcdCam::default();
        self.events.set(slot::LCD_CAM, NEVER);
        self.lcd_cam_interrupt();
    }

    fn lcd_cam_interrupt(&mut self) {
        let on = self.lcd_cam.raw & self.lcd_cam.ena != 0;
        self.set_source(source::LCD_CAM, on);
    }

    pub(crate) fn lcd_cam_event(&mut self) {
        self.lcd_cam.raw |= TRANS_DONE;
        self.lcd_cam_interrupt();
    }

    fn lcd_start(&mut self, mem: &mut Memory) {
        let user = self.lcd_cam.regs[LCD_USER / 4];
        self.report_feature(
            Unit::LcdCam,
            "what a parallel display shows; transfers to it end in time, but its wires do not move",
        );
        if self.lcd_cam.regs[LCD_CTRL / 4] & RGB_MODE != 0 {
            return; // frames without end, which nobody sees
        }
        let mut words = if user & CMD != 0 { 1 + u64::from(user & CMD_2_CYCLES != 0) } else { 0 };
        if user & DUMMY != 0 {
            words += u64::from(user >> 29 & 3) + 1;
        }
        if user & DOUT != 0 {
            let width = if user & TWO_BYTES != 0 { 2 } else { 1 };
            let wanted = if user & ALWAYS_OUT != 0 { LONGEST } else { ((user & DOUT_CYCLES) as usize + 1) * width };
            let (mut bytes, mut taken) = ([0; 256], 0);
            while taken < wanted {
                let piece = (wanted - taken).min(bytes.len());
                let got = self.gdma_take(mem, dma_peripheral::LCD_CAM, &mut bytes[..piece]);
                taken += got;
                if got < piece {
                    break;
                }
            }
            words += (taken / width) as u64;
        }
        self.events.set(slot::LCD_CAM, self.now + words.max(1) * self.lcd_cam.word());
    }

    pub(crate) fn lcd_cam_read(&mut self, offset: u32) -> u32 {
        let l = &self.lcd_cam;
        match offset {
            0x64 => l.ena,
            0x68 => l.raw,
            0x6C => l.raw & l.ena,
            0xFC => 0x200_3020,
            _ => l.regs.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn lcd_cam_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        match offset as usize {
            0x64 => {
                self.lcd_cam.ena = value & 0xF;
                self.lcd_cam_interrupt();
            }
            0x70 => {
                self.lcd_cam.raw &= !value;
                self.lcd_cam_interrupt();
            }
            0x68 | 0x6C => {}
            register => {
                let Some(place) = self.lcd_cam.regs.get_mut(register / 4) else { return };
                let before = std::mem::replace(place, value);
                match register {
                    LCD_USER => {
                        *place = value & !LCD_RESET;
                        if value & LCD_RESET != 0 || value & LCD_START == 0 {
                            self.events.set(slot::LCD_CAM, NEVER);
                        }
                        if value & !before & LCD_START != 0 {
                            self.lcd_start(mem);
                        }
                    }
                    CAM_CTRL1 if value & !before & CAM_START != 0 => {
                        self.report_feature(Unit::LcdCam, "a camera; no picture ever arrives");
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;
    use crate::clock::TICK_HZ;

    const LCD: u32 = 0x6004_1000;

    /// `lcd_periph_trigger_quick_trans_done_event` of `esp_lcd_panel_io_i80.c`: one word without data, and a wait without end.
    #[test]
    fn a_transfer_ends_in_time_and_says_that_nobody_sees_it() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, 0x600C_001C, 0x700).unwrap(); // LCD_CAM_CLK_EN
        soc.write_word(&mut mem, 0x600C_0024, 0).unwrap();
        // 160 MHz by 2 by 8: 10 MHz
        soc.write_word(&mut mem, LCD, 3 << 29 | 2 << 9 | 7).unwrap();
        soc.write_word(&mut mem, LCD + 0x64, TRANS_DONE).unwrap();
        soc.write_word(&mut mem, LCD + 0x14, CMD | CMD_2_CYCLES | LCD_START).unwrap();
        let end = soc.now + 2 * TICK_HZ / 10_000_000;
        soc.run_events(&mut mem, end - 1);
        assert_eq!(soc.read_word(&mut mem, LCD + 0x68), Ok(0));
        soc.run_events(&mut mem, end);
        assert!(soc.matrix.level(source::LCD_CAM));
        soc.write_word(&mut mem, LCD + 0x70, TRANS_DONE).unwrap();
        assert!(!soc.matrix.level(source::LCD_CAM));
        assert!(soc.fabric.findings().iter().any(|f| f.kind.name() == "library" && f.message.contains("display")));
    }
}

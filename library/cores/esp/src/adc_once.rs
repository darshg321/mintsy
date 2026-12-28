//! Converters of a chip without SENS (C3 TRM chapter 34): software starts a single conversion in `APB_SARADC`, and timed ones
//! follow one table for both converters. Times, clocks and results are in `adc.rs`.
use crate::adc::{CONVERSION, DONE_INT};
use crate::gdma::dma_peripheral;
use crate::memory::Memory;
use crate::soc::Soc;

const CTRL: usize = 0x00;
const PATTERN: usize = 0x18;
const ONETIME: usize = 0x20;
const DATA: [usize; 2] = [0x2C, 0x30];
const SENSOR: usize = 0x58;

/// `ONETIME_START`, and the bits that choose the converters.
const START: u32 = 1 << 29;
const CHOICE: [u32; 2] = [1 << 31, 1 << 30];

/// `soc/apb_saradc_reg.h`.
pub(crate) fn after_reset() -> [u32; 0x20] {
    let mut registers = [0; 0x20];
    for (offset, value) in [(CTRL, 0x4003_8240), (ONETIME, 0x1A00_0000), (SENSOR, 0x1_8000), (0x5C, 0x4002), (0x60, 0x8000)] {
        registers[offset / 4] = value;
    }
    registers
}

impl Soc {
    pub(crate) fn adc_once_read(&self, offset: u32) -> u32 {
        let offset = offset as usize;
        match DATA.iter().position(|data| *data == offset) {
            Some(unit) => self.adc.data[unit],
            None if offset == SENSOR => self.adc.once[SENSOR / 4] & !0xFF | self.temperature() & 0xFF,
            None => self.adc.once.get(offset / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn adc_once_write(&mut self, offset: u32, value: u32) {
        let offset = offset as usize;
        let Some(register) = self.adc.once.get_mut(offset / 4) else { return };
        let before = std::mem::replace(register, value);
        if offset == ONETIME && value & !before & START != 0 {
            for (unit, bit) in CHOICE.into_iter().enumerate() {
                if value & bit != 0 {
                    self.adc.single[unit] = self.now + CONVERSION;
                }
            }
        }
        if offset == CTRL && value >> 23 & 1 != 0 {
            self.adc.pattern = [0; 2]; // SAR_PATT_P_CLEAR
        }
    }

    pub(crate) fn adc_once_done(&mut self, unit: usize) {
        let control = self.adc.once[ONETIME / 4];
        let channel = control >> 25 & 15;
        self.adc.data[unit] = self.adc_convert(unit, channel, control >> 23) | channel << 13;
        self.adc.raw |= DONE_INT[unit];
    }

    /// One timed conversion: the next entry of the table, which names converter, channel and attenuation
    /// (`adc_digi_pattern_table_t`).
    pub(crate) fn adc_sample_one_table(&mut self, mem: &mut Memory) {
        let index = self.adc.pattern[0];
        let length = self.adc.once[CTRL / 4] >> 15 & 7;
        self.adc.pattern[0] = if index >= length { 0 } else { index + 1 };
        let entry = self.adc.once[PATTERN / 4 + index as usize / 4] >> (18 - index % 4 * 6);
        let (attenuation, channel, unit) = (entry, entry >> 2 & 7, (entry >> 5 & 1) as usize);
        let mut value = self.adc_convert(unit, channel, attenuation);
        if self.adc.apb[1] >> [9, 10][unit] & 1 != 0 {
            value ^= 0xFFF;
        }
        self.adc.data[unit] = value | channel << 13;
        self.adc.raw |= DONE_INT[unit];
        self.adc.in_frame += 1;
        let last = self.adc.in_frame >= (self.adc.apb[0x6C / 4] & 0xFFFF).max(1);
        if last {
            self.adc.in_frame = 0;
        }
        // `adc_digi_output_data_t`, type 2
        let word = value | channel << 13 | (unit as u32) << 16;
        self.gdma_give(mem, dma_peripheral::ADC, &word.to_le_bytes(), last);
    }
}

//! Analog: the two converters with their RTC controllers in SENS and the one for DMA in `APB_SARADC`, and the temperature
//! sensor (TRM chapter 39).
//!
//! Voltages come from the board's DC solution. A result is what the calibration of ESP-IDF turns back into that voltage,
//! with the calibration values that `efuse.rs` puts into the chip, so a firmware that calibrates reads the truth and one that
//! does not is off as on the bench. Continuous sampling is one event per millisecond at most.
use crate::chips::Chip;
use crate::clock::{TICK_HZ, Ticks};
use crate::events::{NEVER, slot};
use crate::gdma::dma_peripheral;
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

/// Block of the converters behind the internal I2C bus (`soc/regi2c_saradc.h`).
const I2C_SAR_ADC: u8 = 0x69;

/// What the converters of a chip measure. All figures are by converter and attenuation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Figures {
    /// GPIO of channel 0, and how many channels have a pad.
    pub first_pad: [usize; 2],
    pub channels: [u32; 2],
    /// Voltage in mV and the raw result there, and the start value of the converter that takes its offset away: what
    /// `esp_efuse_rtc_calib.c` makes of eFuses that say "no deviation".
    pub millivolts: [[f64; 4]; 2],
    pub codes: [[f64; 4]; 2],
    pub initial: [[i32; 4]; 2],
    /// How far the converter is off, in mV, as a polynomial of the reading in mV: `curve_fitting_coefficients.c`.
    pub error: [[[f64; 5]; 4]; 2],
    /// Single conversions are started in SENS, otherwise in `APB_SARADC` (`adc_once.rs`).
    pub by_sens: bool,
}

pub(crate) const S3: Figures = Figures {
    first_pad: [1, 11],
    channels: [10, 10],
    millivolts: [[850.0; 4]; 2],
    codes: [[3200.0, 2400.0, 1700.0, 900.0], [3240.0, 2410.0, 1720.0, 915.0]],
    initial: [[1850, 1940, 1940, 2010], [2020; 4]],
    error: ERROR,
    by_sens: true,
};

const ERROR: [[[f64; 5]; 4]; 2] = [
    [
        [-2.785_653_141_953_834_4, -0.005_087_154_056_952_8, 9.798_249_589e-6, 0.0, 0.0],
        [-2.983_102_291_502_869_5, -0.004_939_318_586_880_6, 1.013_794_305_48e-5, 0.0, 0.0],
        [-2.328_554_574_629_641_7, -0.014_764_018_104_741_4, 2.083_855_253_14e-5, 0.0, 0.0],
        [-0.644_403_418_269_478, -0.064_433_488_864_753_6, 1.297_891_447_611e-4, -7.076_971_8e-8, 1.351_5e-11],
    ],
    [
        [-2.566_865_165_432_892_7, 0.000_135_354_886_961_5, 3.661_526_518_9e-6, 0.0, 0.0],
        [-2.369_018_469_029_840_4, -0.006_631_989_422_618_5, 1.189_649_959_59e-5, 0.0, 0.0],
        [-0.945_249_939_702_061_7, -0.020_099_677_395_438_7, 2.590_114_679_56e-5, 0.0, 0.0],
        [1.224_771_976_433_692_4, -0.075_571_790_494_346_2, 1.478_791_187_119e-4, -7.967_252_8e-8, 1.503_8e-11],
    ],
];

/// 25 cycles per conversion (TRM 39.3.7.1) of a clock of 5 MHz, the fastest one with full precision.
pub(crate) const CONVERSION: Ticks = TICK_HZ / 5_000_000 * 25;
const GROUP: Ticks = TICK_HZ / 1000;

/// Temperature of the die: some degrees above a room.
const DIE_CELSIUS: f64 = 35.0;

/// Counts per charge and discharge of a touch pad that nobody touches. Real boards show some 25000 for the usual 500 cycles;
/// the manual has no figure, because it depends on the copper.
const TOUCH_COUNTS: u32 = 50;

// SENS_SAR_MEASn_CTRL2_REG
const START_FORCE: u32 = 1 << 18;
const START_SAR: u32 = 1 << 17;
const DONE_SAR: u32 = 1 << 16;
/// Of the readers' control registers: bit 28 for the first converter, 29 for the second.
const DATA_INV: [u32; 2] = [1 << 28, 1 << 29];

// APB_SARADC
const TIMER_EN: u32 = 1 << 24;
const APB_ADC_TRANS: u32 = 1 << 31;
const APB_ADC_RESET_FSM: u32 = 1 << 30;
pub(crate) const DONE_INT: [u32; 2] = [1 << 31, 1 << 30];

#[derive(Debug, Clone)]
pub(crate) struct Adc {
    sens: [u32; 0x80],
    pub apb: [u32; 0x20],
    /// Registers of `APB_SARADC` that only a chip without SENS has, by its own offsets.
    pub once: [u32; 0x20],
    pub raw: u32,
    ena: u32,
    /// When the conversion started by software ends, for each converter.
    pub single: [Ticks; 2],
    /// The next group of timed conversions, and how many it has.
    group_at: Ticks,
    group: u64,
    /// Position in each pattern table, and conversions since the last frame ended.
    pub pattern: [u32; 2],
    pub in_frame: u32,
    /// Which converter comes next when they take turns.
    turn: usize,
    pub data: [u32; 2],
}

impl Adc {
    pub fn new(chip: &Chip) -> Self {
        let (mut sens, mut apb) = ([0; 0x80], [0; 0x20]);
        for (offset, value) in [
            (0x00, 1 << 29 | 1 << 18 | 2),
            (0x14, 0xFFFF_FFFF),
            (0x24, 1 << 30 | 1 << 18 | 1 << 16 | 2),
            (0x38, 0xFFFF_FFFF),
            (0x50, 6 << 14 | 1 << 12),
            (0x5C, 0xFFF0_7FFF),
        ] {
            sens[offset / 4] = value;
        }
        for (offset, value) in [
            (0x00, 1 << 30 | 15 << 19 | 15 << 15 | 4 << 7 | 1 << 6),
            (0x04, 10 << 12 | 255 << 1),
            (0x0C, 255 << 16 | 8 << 8 | 8),
            (0x38, 2 << 10 | 1 << 8),
            (0x3C, 0xD << 19 | 0xD << 14),
            (0x44, 0x1FFF << 5 | 0xD),
            (0x48, 0x1FFF << 5 | 0xD),
            (0x6C, 255),
            (0x70, 4),
        ] {
            apb[offset / 4] = value;
        }
        Self {
            sens,
            apb,
            once: if chip.adc.by_sens { [0; 0x20] } else { crate::adc_once::after_reset() },
            raw: 0,
            ena: 0,
            single: [NEVER; 2],
            group_at: NEVER,
            group: 0,
            pattern: [0; 2],
            in_frame: 0,
            turn: 0,
            data: [0; 2],
        }
    }
}

/// The raw result for a voltage, before the offset. Inverts what `adc_cali_curve_fitting.c` does.
fn convert(figures: &Figures, unit: usize, attenuation: usize, volts: f64) -> f64 {
    let millivolts = volts.max(0.0) * 1000.0;
    let error = |reading: f64| figures.error[unit][attenuation].iter().rev().fold(0.0, |sum, k| sum * reading + k);
    // the error changes slowly, so putting the result in again and again finds the reading
    let reading = (0..12).fold(millivolts, |reading, _| millivolts + error(reading));
    reading.max(0.0) * figures.codes[unit][attenuation] / figures.millivolts[unit][attenuation]
}

impl Soc {
    /// Both blocks. SENS belongs to the RTC part, and is reset with the rest until something depends on the difference.
    pub(crate) fn adc_reset(&mut self) {
        self.adc = Adc::new(self.chip);
        self.adc_schedule();
    }

    /// One conversion of converter 0 or 1.
    pub(crate) fn adc_convert(&mut self, unit: usize, channel: u32, attenuation: u32) -> u32 {
        // channels 0 to 9 are GPIO1 to GPIO10 and GPIO11 to GPIO20 (TRM table 6.13-2)
        let grounded = self.regi2c.value(I2C_SAR_ADC, 7) >> [5, 7][unit] & 1 != 0;
        let volts = if grounded || channel >= self.chip.adc.channels[unit] {
            0.0
        } else {
            self.gpio_volts(self.chip.adc.first_pad[unit] + channel as usize).unwrap_or(0.0) // the sampling capacitor stays empty
        };
        let attenuation = (attenuation & 3) as usize;
        let [low, high] = [0, 1].map(|n| i32::from(self.regi2c.value(I2C_SAR_ADC, [0, 3][unit] + n)));
        let code = (high & 15) << 8 | low;
        // a firmware that has never set the start value finds the one that is right
        let offset = if code == 0 { 0 } else { self.chip.adc.initial[unit][attenuation] - code };
        (convert(&self.chip.adc, unit, attenuation, volts).round() as i32 + offset).clamp(0, 4095) as u32
    }

    pub(crate) fn adc_schedule(&mut self) {
        let a = &self.adc;
        self.events.set(slot::ADC, a.single[0].min(a.single[1]).min(a.group_at));
        self.set_source(source::APB_ADC, self.adc.raw & self.adc.ena != 0);
    }

    pub(crate) fn adc_event(&mut self, mem: &mut Memory) {
        for unit in 0..2 {
            if self.adc.single[unit] <= self.now {
                self.adc.single[unit] = NEVER;
                if !self.chip.adc.by_sens {
                    self.adc_once_done(unit);
                    continue;
                }
                let (measure, attenuations, reader) = ([0x0C, 0x30][unit], [0x14, 0x38][unit], [0x00, 0x24][unit]);
                let pads = self.adc.sens[measure / 4] >> 19 & 0xFFF;
                let channel = pads.trailing_zeros();
                let attenuation = self.adc.sens[attenuations / 4] >> ((channel & 15) * 2);
                let mut value = self.adc_convert(unit, channel, attenuation);
                if self.adc.sens[reader / 4] & DATA_INV[unit] != 0 {
                    value ^= 0xFFF;
                }
                let register = &mut self.adc.sens[measure / 4];
                *register = *register & !0xFFFF | DONE_SAR | value;
            }
        }
        if self.adc.group_at <= self.now {
            self.adc.group_at = NEVER;
            for _ in 0..self.adc.group {
                self.adc_sample(mem);
            }
            self.adc_next_group();
        }
        self.adc_schedule();
    }

    /// Time between two triggers of the timer: twice `TIMER_TARGET` cycles of the divided clock (TRM 39.3.7).
    fn adc_interval(&self) -> Option<Ticks> {
        let clock = u64::from(self.adc.apb[0x70 / 4]);
        let source = match clock >> 21 & 3 {
            1 => 2, // PLL_D2_CLK, 240 MHz
            2 => self.clocks.apb,
            _ => return None,
        };
        let (a, b) = (clock >> 14 & 0x3F, (clock >> 8 & 0x3F).max(1));
        let cycles = u64::from(self.adc.apb[1] >> 12 & 0xFFF).max(1) * 2;
        Some((cycles * source * (((clock & 0xFF) + 1) * b + a)).div_ceil(b))
    }
    fn adc_next_group(&mut self) {
        let running = self.adc.apb[1] & TIMER_EN != 0 && self.adc.apb[0x6C / 4] & APB_ADC_TRANS != 0;
        let Some(interval) = self.adc_interval().filter(|_| running) else { return };
        let frame = u64::from((self.adc.apb[0x6C / 4] & 0xFFFF).max(1) - self.adc.in_frame);
        self.adc.group = (GROUP / interval).clamp(1, frame.max(1));
        self.adc.group_at = self.now + self.adc.group * interval;
    }

    /// One trigger of the timer.
    fn adc_sample(&mut self, mem: &mut Memory) {
        if !self.chip.adc.by_sens {
            self.adc_sample_one_table(mem);
            return;
        }
        let control = self.adc.apb[0];
        let units: &[usize] = match (control >> 3 & 3, control >> 5 & 1) {
            (0, 0) => &[0],
            (0, _) => &[1],
            (1, _) => &[0, 1],
            _ => {
                self.adc.turn ^= 1;
                if self.adc.turn == 1 { &[0] } else { &[1] }
            }
        };
        for unit in units.iter().copied() {
            let index = self.adc.pattern[unit];
            let length = control >> [15, 19][unit] & 15;
            self.adc.pattern[unit] = if index >= length { 0 } else { index + 1 };
            // four entries of six bits in each register, the first one on top: attenuation, then channel
            let entry = self.adc.apb[[6, 10][unit] + index as usize / 4] >> (18 - index % 4 * 6);
            self.adc_timed(mem, unit, entry >> 2 & 15, entry, 17);
        }
    }

    /// One timed conversion, which goes to the DMA as a word with the number of the converter from bit `unit_at` on
    /// (`adc_digi_output_data_t`).
    pub(crate) fn adc_timed(&mut self, mem: &mut Memory, unit: usize, channel: u32, attenuation: u32, unit_at: u32) {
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
        let word = self.adc.data[unit] | (unit as u32) << unit_at;
        self.gdma_give(mem, dma_peripheral::ADC, &word.to_le_bytes(), last);
    }

    /// Offset from 0x60008800.
    pub(crate) fn sens_read(&mut self, offset: u32) -> u32 {
        match offset {
            0x50 => self.adc.sens[0x50 / 4] & !0x1FF | self.temperature(),
            0x9C => 1 << 31 | self.adc.sens[0x9C / 4], // TOUCH_MEAS_DONE
            // raw, smoothed and benchmark are the same: SENS_TOUCH_PADn_DATA after RTC_CNTL_TOUCH_MEAS_NUM cycles
            0xA4..=0xD8 => (self.rtc.reg(crate::rtc::reg::TOUCH_CTRL1) >> 16) * TOUCH_COUNTS,
            0x1FC => 0x210_1180,
            _ => self.adc.sens.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn sens_write(&mut self, offset: u32, value: u32) {
        let index = offset as usize / 4;
        let Some(register) = self.adc.sens.get_mut(index) else { return };
        let before = std::mem::replace(register, value);
        if let Some(unit) = [0x0C, 0x30].iter().position(|o| *o == offset) {
            // the result and its flag are read only
            self.adc.sens[index] = value & 0xFFFE_0000 | before & 0x1_FFFF;
            let digital = unit == 0 && self.adc.sens[0x10 / 4] >> 31 != 0;
            if value & !before & START_SAR != 0 && value & START_FORCE != 0 && !digital {
                self.adc.sens[index] &= !DONE_SAR;
                self.adc.single[unit] = self.now + CONVERSION;
                self.adc_schedule();
            }
        }
        // thresholds are written when a channel is set up
        if (0x64..0x9C).contains(&offset) {
            self.report_feature(Unit::Sens, "the touch sensor: it never sees a finger");
        }
    }

    /// `TSENS_OUT` and `TSENS_READY`. The driver computes 0.4386 * raw - 27.88 * offset - 20.52 degrees
    /// (`temperature_sensor.c`); the offset belongs to the measuring range (`temperature_sensor_periph.c`).
    pub(crate) fn temperature(&self) -> u32 {
        let sensor = if self.chip.adc.by_sens { self.adc.sens[0x50 / 4] } else { self.adc.once[0x58 / 4] };
        if sensor >> 22 & 1 == 0 {
            return 0; // no power
        }
        let offset = match self.regi2c.value(I2C_SAR_ADC, 6) & 15 {
            5 => -2.0,
            7 => -1.0,
            11 => 1.0,
            10 => 2.0,
            _ => 0.0,
        };
        let raw = ((DIE_CELSIUS + 20.52 + 27.88 * offset) / 0.4386).round().clamp(0.0, 255.0) as u32;
        1 << 8 | raw
    }

    pub(crate) fn apb_adc_read(&mut self, offset: u32) -> u32 {
        match offset {
            0x400.. if !self.chip.adc.by_sens => self.adc_once_read(offset - 0x400),
            0x40 => self.adc.data[0],
            0x78 => self.adc.data[1],
            0x5C => self.adc.ena,
            0x60 => self.adc.raw,
            0x64 => self.adc.raw & self.adc.ena,
            0x3FC => 0x210_1180,
            _ => self.adc.apb.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn apb_adc_write(&mut self, offset: u32, value: u32) {
        match offset {
            0x400.. if !self.chip.adc.by_sens => self.adc_once_write(offset - 0x400, value),
            0x40 | 0x60 | 0x64 | 0x78 => return,
            0x5C => self.adc.ena = value,
            0x68 => self.adc.raw &= !value,
            _ => {
                let Some(register) = self.adc.apb.get_mut(offset as usize / 4) else { return };
                let before = std::mem::replace(register, value);
                match offset {
                    // the bits that put the tables back to their first entry
                    0x00 => {
                        for (unit, bit) in [23, 24].into_iter().enumerate() {
                            if value >> bit & 1 != 0 {
                                self.adc.pattern[unit] = 0;
                            }
                        }
                    }
                    0x3C if value >> 14 & 0x3FF != before >> 14 & 0x3FF && value >> 14 & 0x3FF != 0x1AD => {
                        self.report_feature(Unit::ApbAdc, "the digital filters of the converters");
                    }
                    0x58 if value >> 27 != 0 => self.report_feature(Unit::ApbAdc, "the threshold monitors of the converters"),
                    0x6C if value & APB_ADC_RESET_FSM != 0 => {
                        (self.adc.in_frame, self.adc.turn, self.adc.pattern) = (0, 0, [0; 2]);
                    }
                    _ => {}
                }
                if matches!(offset, 0x04 | 0x6C | 0x70) {
                    self.adc.group_at = NEVER;
                    self.adc_next_group();
                }
            }
        }
        self.adc_schedule();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cali_raw_to_voltage` of ESP-IDF, in floating point.
    fn calibrated(figures: &Figures, unit: usize, attenuation: usize, raw: u32) -> f64 {
        let reading = f64::from(raw) * figures.millivolts[unit][attenuation] / figures.codes[unit][attenuation];
        let k = figures.error[unit][attenuation];
        reading - (0..5).map(|n| k[n] * reading.powi(n as i32)).sum::<f64>()
    }

    /// Ranges of the datasheets: 850, 1100, 1600 and 2900 mV (ESP32-S3, table 5-6), 750, 1050, 1300 and 2500 mV (ESP32-C3, 5-5).
    #[test]
    fn the_calibration_of_the_driver_gives_the_voltage_back() {
        for (figures, limits) in [(&crate::S3.adc, [850, 1100, 1600, 2900]), (&crate::C3.adc, [750, 1050, 1300, 2500])] {
            for unit in 0..2 {
                for (attenuation, limit) in limits.into_iter().enumerate() {
                    for millivolts in (100..=limit).step_by(50) {
                        let raw = convert(figures, unit, attenuation, f64::from(millivolts) / 1000.0).round() as u32;
                        assert!(raw < 4095, "ADC{} attenuation {attenuation}: {millivolts} mV saturates", unit + 1);
                        let read = calibrated(figures, unit, attenuation, raw);
                        assert!((read - f64::from(millivolts)).abs() < 1.5, "{unit} {attenuation} {millivolts} {read}");
                    }
                }
            }
        }
    }
}

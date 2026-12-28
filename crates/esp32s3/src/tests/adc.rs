//! Converters by register access, as `adc_oneshot.c`, `adc_continuous.c` and `adc_ll.h` of ESP-IDF do it.
#![allow(clippy::decimal_bitwise_operands)] // attenuations and channels
use crate::interrupt::source;
use crate::rig::{RAM, Rig};

const SENS: u32 = 0x6000_8800;
const APB_ADC: u32 = 0x6004_0000;
const GDMA: u32 = 0x6003_F000;

/// A divider of 3V3 on GPIO4 (ADC1 channel 3) and GPIO14 (ADC2 channel 3): 1.1 V, and a floating GPIO5.
fn rig() -> Rig {
    Rig::new(&[("3V3", "GPIO4", 20e3), ("GPIO4", "GND", 10e3), ("GPIO14", "GPIO4", 1.0)])
}
impl Rig {
    /// The internal I2C bus that sets the converters (`regi2c_ctrl_write_reg`).
    fn regi2c(&mut self, register: u32, value: u32) {
        self.write(0x6000_E000, 0x69 | register << 8 | value << 16 | 1 << 24);
    }
    /// `adc_oneshot_read`: controller, channel, attenuation, start, wait, result.
    fn oneshot(&mut self, unit: usize, channel: u32, attenuation: u32) -> u32 {
        let (measure, table) = (SENS + [0x0C, 0x30][unit], SENS + [0x14, 0x38][unit]);
        self.modify(measure, 1 << 31 | 1 << 18, 1 << 31 | 1 << 18);
        self.modify(measure, 0xFFF << 19, 1 << (19 + channel));
        self.modify(table, 3 << (channel * 2), attenuation << (channel * 2));
        self.modify(measure, 1 << 17, 0);
        self.modify(measure, 1 << 17, 1 << 17);
        for _ in 0..100 {
            if self.read(measure) >> 16 & 1 != 0 {
                return self.read(measure) & 0xFFFF;
            }
            self.run(1000);
        }
        panic!("the conversion does not end");
    }
}

#[test]
fn a_single_conversion_measures_the_pin() {
    let mut rig = rig();
    // 1.1 V at 12 dB: 850 mV give 900, and the curve bends a little
    let raw = rig.oneshot(0, 3, 3);
    assert!((1130..1180).contains(&raw), "{raw}");
    let second = rig.oneshot(1, 3, 3);
    assert!((1140..1200).contains(&second), "{second}");
    // 1.1 V is the top of the range of 2.5 dB, and too much for 0 dB
    assert!((3000..3200).contains(&rig.oneshot(0, 3, 1)));
    assert_eq!(rig.oneshot(0, 3, 0), 4095);
    assert_eq!(rig.oneshot(0, 4, 3), 0);
}

#[test]
fn the_start_value_shifts_the_result() {
    let mut rig = rig();
    let raw = rig.oneshot(0, 3, 3);
    // the value from the eFuses for 12 dB, 2010
    rig.regi2c(0, 2010 & 0xFF);
    rig.regi2c(1, 2010 >> 8);
    assert_eq!(rig.oneshot(0, 3, 3), raw);
    rig.regi2c(0, 2000 & 0xFF);
    assert_eq!(rig.oneshot(0, 3, 3), raw + 10);
    // measuring the inner ground, as `adc_hal_self_calibration` does
    rig.regi2c(7, 1 << 5);
    assert_eq!(rig.oneshot(0, 3, 3), 10);
}

/// 20 kHz over two channels, frames of 100 samples.
#[test]
fn continuous_sampling_fills_frames() {
    let mut rig = rig();
    rig.enable(0, 28);
    rig.enable(1, 6);
    rig.write(0x600C_0060, 0x400);
    for (index, buffer) in [RAM + 0x1000, RAM + 0x2000].into_iter().enumerate() {
        let at = RAM + index as u32 * 12;
        let next = if index == 0 { RAM + 12 } else { 0 };
        for (n, word) in [1 << 31 | 400, buffer, next].into_iter().enumerate() {
            rig.mem.write_u32(at + n as u32 * 4, word).unwrap();
        }
    }
    rig.write(GDMA + 0x48, 8);
    rig.write(GDMA + 0x10, 2);
    rig.write(GDMA + 0x20, RAM & 0xF_FFFF | 1 << 22);
    // channel 3 at 12 dB, channel 4 at 12 dB
    rig.write(APB_ADC + 0x18, (3 << 2 | 3) << 18 | (4 << 2 | 3) << 12);
    rig.write(APB_ADC, 1 << 25 | 1 << 15 | 1 << 23);
    rig.modify(APB_ADC, 1 << 23, 0);
    rig.write(APB_ADC + 0x6C, 100);
    rig.modify(APB_ADC + 0x6C, 1 << 31, 1 << 31);
    rig.write(APB_ADC + 0x70, 2 << 21 | 1 << 20 | 1 << 8 | 15); // 80 MHz / 16
    rig.write(APB_ADC + 0x04, 125 << 12); // 5 MHz / 2 / 125
    rig.modify(APB_ADC + 0x04, 1 << 24, 1 << 24);
    let took = rig.wait(source::DMA_IN, 100_000_000);
    assert_eq!(took, 5_000_000);
    rig.write(GDMA + 0x14, 0x1F);
    assert_eq!(rig.wait(source::DMA_IN, 100_000_000), 5_000_000);
    let words = [0, 1, 99].map(|n| rig.mem.read_u32(RAM + 0x1000 + n * 4).unwrap());
    let one = rig.oneshot(0, 3, 3);
    assert_eq!(words, [one | 3 << 13, 4 << 13, 4 << 13]);
    assert_eq!(rig.mem.read_u32(RAM), Ok(1 << 30 | 400 << 12 | 400));
}

/// `temperature_sensor_ll_get_raw_value` and the formula of `temperature_sensor.c`, in the range -10 to 80 degrees.
#[test]
fn the_die_is_a_little_warmer_than_a_room() {
    let mut rig = rig();
    rig.regi2c(6, 15);
    rig.modify(SENS + 0x50, 3 << 22, 3 << 22);
    rig.modify(SENS + 0x50, 1 << 24, 1 << 24);
    let value = rig.read(SENS + 0x50);
    assert_eq!(value >> 8 & 1, 1);
    let celsius = 0.4386 * f64::from(value & 0xFF) - 20.52;
    assert!((celsius - 35.0).abs() < 0.5, "{celsius}");
}

/// The driver compares readings with a benchmark, and divides by it: zero would be a broken pad, not an untouched one.
#[test]
fn a_touch_pad_reads_as_untouched_and_that_is_reported() {
    let mut rig = Rig::new(&[]);
    rig.write(0x6000_8108, 500 << 16 | 4); // RTC_CNTL_TOUCH_CTRL1: 500 cycles
    rig.write(SENS + 0x70, 2000); // threshold of pad 4
    assert_eq!(rig.read(SENS + 0x9C) >> 31, 1, "measured");
    for kind in [0, 2, 3] {
        rig.modify(SENS + 0x5C, 3 << 16, kind << 16);
        assert_eq!(rig.read(SENS + 0xB0), 25_000);
    }
    assert!(rig.soc.fabric.findings().iter().any(|f| f.code == "mcu-unmodelled" && f.message.contains("touch")));
}

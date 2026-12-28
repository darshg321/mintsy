//! The transactions of TDK's `motion.arduino.ICM45605` (`inv_imu_transport.c`, `inv_imu_driver.c`).
#![allow(clippy::unwrap_used)]
use board::Level;
use serde_json::{Value, json};
use testbench::{Bench, MS, US, i2c, le16, near, spi};

const POWER: [(&str, &str); 3] = [("VDD", "+3V3"), ("VDDIO", "+3V3"), ("INT1", "~INT1")];

/// The driver's transport over SPI or I2C at 0x68.
struct Imu {
    bench: Bench,
    spi: bool,
}

impl Imu {
    fn new(number: &str, over_spi: bool) -> Self {
        let bench =
            if over_spi { spi(number, &POWER) } else { i2c(number, &[&POWER[..], &[("CS", "+3V3"), ("SDO", "GND")]].concat()) };
        Self { bench, spi: over_spi }
    }
    fn read(&mut self, register: u8, count: usize) -> Vec<u8> {
        if self.spi {
            let mut out = vec![0; count + 1];
            out[0] = register | 0x80;
            return self.bench.transfer(&out)[1..].to_vec();
        }
        self.bench.i2c_read(0x68, register, count).unwrap()
    }
    fn write(&mut self, register: u8, values: &[u8]) {
        let bytes = [&[register], values].concat();
        if self.spi {
            self.bench.transfer(&bytes);
        } else {
            assert!(self.bench.i2c_write(0x68, &bytes));
        }
    }
    /// `read_mreg`
    fn read_indirect(&mut self, address: u16, count: usize) -> Vec<u8> {
        self.bench.wait(4 * US);
        self.write(0x7C, &address.to_be_bytes());
        let mut values = Vec::new();
        for _ in 0..count {
            self.bench.wait(4 * US);
            values.extend(self.read(0x7E, 1));
        }
        values
    }
    /// `write_mreg`
    fn write_indirect(&mut self, address: u16, values: &[u8]) {
        self.bench.wait(4 * US);
        self.write(0x7C, &[&address.to_be_bytes()[..], &values[..1]].concat());
        self.bench.wait(4 * US);
        for value in &values[1..] {
            self.write(0x7E, &[*value]);
            self.bench.wait(4 * US);
        }
    }
    fn change(&mut self, register: u8, mask: u8, value: u8) {
        let old = self.read(register, 1)[0];
        self.write(register, &[old & !mask | value]);
    }
    /// `inv_imu_soft_reset`
    fn begin(&mut self) {
        let kept = [self.read(0x2D, 1)[0], self.read(0x32, 1)[0]];
        self.write(0x7F, &[2]);
        self.bench.wait(MS);
        self.write(0x32, &[kept[1]]);
        self.write(0x2D, &[kept[0]]);
        assert_eq!(self.read_indirect(0xA267, 1)[0] & 2, 0, "little endian");
        assert_eq!(self.read(0x19, 1)[0] & 0x80, 0x80, "reset done");
    }
    /// `startAccel(100, 16)` and `startGyro(100, 2000)` with the given range codes
    fn start(&mut self, accel_range: u8, gyro_range: u8) {
        self.change(0x1B, 0x70, accel_range << 4);
        self.change(0x1B, 0x0F, 9);
        self.change(0x10, 0x03, 3);
        self.change(0x1C, 0xF0, gyro_range << 4);
        self.change(0x1C, 0x0F, 9);
        self.change(0x10, 0x0C, 3 << 2);
    }
    /// `inv_imu_get_register_data`: accel, gyro, temperature.
    fn data(&mut self) -> [f64; 7] {
        let bytes = self.read(0x00, 14);
        std::array::from_fn(|n| f64::from(le16(&bytes[2 * n..]) as i16))
    }
}

#[test]
fn reads_what_was_set_on_both_buses() {
    for over_spi in [false, true] {
        for (number, id) in [("ICM-45605", 0xE5), ("ICM-45686", 0xE9)] {
            let mut imu = Imu::new(number, over_spi);
            assert_eq!(imu.read(0x72, 1), [id]);
            imu.begin();
            imu.bench.give("accel_g", json!([0.5, -1.25, 0.98]));
            imu.bench.give("gyro_dps", json!([100.0, -250.0, 1999.0]));
            imu.bench.give("temperature_c", 31.5);
            imu.start(1, 1);
            imu.bench.wait(60 * MS);
            let data = imu.data();
            for (n, wanted) in [0.5, -1.25, 0.98].into_iter().enumerate() {
                near(data[n] / 2048.0, wanted, 0.0003);
            }
            for (n, wanted) in [100.0, -250.0, 1999.0].into_iter().enumerate() {
                near(data[3 + n] / 16.4, wanted, wanted.abs() * 0.001 + 0.04);
            }
            near(data[6] / 128.0 + 25.0, 31.5, 0.005);
            imu.bench.quiet();
        }
    }
}

/// Tables 1 and 2: LSB per unit in every range.
/// Reset values of DS-000576, pages 83 to 90 and 148 to 188: what a driver that changes single bits starts from.
#[test]
fn settings_after_a_reset() {
    let mut imu = Imu::new("ICM-45605", true);
    assert_eq!(imu.read(0x27, 1), [0x01]);
    assert_eq!(imu.read(0x2F, 1), [0x09]);
    assert_eq!(imu.read(0x32, 3), [0x6C, 0x36, 0x06], "slew rates of the pads");
    assert_eq!(imu.read_indirect(0xA039, 3), [0x33, 0xD9, 0xB6], "pull resistors of the pads");
    assert_eq!(imu.read_indirect(0xA4AA, 1), [0x0A]);
    assert_eq!(imu.read_indirect(0xA581, 1), [0x02]);
    assert_eq!(imu.read(0x2E, 1), [0], "only the ICM-45686 has a second host interface");
    assert_eq!(Imu::new("ICM-45686", true).read(0x2E, 1), [0x02]);
}

#[test]
fn all_ranges() {
    let mut imu = Imu::new("ICM-45686", true);
    imu.begin();
    imu.bench.give("accel_g", json!([0.0, 0.0, 1.0]));
    imu.bench.give("gyro_dps", json!([0.0, 0.0, 10.0]));
    let accel = [1024.0, 2048.0, 4096.0, 8192.0, 16384.0];
    let gyro = [8.2, 16.4, 32.8, 65.5, 131.0, 262.0, 524.3, 1048.6, 2097.2];
    for code in 0..9_u8 {
        imu.start(code.min(4), code);
        imu.bench.wait(60 * MS);
        let data = imu.data();
        near(data[2], accel[usize::from(code.min(4))], 0.5);
        near(data[5] / 10.0, gyro[usize::from(code)], 0.15);
    }
    imu.bench.quiet();
    // the ICM-45605 has no 32 g and 4000 dps
    let mut imu = Imu::new("ICM-45605", true);
    imu.change(0x10, 0x03, 3);
    assert!(imu.bench.found("signal"));
}

#[test]
fn start_up_times() {
    let mut imu = Imu::new("ICM-45605", true);
    imu.start(1, 1);
    imu.bench.wait(9 * MS);
    assert_eq!(imu.data()[2], 0.0, "table 2: 10 ms");
    imu.bench.wait(12 * MS);
    assert_eq!(imu.data()[2], 2048.0);
    imu.bench.give("gyro_dps", json!([50.0, 0.0, 0.0]));
    assert_eq!(imu.data()[3], 0.0);
    imu.bench.wait(30 * MS);
    near(imu.data()[3], 820.0, 1.5);
}

/// Chapter 14, with user offsets (21.1, 22.1) as an example that shows in the data.
#[test]
fn indirect_registers() {
    let mut imu = Imu::new("ICM-45605", true);
    imu.begin();
    assert_eq!(imu.read_indirect(0xA258, 1), [0x60], "reset value of SMC_CONTROL_0");
    assert_eq!(imu.read_indirect(0xA4AC, 1), [0x80]);
    imu.write_indirect(0x0100, &[1, 2, 3, 4]);
    assert_eq!(imu.read_indirect(0x0100, 5), [1, 2, 3, 4, 0], "memory of the motion processor");

    imu.write_indirect(0xA518, &4096_u16.to_le_bytes()); // half a g
    imu.write_indirect(0xA446, &(0x4000_u16 - 1311).to_le_bytes()); // -10 dps
    imu.start(1, 1);
    imu.bench.wait(60 * MS);
    let data = imu.data();
    near(data[0] / 2048.0, 0.5, 0.001);
    near(data[5] / 16.384, -10.0, 0.05);
    assert_eq!(imu.read(0x7F, 1), [1], "IREG_DONE");
    imu.bench.quiet();
    // 14.3: 4 us between two of them. At 24 MHz a burst takes 1.3 us
    imu.bench.hz = 24_000_000;
    imu.write(0x7C, &[0x01, 0x00, 9]);
    imu.write(0x7C, &[0x01, 0x01, 9]);
    assert!(imu.bench.found("signal"));
}

/// `inv_imu_set_fifo_config` and `inv_imu_get_fifo_frame`
fn fifo_config(imu: &mut Imu, hires: bool, watermark: u16) {
    let mut config = imu.read(0x1D, 6);
    imu.write(0x21, &[config[4] & !1]);
    imu.write(0x1D, &[config[0] & 0x3F]);
    let [low, high] = watermark.to_le_bytes();
    config = vec![0x07, low, high, config[3] | 8, 0x06 | u8::from(hires) << 3, 0x02];
    let control = imu.read_indirect(0xA258, 1)[0];
    imu.write_indirect(0xA258, &[control | 1]);
    imu.write(0x1D, &config);
    imu.write(0x1D, &[0x07 | 2 << 6]);
    imu.write(0x21, &[config[4] | 1]);
}

#[test]
fn fifo_frames_and_watermark_interrupt() {
    let mut imu = Imu::new("ICM-45605", true);
    imu.begin();
    imu.write(0x18, &[0x01]); // pulse, push-pull, active high
    imu.write(0x16, &[0x02]);
    imu.bench.give("accel_g", json!([0.25, 0.0, 1.0]));
    imu.bench.give("gyro_dps", json!([0.0, -500.0, 0.0]));
    imu.start(1, 1);
    imu.bench.wait(60 * MS);
    fifo_config(&mut imu, false, 4);
    imu.bench.edges("~INT1", Level::High);
    imu.bench.wait(35 * MS);
    assert_eq!(imu.bench.edges("~INT1", Level::High), 0);
    imu.bench.wait(10 * MS);
    assert_eq!(imu.bench.edges("~INT1", Level::High), 1, "with the fourth packet");
    assert_eq!(imu.read(0x19, 1)[0], 0x02);
    assert_eq!(imu.read(0x12, 2), [4, 0]);
    let first = imu.read(0x14, 16);
    let second = imu.read(0x14, 16);
    assert_eq!(first[0], 0x68, "accel, gyro and time stamp");
    let word = |frame: &[u8], at: usize| f64::from(le16(&frame[at..]) as i16);
    assert_eq!([word(&second, 1), word(&second, 5)], [512.0, 2048.0]);
    near(word(&second, 9) / 16.4, -500.0, 0.6);
    assert_eq!(second[13], 0, "25 C");
    assert_eq!(le16(&second[14..]).wrapping_sub(le16(&first[14..])), 10_000, "microseconds");
    assert_eq!(imu.read(0x12, 2), [2, 0]);
    // high resolution: 131.1 LSB/dps and 16384 LSB/g whatever the range
    fifo_config(&mut imu, true, 0);
    imu.bench.wait(15 * MS);
    let frame = imu.read(0x14, 20);
    assert_eq!(frame[0] & 0xF8, 0x78);
    let fine = |at: usize, low: u8| (i32::from(le16(&frame[at..]) as i16) << 4) | i32::from(low);
    assert_eq!(fine(1, frame[17] >> 4), 4096);
    near(f64::from(fine(9, frame[18] & 15)) / 131.1, -500.0, 0.2);
    // empty
    imu.write(0x20, &[0xA8]);
    assert_eq!(imu.read(0x20, 1), [0x28], "the flush bit clears itself");
    assert_eq!(imu.read(0x14, 2), [0x7F, 0x7F]);
}

/// 17.23: latched, open drain, active low, released by reading the status.
#[test]
fn latched_data_ready_and_wake_on_motion() {
    let mut imu = Imu::new("ICM-45605", false);
    imu.begin();
    imu.write(0x18, &[0x06]);
    imu.write(0x16, &[0x04]);
    assert_eq!(imu.bench.level("~INT1"), Level::High);
    imu.start(1, 1);
    imu.bench.wait(60 * MS);
    assert_eq!(imu.bench.level("~INT1"), Level::Low);
    assert_eq!(imu.read(0x19, 1), [0x04]);
    assert_eq!(imu.bench.level("~INT1"), Level::High);

    imu.write(0x16, &[0x00, 0x0E]);
    imu.write_indirect(0xA27E, &[25, 25, 25]); // about 100 mg
    imu.write(0x23, &[0x14]);
    imu.bench.wait(50 * MS);
    assert_eq!(imu.read(0x1A, 1), [0]);
    imu.bench.give("accel_g", json!([0.0, 0.2, 1.0]));
    imu.bench.wait(20 * MS);
    assert_eq!(imu.bench.level("~INT1"), Level::Low);
    assert_eq!(imu.read(0x1A, 1), [0x04], "Y axis");
}

#[test]
fn honest_about_what_it_leaves_out() {
    let mut imu = Imu::new("ICM-45605", true);
    imu.write(0x29, &[0x08]);
    assert!(imu.bench.found("library"));
    // AD0 has a pull-up, table 10
    let mut b = i2c("ICM-45605", &[("VDD", "+3V3"), ("VDDIO", "+3V3"), ("CS", "+3V3"), ("SDO", "")]);
    assert!(b.i2c_read(0x68, 0x72, 1).is_none());
    assert_eq!(b.i2c_read(0x69, 0x72, 1).unwrap(), [0xE5]);
    b.quiet();
    assert_eq!(b.state("U1")["accel_g"], Value::from(vec![0.0, 0.0, 1.0]));
}

//! BMP280 driven like Betaflight's `barometer_bmp280.c`, with a line-by-line port of its compensation.
#![allow(clippy::unwrap_used)]
use serde_json::json;
use testbench::{Bench, MS, US, by_edges, part, resistor};

const PINS: [(&str, &str); 7] =
    [("VDD", "+3V3"), ("VDDIO", "+3V3"), ("GND", "GND"), ("CSB", "+3V3"), ("SCK", "SCK"), ("SDI", "MOSI"), ("SDO", "GND")];

fn i2c_bench(pins: &[(&str, &str)]) -> Bench {
    let parts = vec![
        part("U2", "BMP280", "BMP280", json!({}), pins),
        resistor("R1", 4.7e3, "SCK", "+3V3"),
        resistor("R2", 4.7e3, "MOSI", "+3V3"),
    ];
    let mut bench = Bench::new(parts);
    bench.drive("+3V3", 3.3);
    bench
}

/// What the driver keeps in `bmp280_cal`.
struct Calibration {
    t1: u16,
    p1: u16,
    signed: Vec<i16>, // T2, T3, then P2..P9
}

impl Calibration {
    fn parse(bytes: &[u8]) -> Self {
        let word = |i: usize| u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]);
        Self { t1: word(0), p1: word(3), signed: [1, 2, 4, 5, 6, 7, 8, 9, 10, 11].map(|i| word(i) as i16).to_vec() }
    }

    /// `bmp280Calculate`: Pa and 0.01 C from the six data bytes.
    fn calculate(&self, data: &[u8]) -> (i32, i32) {
        let raw = |d: &[u8]| i32::from(d[0]) << 12 | i32::from(d[1]) << 4 | i32::from(d[2]) >> 4;
        let (up, ut) = (raw(&data[..3]), raw(&data[3..]));
        let t1 = i32::from(self.t1);
        let var1 = (((ut >> 3) - (t1 << 1)) * i32::from(self.signed[0])) >> 11;
        let var2 = (((((ut >> 4) - t1) * ((ut >> 4) - t1)) >> 12) * i32::from(self.signed[1])) >> 14;
        let t_fine = var1 + var2;
        let temperature = (t_fine * 5 + 128) >> 8;

        let p = |i: usize| i64::from(self.signed[i]); // p(2) is dig_P2
        let mut var1 = i64::from(t_fine) - 128_000;
        let mut var2 = var1 * var1 * p(6);
        var2 += (var1 * p(5)) << 17;
        var2 += p(4) << 35;
        var1 = ((var1 * var1 * p(3)) >> 8) + ((var1 * p(2)) << 12);
        var1 = (((1_i64 << 47) + var1) * i64::from(self.p1)) >> 33;
        let mut pressure = 1_048_576 - i64::from(up);
        pressure = (((pressure << 31) - var2) * 3125) / var1;
        var1 = (p(9) * (pressure >> 13) * (pressure >> 13)) >> 25;
        var2 = (p(8) * pressure) >> 19;
        pressure = ((pressure + var1 + var2) >> 8) + (p(7) << 4);
        ((pressure / 256) as i32, temperature)
    }
}

const FORCED: u8 = 4 << 2 | 1 << 5 | 1; // pressure x8, temperature x1

#[test]
fn betaflight_measures_what_was_set() {
    let mut b = i2c_bench(&PINS);
    b.wait(20 * MS);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), Some(vec![0x58]));
    let calibration = Calibration::parse(&b.i2c_read(0x76, 0x88, 24).unwrap());
    for (pascal, celsius) in [(101_325, 25.0), (95_000, 3.5), (70_123, -12.25), (30_500, 60.0), (108_000, 41.17)] {
        b.fabric.set("U2", "pressure_pa", &json!(pascal)).unwrap();
        b.fabric.set("U2", "temperature_c", &json!(celsius)).unwrap();
        assert!(b.i2c_write(0x76, &[0xF4, FORCED]));
        b.wait(23 * MS); // up_delay
        let (pressure, temperature) = calibration.calculate(&b.i2c_read(0x76, 0xF7, 6).unwrap());
        assert!((pressure - pascal).abs() <= 1, "{pascal} Pa read as {pressure}");
        assert!((f64::from(temperature) / 100.0 - celsius).abs() <= 0.011, "{celsius} C read as {temperature}");
    }
    // pressureToAltitude in Betaflight: (1 - (p / 101325)^0.190295) * 44330 m
    b.fabric.set("U2", "altitude_m", &json!(120.0)).unwrap();
    b.i2c_write(0x76, &[0xF4, FORCED]);
    b.wait(23 * MS);
    let (pressure, _) = calibration.calculate(&b.i2c_read(0x76, 0xF7, 6).unwrap());
    let altitude = (1.0 - (f64::from(pressure) / 101_325.0).powf(0.190_295)) * 44_330.0;
    assert!((altitude - 120.0).abs() < 0.2, "{altitude}");
}

#[test]
fn forced_measurement_timing_and_status() {
    let mut b = i2c_bench(&PINS);
    b.wait(20 * MS);
    let before = b.i2c_read(0x76, 0xF7, 6).unwrap();
    assert_eq!(before, [0x80, 0, 0, 0x80, 0, 0]);
    b.i2c_write(0x76, &[0xF4, FORCED]);
    b.wait(MS);
    assert_eq!(b.i2c_read(0x76, 0xF3, 1), Some(vec![0x08]));
    b.wait(17 * MS);
    assert_eq!(b.i2c_read(0x76, 0xF7, 6).unwrap(), before, "19.5 ms are not over");
    b.wait(2 * MS);
    assert_eq!(b.i2c_read(0x76, 0xF3, 2), Some(vec![0x00, FORCED & !3]), "done and asleep");
    assert_ne!(b.i2c_read(0x76, 0xF7, 6).unwrap(), before);
    assert_eq!(b.fabric.next_event(), None);
}

#[test]
fn normal_mode_with_filter() {
    let mut b = i2c_bench(&PINS);
    b.wait(20 * MS);
    let calibration = Calibration::parse(&b.i2c_read(0x76, 0x88, 24).unwrap());
    b.i2c_write(0x76, &[0xF5, 2 << 2, 0xF4, 5 << 2 | 2 << 5 | 3]); // filter 4, standby 0.5 ms, x16 / x2
    b.wait(45 * MS);
    let read = |b: &mut Bench| calibration.calculate(&b.i2c_read(0x76, 0xF7, 6).unwrap()).0;
    assert_eq!(read(&mut b), 101_325);
    b.fabric.set("U2", "pressure_pa", &json!(100_325)).unwrap();
    let mut steps = vec![];
    for _ in 0..12 {
        b.wait(38 * MS); // one cycle: 37.5 ms and 0.5 ms standby
        steps.push(read(&mut b));
    }
    assert!((steps[0] - 101_075).abs() < 5, "a quarter of the step per sample: {steps:?}");
    assert!(steps[5] > 100_400 && steps[11] < 100_360, "{steps:?}");
    b.i2c_write(0x76, &[0xF5, 0]);
    assert!(b.found("signal"));
}

#[test]
fn soft_reset() {
    let mut b = i2c_bench(&PINS);
    b.wait(20 * MS);
    b.i2c_write(0x76, &[0xF4, 0x3C]);
    b.i2c_write(0x76, &[0xE0, 0x55]);
    assert_eq!(b.i2c_read(0x76, 0xF4, 1), Some(vec![0x3C]), "only B6h resets");
    b.i2c_write(0x76, &[0xE0, 0xB6]);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), None);
    b.wait(2 * MS);
    assert_eq!(b.i2c_read(0x76, 0xF4, 1), Some(vec![0]));
}

#[test]
fn address_pin() {
    let mut pins = PINS;
    pins[6].1 = "+3V3";
    let mut b = i2c_bench(&pins);
    b.wait(20 * MS);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), None);
    assert_eq!(b.i2c_read(0x77, 0xD0, 1), Some(vec![0x58]));
    pins[6].1 = "";
    let mut b = i2c_bench(&pins);
    b.wait(20 * MS);
    assert_eq!((b.i2c_read(0x76, 0xD0, 1), b.i2c_read(0x77, 0xD0, 1)), (None, None));
    assert!(b.found("level"));
}

#[test]
fn csb_chooses_the_interface() {
    // left open: the internal pull-up keeps I2C alive
    let mut pins = PINS;
    pins[3].1 = "";
    let mut b = i2c_bench(&pins);
    b.wait(20 * MS);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), Some(vec![0x58]));
    // grounded: locked to SPI
    pins[3].1 = "GND";
    let mut b = i2c_bench(&pins);
    b.wait(20 * MS);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), None);
    assert!(b.found("silent"));
}

#[test]
fn spi_mode() {
    let mut pins = PINS;
    (pins[3].1, pins[6].1) = ("CS", "MISO");
    let mut b = i2c_bench(&pins);
    b.wait(20 * MS);
    assert_eq!(b.read_reg(0xD0), 0x58);
    let calibration = Calibration::parse(&b.transfer(&[0x88; 25])[1..]);
    b.write_reg(0x74, FORCED); // 0xF4 without bit 7
    b.wait(23 * MS);
    let data = b.transfer(&[0xF7, 0, 0, 0, 0, 0, 0]);
    assert_eq!(calibration.calculate(&data[1..]), (101_325, 2500));
    b.drive("MISO", 0.0);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), None, "I2C stays off once CSB was low");
}

#[test]
fn wiring_faults_silence_it() {
    let mut b = i2c_bench(&PINS);
    b.drive("+3V3", 0.0);
    b.wait(20 * MS);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), None);
    let mut pins = PINS;
    (pins[4].1, pins[5].1) = ("MOSI", "SCK");
    let mut b = i2c_bench(&pins);
    b.wait(20 * MS);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), None, "SCL and SDA swapped");
    b.wait(US);
}

/// Table 2: up to 2 ms until the first communication.
#[test]
fn it_needs_two_milliseconds_to_start() {
    let mut b = i2c_bench(&PINS);
    b.wait(1500 * US);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), None);
    assert!(b.found("silent"));
    let mut b = i2c_bench(&PINS);
    b.wait(2 * MS);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), Some(vec![0x58]));
    assert!(b.fabric.findings().is_empty(), "{:?}", b.fabric.findings());
}

/// Table 3: at most 0.3 V above VDDIO. 1.8 V sensor on a bus pulled up to 3.3 V.
#[test]
fn a_3v3_bus_on_1v8_io_is_reported() {
    let mut pins = PINS;
    (pins[1].1, pins[3].1) = ("+1V8", "+1V8");
    let mut b = i2c_bench(&pins);
    b.drive("+1V8", 1.8);
    b.wait(25 * MS);
    assert!(b.found("limits"), "{:?}", b.fabric.findings());
    b.drive("SCK", 3.3);
    assert!(b.found("limits"));
}

/// Asked too early at first, and later locked to SPI.
#[test]
fn one_silence_does_not_hide_the_other() {
    if by_edges() {
        return; // with the select low it takes the edges for SPI and says nothing
    }
    let mut pins = PINS;
    pins[3].1 = "CS";
    let mut b = i2c_bench(&pins);
    b.wait(1500 * US);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), None);
    b.wait(20 * MS);
    b.drive("CS", 0.0);
    assert_eq!(b.i2c_read(0x76, 0xD0, 1), None);
    let about: Vec<_> = b.fabric.findings().iter().take(2).map(|finding| finding.brief()).collect();
    assert_eq!(about, ["silent U2 start-up", "silent U2 CSB"]);
}

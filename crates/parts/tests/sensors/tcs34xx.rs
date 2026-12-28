//! The transactions of `Adafruit_TCS34725.cpp` and of an ordinary TCS3400 sketch.
use crate::chips_support::{Bench, MS};
use crate::support::{i2c, le16, near};
use board::Level;
use serde_json::json;

const PINS: [(&str, &str); 2] = [("VDD", "+3V3"), ("INT", "~INT")];

/// Clear, red, green, blue, each read as a word of its own.
fn counts(b: &mut Bench, address: u8, first: u8) -> [f64; 4] {
    [0, 2, 4, 6].map(|at| f64::from(le16(&b.i2c_read(address, first + at, 2).unwrap())))
}

/// `begin`, `enable` and `getRawData` with 24 ms and 16x.
#[test]
fn adafruit_tcs34725() {
    let mut b = i2c("TCS34725", &PINS);
    assert_eq!(b.i2c_read(0x29, 0x80 | 0x12, 1).unwrap(), [0x44]);
    let write = |b: &mut Bench, register: u8, value: u8| assert!(b.i2c_write(0x29, &[0x80 | register, value]));
    write(&mut b, 0x01, 0xF6);
    write(&mut b, 0x0F, 0x02);
    write(&mut b, 0x00, 0x01);
    b.wait(3 * MS);
    write(&mut b, 0x00, 0x03);
    b.wait(20 * MS);
    assert_eq!(b.i2c_read(0x29, 0x93, 1).unwrap(), [0x00], "not valid yet");
    assert_eq!(counts(&mut b, 0x29, 0x94), [0.0; 4]);
    b.wait(5 * MS);
    b.give("light_lux", 500.0);
    b.wait(30 * MS);
    assert_eq!(b.i2c_read(0x29, 0x93, 1).unwrap()[0] & 1, 1);
    let [_, red, green, blue] = counts(&mut b, 0x29, 0x94);
    // calculateLux: Adafruit's formula is good to some ten percent
    near(-0.32466 * red + 1.57837 * green - 0.73191 * blue, 500.0, 150.0);
    // the block protocol gives the same
    let block = b.i2c_read(0x29, 0xA0 | 0x14, 8).unwrap();
    assert_eq!([2, 4, 6].map(|at| f64::from(le16(&block[at..]))), [red, green, blue]);
    b.quiet();
}

/// "Optical characteristics": counts per uW/cm2 with a single LED, 24 ms, 16x.
#[test]
fn one_colour_gives_the_counts_of_the_table() {
    let mut b = i2c("TCS34725", &PINS);
    for (register, value) in [(0x81, 0xF6), (0x8F, 0x02), (0x80, 0x01), (0x80, 0x03)] {
        b.i2c_write(0x29, &[register, value]);
    }
    // 100 uW/cm2 of green light are 541.7 lx
    b.give("light_lux", 541.7);
    b.give("light_color", json!([0, 1, 0]));
    b.wait(60 * MS);
    let [clear, red, green, blue] = counts(&mut b, 0x29, 0x94);
    near(clear, 1660.0, 1.0);
    assert!(
        (0.04..0.25).contains(&(red / clear)) && (0.6..0.85).contains(&(green / clear)) && (0.1..0.45).contains(&(blue / clear))
    );
    // 60x saturates at 1024 counts per step
    b.give("light_lux", 5417.0);
    b.i2c_write(0x29, &[0x8F, 0x03]);
    b.wait(60 * MS);
    assert_eq!(counts(&mut b, 0x29, 0x94)[0], 10240.0);
}

/// `setInterrupt`, `setIntLimits`, `clearInterrupt`, with a persistence of two.
#[test]
fn interrupt_and_persistence() {
    let mut b = i2c("TCS34725", &PINS);
    b.give("light_lux", 100.0);
    for (register, value) in [(0x81, 0xF6), (0x8F, 0x02), (0x8C, 0x02), (0x86, 0xE8), (0x87, 0x03), (0x80, 0x13)] {
        b.i2c_write(0x29, &[register, value]);
    }
    b.wait(100 * MS);
    assert_eq!(b.level("~INT"), Level::High);
    b.give("light_lux", 1000.0);
    b.wait(30 * MS);
    assert_eq!(b.level("~INT"), Level::High, "one value out of range is not enough");
    b.wait(30 * MS);
    assert_eq!(b.level("~INT"), Level::Low);
    b.give("light_lux", 100.0);
    b.wait(100 * MS);
    assert_eq!(b.level("~INT"), Level::Low, "stays until it is cleared");
    assert_eq!(b.i2c_read(0x29, 0x93, 1).unwrap(), [0x11]);
    assert!(b.i2c_write(0x29, &[0xE6]));
    assert_eq!(b.level("~INT"), Level::High);
    b.give("light_lux", 1000.0);
    b.i2c_write(0x29, &[0x80, 0x03]);
    b.wait(100 * MS);
    assert_eq!((b.level("~INT"), b.i2c_read(0x29, 0x93, 1).unwrap()), (Level::High, vec![0x11]), "the flag without the pin");
}

/// TCS3400, figures 27 and 33: saturation as a second source, and sleep after an interrupt.
#[test]
fn saturation_and_sleep_after_interrupt() {
    let mut b = i2c("TCS34001FNM", &PINS);
    b.give("light_lux", 100_000.0);
    for (register, value) in [(0x8F, 0x03), (0x90, 0x20), (0x80, 0x43)] {
        b.i2c_write(0x39, &[register, value]);
    }
    b.wait(20 * MS);
    assert_eq!(b.level("~INT"), Level::Low);
    let status = b.i2c_read(0x39, 0x93, 1).unwrap()[0];
    assert_eq!(status & 0x81, 0x81);
    b.give("light_lux", 10.0);
    b.wait(50 * MS);
    assert_eq!(counts(&mut b, 0x39, 0x94)[0], 1024.0, "asleep since the interrupt");
    b.i2c_write(0x39, &[0xE7, 0x00]);
    assert_eq!(b.level("~INT"), Level::High);
    b.wait(20 * MS);
    assert!(counts(&mut b, 0x39, 0x94)[0] < 200.0);
    b.i2c_write(0x39, &[0xE4, 0x00]);
    b.i2c_write(0x39, &[0x80, 0x13]);
    assert_eq!(b.level("~INT"), Level::Low, "forced");
}

/// What the TCS3400 sketches do: address with the top bit, no command byte, 27.8 ms, 16x.
#[test]
fn tcs3400_and_its_infrared_channel() {
    let mut b = i2c("TCS34001FNM", &PINS);
    assert_eq!(b.i2c_read(0x39, 0x92, 1).unwrap(), [0x90]);
    b.i2c_write(0x39, &[0x80, 0x01]);
    b.wait(10 * MS);
    for (register, value) in [(0x81, 0xF6), (0x8F, 0x02), (0x80, 0x03)] {
        assert!(b.i2c_write(0x39, &[register, value]));
    }
    b.give("light_color", json!([1, 0, 0]));
    b.give("light_lux", 301.3); // 100 uW/cm2 at 615 nm
    b.give("ir_uw_cm2", 50.0);
    b.wait(65 * MS);
    let [clear, red, green, blue] = counts(&mut b, 0x39, 0x94);
    near(clear, 1700.0, 1.0); // figure 8
    assert!(red > green && red > blue);
    b.i2c_write(0x39, &[0xC0, 0x80]);
    b.wait(35 * MS);
    near(counts(&mut b, 0x39, 0x94)[0], 665.0, 1.0); // figure 9
    assert!(!b.i2c_write(0x29, &[0x80]));
    b.quiet();
}

#[test]
fn tcs3400_variants() {
    for (number, address, id) in [("TCS34003FNM", 0x39, 0x93), ("TCS34005FNM", 0x29, 0x90), ("TCS34007FN", 0x29, 0x93)] {
        assert_eq!(i2c(number, &PINS).i2c_read(address, 0x92, 1).unwrap(), [id], "{number}");
    }
}

fn found(b: &Bench) -> Vec<&'static str> {
    b.fabric.findings().iter().map(|finding| finding.code).collect()
}

/// Figure 21: 1024 counts per step.
#[test]
fn a_reading_at_the_end_of_the_range() {
    let mut b = i2c("TCS34001FNM", &PINS);
    for (register, value) in [(0x81, 0xF6), (0x8F, 0x02), (0x80, 0x01), (0x80, 0x03)] {
        b.i2c_write(0x39, &[register, value]);
    }
    b.give("light_lux", 1200.0);
    b.wait(70 * MS);
    counts(&mut b, 0x39, 0x94);
    b.quiet();
    b.give("light_lux", 20_000.0); // a cloudy day
    b.wait(70 * MS);
    assert_eq!(counts(&mut b, 0x39, 0x94)[0], 10_240.0);
    assert_eq!(found(&b), ["sensor-out-of-range"]);
}

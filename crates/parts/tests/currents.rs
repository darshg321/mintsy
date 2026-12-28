//! What an ammeter in the supply of a sensor shows, against the typical figures of its datasheet.
#![allow(clippy::unwrap_used)]
use testbench::{Bench, MS, i2c};

const PINS: [(&str, &str); 1] = [("VDD", "+3V3")];

/// Microamperes into the supply pin.
fn supply(b: &Bench) -> f64 {
    let reading = b.fabric.measure("U1").unwrap();
    reading.pins.iter().filter(|pin| pin.net.as_deref() == Some("+3V3")).map(|pin| pin.amps * 1e6).sum()
}
#[track_caller]
fn takes(b: &Bench, microamperes: f64) {
    let is = supply(b);
    assert!((is - microamperes).abs() < 0.02 * microamperes, "{is} uA instead of {microamperes} uA");
}

#[test]
fn sht41() {
    let mut b = i2c("SHT41-AD1B-R2", &PINS);
    takes(&b, 0.08);
    b.i2c_write(0x44, &[0xFD]);
    takes(&b, 320.0);
    b.wait(10 * MS);
    takes(&b, 0.08);
    // the heater at 200 mW for a second, then at 20 mW
    b.i2c_write(0x44, &[0x39]);
    takes(&b, 60_000.0);
    b.wait(1100 * MS);
    b.i2c_write(0x44, &[0x1E]);
    takes(&b, 6000.0);
}

#[test]
fn sgp40() {
    let mut b = i2c("SGP40-D-R4", &[("VDD", "+3V3"), ("VDDH", "+3V3")]);
    takes(&b, 34.0);
    // measure raw signal at 50 %RH and 25 degrees; the hot plate stays on until it is told otherwise
    b.i2c_write(0x59, &[0x26, 0x0F, 0x80, 0x00, 0xA2, 0x66, 0x66, 0x93]);
    b.wait(500 * MS);
    takes(&b, 2600.0);
    b.i2c_write(0x59, &[0x36, 0x15]);
    b.wait(MS);
    takes(&b, 34.0);
}

#[test]
fn tcs3400() {
    let mut b = i2c("TCS34001FNM", &PINS);
    takes(&b, 1.0);
    b.i2c_write(0x39, &[0x80, 0x01]);
    takes(&b, 60.0);
    b.i2c_write(0x39, &[0x80, 0x03]);
    takes(&b, 235.0);
}

#[test]
fn qmc6309() {
    let mut b = i2c("QMC6309", &PINS);
    takes(&b, 1.8);
    b.i2c_write(0x7C, &[0x0B, 0x10]); // 10 Hz
    b.i2c_write(0x7C, &[0x0A, 0x01]); // normal mode, eight readings each: "high power" in table 2 (page 5), 30/100 uA at 10 Hz
    takes(&b, 100.0 + 1.8);
    b.i2c_write(0x7C, &[0x0A, 0x19]); // one reading each: "low power"
    takes(&b, 30.0 + 1.8);
}

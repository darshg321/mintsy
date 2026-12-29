//! The transactions of `Adafruit_SGP40.cpp` and of Sensirion's `arduino-i2c-sgp41`.
#![allow(clippy::unwrap_used)]
use serde_json::json;
use testbench::{Bench, MS, US, be16, i2c, near};

/// Checksum as the drivers compute it.
fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0xFF_u8;
    for byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x31 } else { crc << 1 };
        }
    }
    crc
}
fn words(bytes: &[u8]) -> Vec<u16> {
    for word in bytes.chunks(3) {
        assert_eq!(crc8(&word[..2]), word[2], "{bytes:02X?}");
    }
    bytes.chunks(3).map(be16).collect()
}

const PINS: [(&str, &str); 2] = [("VDD", "+3V3"), ("VDDH", "+3V3")];

/// `readWordFromCommand`
fn command(b: &mut Bench, command: &[u8], delay_ms: u64, count: usize) -> Option<Vec<u16>> {
    if !b.i2c_write(0x59, command) {
        return None;
    }
    b.wait(delay_ms * MS);
    Some(words(&b.i2c_receive(0x59, 3 * count)?))
}

/// `measureRaw`: the parameters are computed as in the driver.
fn with_air(code: [u8; 2], celsius: f64, percent: f64) -> Vec<u8> {
    let rh = ((percent * 65535.0) / 100.0 + 0.5) as u16;
    let t = (((celsius + 45.0) * 65535.0) / 175.0) as u16;
    let mut bytes = code.to_vec();
    for word in [rh, t] {
        bytes.extend(word.to_be_bytes());
        bytes.push(crc8(&word.to_be_bytes()));
    }
    bytes
}
/// Table 9: no humidity compensation.
const PLAIN: [u8; 8] = [0x26, 0x0F, 0x80, 0x00, 0xA2, 0x66, 0x66, 0x93];

#[test]
fn begin_of_the_adafruit_library() {
    let mut b = i2c("SGP40-D-R4", &PINS);
    let serial = command(&mut b, &[0x36, 0x82], 10, 3).unwrap();
    assert_ne!(serial, [0; 3]);
    assert_eq!(command(&mut b, &[0x20, 0x2F], 10, 1).unwrap()[0] & 0x1FF, 0x20, "ESPHome takes this for an SGP40");
    assert_eq!(command(&mut b, &[0x28, 0x0E], 500, 1).unwrap(), [0xD400]);
    b.quiet();
}

/// Table 1: -870 ticks (-710 to -1030) from 5 to 10 ppm of ethanol.
#[test]
fn raw_signal_follows_the_gas() {
    let mut b = i2c("SGP40-D-R4", &PINS);
    let mut raw = |ppb: f64| {
        b.give("voc_ppb", ppb);
        f64::from(command(&mut b, &PLAIN, 30, 1).unwrap()[0])
    };
    let (background, five, ten) = (raw(500.0), raw(5_000.0), raw(10_000.0));
    near(ten - five, -870.0, 20.0);
    assert!(raw(0.0) > background && background > five);
    assert!((20_000.0..52_767.0).contains(&background), "what Sensirion's algorithm accepts");
}

/// 3.1: with the true humidity as parameter the reading no longer depends on it.
#[test]
fn humidity_compensation() {
    let mut b = i2c("SGP40-D-R4", &PINS);
    let dry = command(&mut b, &PLAIN, 30, 1).unwrap()[0];
    b.give("temperature_c", 30.0);
    b.give("humidity_rh", 80.0);
    let uncompensated = command(&mut b, &PLAIN, 30, 1).unwrap()[0];
    assert!(uncompensated < dry - 100, "{uncompensated} against {dry}");
    let compensated = command(&mut b, &with_air([0x26, 0x0F], 30.0, 80.0), 30, 1).unwrap()[0];
    near(f64::from(compensated), f64::from(dry), 2.0);
}

#[test]
fn deaf_while_measuring_and_silent_without_a_measurement() {
    let mut b = i2c("SGP40-D-R4", &PINS);
    assert!(b.i2c_receive(0x59, 3).is_none());
    assert!(b.i2c_write(0x59, &PLAIN));
    b.wait(24 * MS);
    assert!(b.i2c_receive(0x59, 3).is_none(), "table 8: 25 ms");
    assert!(!b.i2c_write(0x59, &PLAIN), "4.5: no communication");
    b.wait(2 * MS);
    let bytes = b.i2c_receive(0x59, 5).unwrap();
    assert_eq!(bytes[3..], [0xFF, 0xFF], "4.5: high bits after the end");
    assert!(b.i2c_receive(0x59, 3).is_none(), "4.5: not more than once");
}

#[test]
fn heater_and_mistakes() {
    let mut b = i2c("SGP40-D-R4", &PINS);
    assert_eq!(b.state("U1")["heater"], json!("off"));
    command(&mut b, &PLAIN, 30, 1).unwrap();
    assert_eq!(b.state("U1")["heater"], json!("measuring"));
    assert!(b.i2c_write(0x59, &[0x36, 0x15]));
    b.wait(MS);
    assert_eq!(b.state("U1")["heater"], json!("off"));
    b.quiet();

    let mut wrong = PLAIN;
    wrong[4] ^= 1;
    assert!(!b.i2c_write(0x59, &wrong));
    assert!(b.found("signal"));
    b.wait(30 * MS);
    assert!(b.i2c_receive(0x59, 3).is_none(), "it did not measure");
    assert!(!b.i2c_write(0x59, &[0x26, 0x19]), "a command of the SGP41");

    command(&mut b, &PLAIN, 30, 1).unwrap();
    assert!(b.i2c_write(0x00, &[0x06]), "table 17: general call");
    assert_eq!(b.state("U1")["heater"], json!("off"));
    b.wait(300 * US);
    assert!(!b.i2c_write(0x59, &PLAIN), "table 3: 0.4 ms");
}

#[test]
fn sgp41_measures_two_gases() {
    let mut b = i2c("SGP41-D-R4", &PINS);
    let plain = |code: u8| [0x26, code, 0x80, 0x00, 0xA2, 0x66, 0x66, 0x93];
    assert_eq!(command(&mut b, &plain(0x12), 50, 1).unwrap().len(), 1);
    assert_eq!(b.state("U1")["heater"], json!("conditioning"));
    let mut raw = |ppb: f64| {
        b.give("nox_ppb", ppb);
        command(&mut b, &plain(0x19), 50, 2).unwrap()
    };
    let (low, high) = (raw(150.0), raw(300.0));
    assert_eq!(low[0], high[0]);
    near(f64::from(high[1]) - f64::from(low[1]), 1480.0, 530.0); // table 1: +950 to +2010
    b.wait(50 * MS);
    assert_eq!(command(&mut b, &[0x28, 0x0E], 320, 1).unwrap()[0] & 0xFF03, 0xD400);
    assert!(command(&mut b, &PLAIN, 30, 1).is_none(), "a command of the SGP40");

    // 3.1: more than 10 s of conditioning damage it
    assert!(b.i2c_write(0x59, &[0x36, 0x15]));
    b.wait(MS);
    for _ in 0..12 {
        command(&mut b, &plain(0x12), 1000, 1).unwrap();
    }
    assert!(b.found("limits"));
}

fn found(b: &Bench) -> Vec<&'static str> {
    b.fabric.findings().iter().map(|finding| finding.kind.name()).collect()
}

/// Table 8: 25 ms typically, 30 ms at most. Asking until it answers is fine at any time.
#[test]
fn a_program_that_does_not_wait_long_enough() {
    let mut b = i2c("SGP40-D-R4", &PINS);
    assert!(command(&mut b, &PLAIN, 30, 1).is_some());
    assert!(b.i2c_write(0x59, &PLAIN));
    let polls = (0..100).take_while(|_| {
        b.wait(MS);
        b.i2c_receive(0x59, 3).is_none()
    });
    assert!((23..27).contains(&polls.count()));
    b.quiet();
    assert!(command(&mut b, &PLAIN, 26, 1).is_some());
    assert_eq!(found(&b), ["silent"]);
    assert_eq!(b.fabric.findings()[0].evidence[1].shows, "30 ms");

    let mut b = i2c("SGP40-D-R4", &PINS);
    assert!(command(&mut b, &PLAIN, 10, 1).is_none());
    b.wait(100 * MS);
    b.quiet();
    assert!(b.i2c_write(0x59, &PLAIN), "and again without the result");
    assert!(found(&b) == ["silent"] && b.fabric.findings()[0].message.contains("gives none"));
    // that it was lucky some other time is told too
    b.wait(26 * MS);
    assert!(b.i2c_receive(0x59, 3).is_some());
    assert_eq!(found(&b), ["silent"; 2]);
}

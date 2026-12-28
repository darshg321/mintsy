//! Chapter 7 of the datasheet, "application examples", with the conversion of table 2.
use crate::chips_support::{Bench, MS};
use crate::support::{i2c, i2c_off, le16, near};
use serde_json::json;

const PINS: [(&str, &str); 1] = [("VDD", "+3V3")];
const ADDRESS: u8 = 0x7C;

/// 7.5: gauss, or `None` when there is nothing new.
fn read(b: &mut Bench, lsb_per_gauss: f64) -> Option<[f64; 3]> {
    if b.i2c_read(ADDRESS, 0x09, 1).unwrap()[0] & 1 == 0 {
        return None;
    }
    let bytes = b.i2c_read(ADDRESS, 0x01, 6).unwrap();
    Some([0, 2, 4].map(|at| f64::from(le16(&bytes[at..]) as i16) / lsb_per_gauss))
}

#[test]
fn normal_mode() {
    let mut b = i2c("QMC6309", &PINS);
    assert_eq!(b.i2c_read(ADDRESS, 0x00, 1).unwrap(), [0x90]);
    // 7.6 and 7.1
    for (register, value) in [(0x0B, 0x80), (0x0B, 0x00), (0x0B, 0x40), (0x0A, 0x61)] {
        assert!(b.i2c_write(ADDRESS, &[register, value]));
    }
    assert_eq!(read(&mut b, 1000.0), None, "200 Hz: nothing after 0.3 ms");
    b.give("heading", 90.0);
    b.wait(5 * MS);
    let field = read(&mut b, 1000.0).unwrap();
    near(field[1].atan2(field[0]).to_degrees(), 90.0, 0.3); // the heading that a sketch computes
    near(field[2], -0.45, 0.001);
    assert_eq!(read(&mut b, 1000.0), None, "9.2.2: reading the status clears DRDY");
    b.quiet();
}

#[test]
fn ranges_and_overflow() {
    let mut b = i2c("QMC6309", &PINS);
    b.give("field_ut", json!([950.0, -120.0, 30.0]));
    for (code, lsb) in [(0, 1000.0), (1, 2000.0), (2, 4000.0), (3, 1000.0)] {
        b.i2c_write(ADDRESS, &[0x0A, 0x00]);
        b.i2c_write(ADDRESS, &[0x0B, 0x40 | code << 2]);
        b.i2c_write(ADDRESS, &[0x0A, 0x01]);
        b.wait(6 * MS);
        let status = b.i2c_read(ADDRESS, 0x09, 1).unwrap()[0];
        assert_eq!(status, 0x18 | 1 | if code == 2 { 2 } else { 0 }, "9.5 G are 38000 counts in the 8 G range");
        let bytes = b.i2c_read(ADDRESS, 0x01, 6).unwrap();
        near(f64::from(le16(&bytes) as i16) / lsb, if code == 2 { 32.767 / 4.0 } else { 9.5 }, 0.001);
        near(f64::from(le16(&bytes[2..]) as i16) / lsb, -1.2, 0.001);
    }
}

#[test]
fn single_mode_measures_once_and_sleeps() {
    let mut b = i2c("QMC6309", &PINS);
    b.i2c_write(ADDRESS, &[0x0A, 0x02]);
    b.wait(MS);
    assert!(read(&mut b, 1000.0).is_some());
    assert_eq!(b.i2c_read(ADDRESS, 0x0A, 1).unwrap(), [0x00]);
    b.wait(20 * MS);
    assert!(read(&mut b, 1000.0).is_none());
}

/// 7.3
#[test]
fn self_test() {
    let mut b = i2c("QMC6309", &PINS);
    for (register, value) in [(0x0A, 0x00), (0x0A, 0x03)] {
        b.i2c_write(ADDRESS, &[register, value]);
    }
    b.wait(20 * MS);
    b.i2c_write(ADDRESS, &[0x0E, 0x80]);
    b.wait(140 * MS);
    assert_eq!(b.i2c_read(ADDRESS, 0x09, 1).unwrap()[0] & 4, 0);
    b.wait(11 * MS);
    assert_eq!(b.i2c_read(ADDRESS, 0x09, 1).unwrap()[0] & 4, 4);
    for value in b.i2c_read(ADDRESS, 0x13, 3).unwrap() {
        assert!((-50..=-1).contains(&(value as i8)));
    }
    assert_eq!(b.i2c_read(ADDRESS, 0x0E, 1).unwrap(), [0], "clears itself");
    assert_eq!(b.state("U1")["mode"], json!("suspend"));
}

#[test]
fn mistakes() {
    let mut b = i2c("QMC6309", &PINS);
    b.i2c_write(ADDRESS, &[0x0B, 0x80]);
    b.i2c_write(ADDRESS, &[0x0A, 0x01]);
    b.wait(50 * MS);
    assert!(b.found("compass-held-in-reset") && read(&mut b, 1000.0).is_none());
    b.i2c_write(ADDRESS, &[0x0B, 0x00]);
    b.i2c_write(ADDRESS, &[0x0A, 0x01]);
    assert!(!b.found("compass-mode-switch"));
    b.i2c_write(ADDRESS, &[0x0A, 0x03]);
    assert!(b.found("compass-mode-switch"));

    let mut b = i2c_off("QMC6309", &PINS);
    b.drive("+3V3", 3.3);
    b.wait(2 * MS);
    assert!(b.i2c_read(ADDRESS, 0x00, 1).is_none(), "table 7: 3 ms after power-up");
}

/// 8 G with a magnet close by: the reading stops at 32000 counts.
#[test]
fn a_field_beyond_the_range() {
    let mut b = i2c("QMC6309", &[("VDD", "+3V3")]);
    for (register, value) in [(0x0B, 0x48), (0x0A, 0x61)] {
        assert!(b.i2c_write(0x7C, &[register, value]));
    }
    b.wait(20 * MS);
    b.i2c_read(0x7C, 0x01, 6).unwrap();
    b.quiet();
    b.give("field_ut", json!([900.0, 0.0, 0.0]));
    b.wait(20 * MS);
    b.i2c_read(0x7C, 0x01, 6).unwrap();
    assert_eq!(b.fabric.findings()[0].code, "sensor-out-of-range");
}

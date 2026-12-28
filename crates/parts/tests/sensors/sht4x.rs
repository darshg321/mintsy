//! The transactions of `Adafruit_SHT4x.cpp` and of Sensirion's `arduino-i2c-sht4x`.
use crate::chips_support::{Bench, MS, US};
use crate::support::{be16, i2c, i2c_off, near};
use serde_json::json;

/// Checksum as the drivers compute it.
pub fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0xFF_u8;
    for byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x31 } else { crc << 1 };
        }
    }
    crc
}

/// Words of an answer, each with a good checksum.
#[track_caller]
pub fn words(bytes: &[u8]) -> Vec<u16> {
    for word in bytes.chunks(3) {
        assert_eq!(crc8(&word[..2]), word[2], "{bytes:02X?}");
    }
    bytes.chunks(3).map(be16).collect()
}

/// `getEvent`: degrees and percent.
fn measure(b: &mut Bench, address: u8, command: u8, delay_ms: u64) -> Option<(f64, f64)> {
    assert!(b.i2c_write(address, &[command]));
    b.wait(delay_ms * MS);
    let words = words(&b.i2c_receive(address, 6)?);
    let share = |word: u16| f64::from(word) / 65535.0;
    Some((-45.0 + 175.0 * share(words[0]), (-6.0 + 125.0 * share(words[1])).clamp(0.0, 100.0)))
}

#[test]
fn reads_what_was_set() {
    let mut b = i2c("SHT41-AD1B-R2", &[("VDD", "+3V3")]);
    for (celsius, percent) in [(21.5, 43.0), (-40.0, 0.0), (125.0, 100.0), (25.0, 50.0)] {
        b.give("temperature_c", celsius);
        b.give("humidity_rh", percent);
        for (command, delay) in [(0xFD, 10), (0xF6, 5), (0xE0, 2)] {
            let (t, rh) = measure(&mut b, 0x44, command, delay).unwrap();
            near(t, celsius, 0.0014); // half a step
            near(rh, percent, 0.001);
        }
    }
    b.quiet();
}

#[test]
fn no_answer_before_the_measurement_is_done_nor_twice() {
    let mut b = i2c("SHT45-AD1B-R2", &[("VDD", "+3V3")]);
    assert!(b.i2c_receive(0x44, 6).is_none(), "nothing measured yet");
    assert!(b.i2c_write(0x44, &[0xFD]));
    b.wait(6 * MS);
    assert!(b.i2c_receive(0x44, 6).is_none(), "table 5: 6.9 ms");
    assert!(!b.i2c_write(0x44, &[0xFD]), "busy");
    b.wait(MS);
    let bytes = b.i2c_receive(0x44, 8).unwrap();
    words(&bytes[..6]);
    assert_eq!(bytes[6..], [0xFF, 0xFF]);
    assert!(b.i2c_receive(0x44, 6).is_none(), "4.1: deleted after it was read");
}

#[test]
fn serial_number_and_resets() {
    let mut b = i2c("SHT40-AD1B-R2", &[("VDD", "+3V3")]);
    assert!(b.i2c_write(0x44, &[0x89]));
    b.wait(10 * MS);
    let serial = words(&b.i2c_receive(0x44, 6).unwrap());
    assert!(b.i2c_write(0x44, &[0x89]));
    assert_eq!(words(&b.i2c_receive(0x44, 6).unwrap()), serial, "always the same");
    for reset in [(0x44, 0x94), (0x00, 0x06)] {
        assert!(b.i2c_write(0x44, &[0x39]), "heat for a second");
        assert!(b.i2c_write(reset.0, &[reset.1]), "4.8: aborts any command");
        b.wait(MS);
        near(measure(&mut b, 0x44, 0xFD, 10).unwrap().0, 25.0, 0.01);
    }
    assert!(!b.i2c_write(0x44, &[0x12]), "no such command");
}

#[test]
fn heater_warms_the_chip_and_dries_it() {
    let mut b = i2c("SHT40-AD1B-R2", &[("VDD", "+3V3")]);
    let (t, rh) = measure(&mut b, 0x44, 0x39, 1100).unwrap();
    // table 10: 357 K/W with 200 mW
    near(t, 25.0 + 71.4, 0.01);
    // the water in the air stays: 50 % of 31.7 hPa are 1.8 % of 890 hPa at 96.4 C (steam table)
    near(rh, 1.8, 0.1);
    let (t, _) = measure(&mut b, 0x44, 0x24, 110).unwrap();
    near(t, 25.0 + 0.11 * 357.0, 0.01);
    assert!(b.i2c_write(0x44, &[0x32]));
    b.wait(100 * MS);
    assert!(b.i2c_receive(0x44, 6).is_none(), "the pulse and the measurement take 107 ms");
}

#[test]
fn variants_have_their_own_address_and_supply() {
    for (number, address) in
        [("SHT40-BD1B-R2", 0x45), ("SHT40-CD1B-R3", 0x46), ("SHT41I-AD1B-R2", 0x44), ("SHT40I-BD1B-R3", 0x45)]
    {
        let mut b = i2c(number, &[("VDD", "+3V3")]);
        for other in 0x44..=0x46 {
            assert_eq!(b.i2c_write(other, &[0xFD]), other == address, "{number} at {other:#x}");
        }
    }
    // the industrial one takes 5 V, and there its heater has full power
    for (number, volts, rise) in [("SHT41I-AD1B-R2", 5.0, 71.4), ("SHT41I-AD1B-R2", 3.3, 3.57)] {
        let mut b = i2c_off(number, &[("VDD", "+3V3")]);
        b.drive("+3V3", volts);
        b.wait(MS);
        near(measure(&mut b, 0x44, 0x39, 1100).unwrap().0, 25.0 + rise, 0.01);
        assert!(!b.found("supply-too-high"));
    }
    let mut b = i2c_off("SHT41-AD1B-R2", &[("VDD", "+3V3")]);
    b.drive("+3V3", 5.0);
    b.wait(MS);
    assert!(!b.i2c_write(0x44, &[0xFD]), "5 V kill the ordinary one");
}

#[test]
fn deaf_while_starting() {
    let mut b = i2c_off("SHT41-AD1B-R2", &[("VDD", "+3V3")]);
    b.drive("+3V3", 3.3);
    b.wait(200 * US);
    assert!(!b.i2c_write(0x44, &[0xFD]));
    assert!(b.found("chip-not-started"));
    b.wait(100 * US);
    assert!(b.i2c_write(0x44, &[0xFD]));
}

#[test]
fn noise_has_the_size_of_the_datasheet() {
    let mut b = i2c("SHT41-AD1B-R2", &[("VDD", "+3V3")]);
    b.give("noise", true);
    for (command, delay, wanted) in [(0xFD, 10, 0.04), (0xE0, 2, 0.1)] {
        let values: Vec<f64> = (0..400).map(|_| measure(&mut b, 0x44, command, delay).unwrap().0 - 25.0).collect();
        let sigma = (values.iter().map(|v| v * v).sum::<f64>() / 400.0).sqrt();
        near(3.0 * sigma, wanted, wanted * 0.15);
    }
    assert_eq!(b.state("U1")["noise"], json!(1.0));
}

/// Table 5: a measurement of high repeatability takes 6.9 ms, and 8.3 ms at most.
#[test]
fn a_program_that_reads_too_early() {
    for (wait, wanted) in [(9, None), (7, Some("sensor-read-early"))] {
        let mut b = i2c("SHT41-AD1B-R2", &[("VDD", "+3V3")]);
        assert!(b.i2c_write(0x44, &[0xFD]));
        b.wait(wait * MS);
        assert!(b.i2c_receive(0x44, 6).is_some(), "{wait} ms");
        assert_eq!(b.fabric.findings().first().map(|finding| finding.code), wanted);
    }
}

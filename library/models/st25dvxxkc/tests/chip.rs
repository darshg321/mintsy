//! The transactions of ST's own library (`st25dv_io.cpp`, `tagtype5_wrapper.cpp`) and of a sketch that writes blocks.
#![allow(clippy::unwrap_used)]
use board::Level;
use serde_json::{Value, json};
use testbench::{Bench, MS, US, coil, i2c, i2c_among};

const PINS: [(&str, &str); 5] = [("VDD", "+3V3"), ("GPO", "~GPO"), ("AC0", "AC0"), ("AC1", "AC1"), ("V_EH", "V_EH")];
const USER: u8 = 0x53;
const SYSTEM: u8 = 0x57;

fn tag(number: &str) -> Bench {
    let mut b = i2c_among(number, &PINS, vec![coil("L1", "AC0", "AC1")]);
    b.drive("+3V3", 3.3);
    b.wait(MS);
    b
}
fn at(address: u16, data: &[u8]) -> Vec<u8> {
    [&address.to_be_bytes()[..], data].concat()
}
fn read(b: &mut Bench, device: u8, address: u16, count: usize) -> Vec<u8> {
    b.i2c_ask(device, &address.to_be_bytes(), count).unwrap()
}
/// `ST25DV_i2c_PresentI2CPassword` and `WriteI2CPassword`
fn password(b: &mut Bench, code: u8, value: [u8; 8]) -> bool {
    b.i2c_write(SYSTEM, &at(0x0900, &[&value[..], &[code], &value[..]].concat()))
}
fn seen(b: &Bench) -> Value {
    b.state("U1")["phone"].clone()
}

#[test]
fn identification() {
    for (number, reference, blocks) in
        [("ST25DV04KC-IE6S3", 0x50, 0x007F_u16), ("ST25DV16KC-IE6S3", 0x51, 0x01FF), ("ST25DV64KC-IE6S3", 0x51, 0x07FF)]
    {
        let mut b = tag(number);
        assert_eq!(read(&mut b, SYSTEM, 0x17, 1), [reference]);
        assert_eq!(read(&mut b, SYSTEM, 0x14, 3), [blocks as u8, (blocks >> 8) as u8, 3]);
        let uid = read(&mut b, SYSTEM, 0x18, 8);
        assert_eq!(uid[5..], [reference, 0x02, 0xE0], "table 86");
        // ENDA1 to ENDA3 at the end of the memory, table 8
        assert_eq!(read(&mut b, SYSTEM, 0x05, 1), [(blocks / 8) as u8]);
        b.quiet();
    }
}

/// A sketch that writes a web address block by block, 6 ms apart, and a phone that reads it.
#[test]
fn a_phone_opens_the_address() {
    let mut b = tag("ST25DV04KC-IE6S3");
    b.give("phone", true);
    assert!(seen(&b)["error"].as_str().unwrap().contains("no capability container"));
    let mut data = vec![0xE1, 0x40, 0x40, 0x00, 0x03, 0x10, 0xD1, 0x01, 0x0C, 0x55, 0x04];
    data.extend(b"example.org");
    data.push(0xFE);
    data.resize(24, 0);
    for (block, bytes) in data.chunks(4).enumerate() {
        assert!(b.i2c_write(USER, &at(4 * block as u16, bytes)));
        b.wait(6 * MS);
    }
    assert_eq!(seen(&b), json!({ "records": [{ "type": "uri", "uri": "https://example.org" }] }));
    assert_eq!(read(&mut b, USER, 0, 24), data);
    // the other way round
    b.give("phone_writes", "https://www.example.com/x");
    assert!(b.i2c_read(USER, 0, 1).is_none(), "5.3: busy with the phone");
    b.wait(60 * MS);
    assert_eq!(read(&mut b, USER, 4, 7), [0x03, 0x12, 0xD1, 0x01, 0x0E, 0x55, 0x02]);
    b.give("phone", false);
    assert_eq!(seen(&b), Value::Null);
    assert_eq!(b.state("U1")["ndef"][0]["uri"], json!("https://www.example.com/x"));
}

/// What a phone makes of the memory is shown as it is, also when it is not what the firmware meant. Only a message that no
/// phone can take apart is a finding, whether a phone is there or not.
#[test]
fn a_tag_shows_what_a_phone_reads() {
    let write = |[message, payload, prefix]: [u8; 3]| {
        let mut b = tag("ST25DV04KC-IE6S3");
        let mut data = vec![0xE1, 0x40, 0x40, 0x00, 0x03, message, 0xD1, 0x01, payload, 0x55, prefix];
        data.extend(b"darsh.app\xFE\0\0\0");
        for (block, bytes) in data.chunks(4).enumerate() {
            assert!(b.i2c_write(USER, &at(4 * block as u16, bytes)));
            b.wait(6 * MS);
        }
        b.quiet(); // the message is still being written
        b.wait(100 * MS);
        b
    };
    let read = |b: &mut Bench| {
        b.give("phone", true);
        b.quiet();
        seen(b)["records"][0]["uri"].clone()
    };
    assert_eq!(read(&mut write([0x0E, 0x0A, 0x04])), json!("https://darsh.app"));
    // 13 bytes of payload announced for 10, and another prefix
    assert_eq!(read(&mut write([0x11, 0x0D, 0x03])), json!("http://darsh.app\u{FFFD}\0\0"));
    // the record is longer than the message that holds it
    let broken = write([0x0E, 0x40, 0x04]);
    let found: Vec<_> = broken.fabric.findings().iter().map(board::Finding::brief).collect();
    assert_eq!(found, ["signal U1"]);
}

#[test]
fn a_phone_needs_the_coil() {
    let mut b = i2c("ST25DV04KC-IE6S3", &PINS);
    let why = b.fabric.set("U1", "phone", &json!(true)).unwrap_err();
    assert!(why.contains("AC0"), "{why}");
    assert!(b.fabric.set("U1", "phone_writes", &json!("https://x")).is_err());
}

/// 6.4.2: 5 ms for each row of 16 bytes that is touched, and no acknowledge meanwhile. (The second example of the
/// datasheet, 40 bytes from 0x0008, counts four rows where 8 + 16 + 16 bytes fill three.)
#[test]
fn write_time_and_polling() {
    let mut b = tag("ST25DV16KC-IE6S3");
    for (start, rows) in [(0x0010, 3), (0x000C, 4)] {
        assert!(b.i2c_write(USER, &at(start, &[0xA5; 40])));
        let mut polls = 0;
        while !b.i2c_write(USER, &[]) {
            polls += 1;
            b.wait(100 * US);
        }
        let time = polls * 125; // each try takes 25 us
        assert!((rows * 5000 - 1300..=rows * 5000 + 130).contains(&time), "{time} us for {rows} rows");
        assert_eq!(read(&mut b, USER, start, 40), [0xA5; 40]);
    }
    // beyond the memory, and more than 256 bytes at once
    assert!(!b.i2c_write(USER, &at(0x07FF, &[1, 2])));
    assert!(!b.i2c_write(USER, &at(0x0100, &[0; 257])));
    b.wait(10 * MS);
    assert_eq!(read(&mut b, USER, 0x07FE, 2), [0, 0], "nothing is written after a missing acknowledge");
    // 6.5.3: the dynamic registers follow
    assert_eq!(read(&mut b, USER, 0x07FF, 4), [0, 1, 0, 0x08]);
}

/// 5.6: static registers and protected areas need the password.
#[test]
fn password_and_areas() {
    let mut b = tag("ST25DV04KC-IE6S3");
    assert!(!b.i2c_write(SYSTEM, &at(0x05, &[0x03])), "no session");
    assert!(password(&mut b, 0x09, [1; 8]));
    assert_eq!(read(&mut b, USER, 0x2004, 1), [0]);
    assert!(password(&mut b, 0x09, [0; 8]), "factory password");
    assert_eq!(read(&mut b, USER, 0x2004, 1), [1]);

    assert!(!b.i2c_write(SYSTEM, &at(0x09, &[0x20])), "beyond the memory");
    for (register, value) in [(0x05, 0x03), (0x07, 0x07), (0x0B, 0b0000_1100)] {
        assert!(b.i2c_write(SYSTEM, &at(register, &[value])), "{register:#x}");
        b.wait(6 * MS);
    }
    assert!(!b.i2c_write(SYSTEM, &at(0x05, &[0x02])), "4.2.1: ENDA2 is not at the end of the memory");
    assert!(!b.i2c_write(USER, &at(0x7E, &[1, 2, 3, 4])), "crosses from area 1 into area 2");
    assert!(b.i2c_write(USER, &at(0x80, &[9, 8])));
    b.wait(6 * MS);
    assert!(password(&mut b, 0x07, [7; 8]), "a new password");
    b.wait(6 * MS);
    password(&mut b, 0x09, [0; 8]);
    assert_eq!(read(&mut b, USER, 0x7E, 4), [0, 0, 0xFF, 0xFF], "area 2 is closed for reading");
    assert!(!b.i2c_write(USER, &at(0x80, &[1])));
    password(&mut b, 0x09, [7; 8]);
    assert_eq!(read(&mut b, USER, 0x7E, 4), [0, 0, 9, 8]);
    b.drive("+3V3", 0.0);
    b.drive("+3V3", 3.3);
    b.wait(MS);
    assert_eq!(read(&mut b, USER, 0x2004, 1), [0], "closed by a power cycle");
    assert_eq!(read(&mut b, SYSTEM, 0x05, 3), [0x03, 0x00, 0x07], "while the registers stay");
}

/// 5.4: the field makes a pulse of 188 us in the factory setting, writes make one when `GPO2` says so.
#[test]
fn interrupts_on_gpo() {
    let mut b = tag("ST25DV04KC-IE6S3");
    b.wait(MS);
    b.give("phone", true);
    assert_eq!(b.level("~GPO"), Level::Low);
    b.wait(187 * US);
    assert_eq!(b.level("~GPO"), Level::Low);
    b.wait(2 * US);
    assert_eq!(b.level("~GPO"), Level::High);
    assert_eq!(read(&mut b, USER, 0x2002, 1), [0x0C], "FIELD_ON and VCC_ON");
    assert_eq!(read(&mut b, USER, 0x2005, 1), [0x10]);
    assert_eq!(read(&mut b, USER, 0x2005, 1), [0x00], "cleared by reading");

    b.edges("~GPO", Level::Low);
    b.i2c_write(USER, &at(0x20, &[1]));
    b.wait(6 * MS);
    assert_eq!(b.edges("~GPO", Level::Low), 0);
    password(&mut b, 0x09, [0; 8]);
    b.i2c_write(SYSTEM, &at(0x01, &[0x0D]));
    b.wait(6 * MS);
    b.edges("~GPO", Level::Low);
    b.i2c_write(USER, &at(0x20, &[1]));
    b.wait(6 * MS);
    assert_eq!(b.edges("~GPO", Level::Low), 1);
    b.i2c_write(USER, &at(0x2000, &[0]));
    b.give("phone", false);
    assert_eq!(b.edges("~GPO", Level::Low), 0, "GPO_EN off");
    assert_eq!(read(&mut b, USER, 0x2005, 1), [0x08], "but remembered");
}

/// 5.1.2 and figure 13.
#[test]
fn mailbox_both_ways() {
    let mut b = tag("ST25DV04KC-IE6S3");
    b.give("phone", true);
    assert!(!b.i2c_write(USER, &at(0x2008, b"hello")), "off");
    b.i2c_write(USER, &at(0x2006, &[1]));
    assert_eq!(read(&mut b, USER, 0x2006, 1), [0], "MB_MODE forbids it");
    password(&mut b, 0x09, [0; 8]);
    b.i2c_write(SYSTEM, &at(0x0D, &[0x03])); // on, 30 ms watchdog
    b.wait(6 * MS);
    b.i2c_write(SYSTEM, &at(0x00, &[0x71]));
    b.wait(6 * MS);
    b.i2c_write(USER, &at(0x2006, &[1]));

    assert!(b.i2c_write(USER, &at(0x2008, b"hello")));
    assert_eq!(read(&mut b, USER, 0x2006, 2), [0x43, 4]);
    assert!(!b.i2c_write(USER, &at(0x2008, b"again")), "full");
    assert!(!b.i2c_write(USER, &at(0x0000, &[1])), "user memory is closed meanwhile");
    b.give("phone_receives", true);
    assert_eq!(seen(&b)["message"], json!(b"hello"));
    assert_eq!(read(&mut b, USER, 0x2005, 2), [0x50, 0x41], "message taken, mailbox free");

    b.give("phone_sends", json!([1, 2, 3]));
    assert_eq!(read(&mut b, USER, 0x2005, 6), [0x20, 0x85, 2, 1, 2, 3]);
    assert_eq!(read(&mut b, USER, 0x2006, 1), [0x81], "read to the end");
    b.give("phone_sends", json!([4]));
    b.wait(31 * MS);
    assert_eq!(read(&mut b, USER, 0x2006, 1), [0x91], "missed");
}

/// 5.2 and 5.5
#[test]
fn radio_off_and_energy_harvesting() {
    let mut b = tag("ST25DV04KC-IE6S3");
    b.give("phone", true);
    assert_eq!(b.fabric.volts(b.pin("V_EH")), None);
    b.i2c_write(USER, &at(0x2002, &[1]));
    assert!(b.fabric.volts(b.pin("V_EH")).unwrap() > 2.0);
    b.i2c_write(USER, &at(0x2003, &[2]));
    assert!(seen(&b)["error"].as_str().unwrap().contains("RF_SLEEP"));
    b.i2c_write(USER, &at(0x2003, &[0]));

    // RFSwitchOff is its own address: E2 E1 = 10 with the E0 of I2C_CFG, which is 1 from the factory (table 89, page 69).
    // It is not acknowledged before I2C_CFG allows it (page 32).
    assert!(!b.i2c_write(0x55, &[]));
    assert_eq!(read(&mut b, USER, 0x2003, 1), [0]);
    password(&mut b, 0x09, [0; 8]);
    b.i2c_write(SYSTEM, &at(0x0E, &[0x3A]));
    b.wait(6 * MS);
    assert!(!b.i2c_write(0x54, &[]), "that would be E0 = 0");
    assert!(b.i2c_write(0x55, &[]));
    assert_eq!(read(&mut b, USER, 0x2003, 1), [4]);
    assert!(seen(&b)["error"].as_str().unwrap().contains("switched off"));
    assert!(b.i2c_write(0x51, &[]));
    assert_eq!(read(&mut b, USER, 0x2003, 1), [0]);
    // another device code moves all addresses
    b.i2c_write(SYSTEM, &at(0x0E, &[0x0B]));
    b.wait(6 * MS);
    assert!(b.i2c_ask(USER, &[0, 0], 1).is_none());
    assert!(b.i2c_ask(0x5A, &[0, 0], 1).is_some(), "1011, E1, E0 = 0");
}

/// The tag lives from the field alone (3.2).
#[test]
fn works_without_supply() {
    let mut b = tag("ST25DV04KC-IE6S3");
    b.give("phone", true);
    b.give("phone_writes", "tel:+123");
    b.wait(50 * MS);
    b.give("phone", false);
    b.drive("+3V3", 0.0);
    b.give("phone", true);
    assert_eq!(seen(&b)["records"][0]["uri"], json!("tel:+123"));
}

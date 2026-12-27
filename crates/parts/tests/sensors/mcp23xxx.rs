//! The register accesses of `Adafruit_MCP23XXX.cpp`: `pinMode`, `digitalWrite`, `setupInterrupts` and so on, each a read
//! and a write of one register.
use crate::chips_support::{Bench, MS, resistor};
use crate::support::{chip, i2c, near, spi};
use board::Level;
use serde_json::json;

const PINS: [(&str, &str); 11] = [
    ("VDD", "+3V3"),
    ("A0", "GND"),
    ("A1", "GND"),
    ("A2", "GND"),
    ("RESET", "~RESET"),
    ("INTA", "INTA"),
    ("INTB", "INTB"),
    ("GPA0", "GPA0"),
    ("GPA7", "GPA7"),
    ("GPB1", "GPB1"),
    ("GPB2", "GPB2"),
];

// Table 3-1, BANK = 0, port A
const IODIR: u8 = 0x00;
const IPOL: u8 = 0x02;
const GPINTEN: u8 = 0x04;
const DEFVAL: u8 = 0x06;
const INTCON: u8 = 0x08;
const IOCON: u8 = 0x0A;
const GPPU: u8 = 0x0C;
const INTF: u8 = 0x0E;
const INTCAP: u8 = 0x10;
const GPIO: u8 = 0x12;
const OLAT: u8 = 0x14;

fn read(b: &mut Bench, register: u8) -> u8 {
    b.i2c_read(0x20, register, 1).unwrap()[0]
}
/// `Adafruit_BusIO_RegisterBits::write`
fn bit(b: &mut Bench, register: u8, pin: u8, on: bool) {
    let register = register + pin / 8;
    let old = read(b, register);
    let mask = 1 << (pin % 8);
    assert!(b.i2c_write(0x20, &[register, if on { old | mask } else { old & !mask }]));
}
fn volts(b: &Bench, net: &str) -> Option<f64> {
    b.fabric.volts(b.pin(net))
}

#[test]
fn pins_drive_and_read_real_nets() {
    let mut b = i2c("MCP23017-E/SO", &PINS);
    assert_eq!(read(&mut b, IODIR), 0xFF);
    assert_eq!(volts(&b, "GPA0"), None, "an input after power-up");
    // pinMode(0, OUTPUT), digitalWrite
    bit(&mut b, IODIR, 0, false);
    assert_eq!(b.level("GPA0"), Level::Low);
    bit(&mut b, GPIO, 0, true);
    near(volts(&b, "GPA0").unwrap(), 3.3, 0.01);
    assert_eq!(read(&mut b, OLAT), 0x01);
    // pinMode(9, INPUT_PULLUP): 100 k
    bit(&mut b, GPPU, 9, true);
    near(volts(&b, "GPB1").unwrap(), 3.3, 0.01);
    assert_eq!(read(&mut b, GPIO + 1) & 2, 2);
    b.drive("GPB1", 0.0);
    assert_eq!(read(&mut b, GPIO + 1) & 2, 0);
    b.drive("GPB2", 3.3);
    assert_eq!(read(&mut b, GPIO + 1) & 4, 4);
    bit(&mut b, IPOL, 10, true);
    assert_eq!(read(&mut b, GPIO + 1) & 4, 0, "inverted");
    b.quiet();
}

/// D080 and D090: no more than 0.6 V and 0.7 V lost at the rated currents.
#[test]
fn outputs_have_a_resistance_and_take_their_current_from_the_supply() {
    let parts = vec![
        chip("U1", "MCP23017-E/SO", &[&PINS[..], &[("GND", "GND"), ("SCL", "SCK"), ("SDA", "MOSI")]].concat()),
        resistor("R1", 4.7e3, "SCK", "+3V3"),
        resistor("R2", 4.7e3, "MOSI", "+3V3"),
        resistor("R3", 1000.0, "GPA0", "GND"),
        resistor("R4", 4.7e3, "~RESET", "+3V3"),
    ];
    let mut b = Bench::new(parts);
    b.drive("+3V3", 5.0);
    b.wait(MS);
    bit(&mut b, IODIR, 0, false);
    bit(&mut b, GPIO, 0, true);
    near(volts(&b, "GPA0").unwrap(), 5.0 * 1000.0 / 1233.0, 0.02);
    b.release("+3V3");
    b.wait(MS);
    assert!(volts(&b, "+3V3").is_none_or(|v| v < 0.1), "a high output does not keep the rail up");
}

/// `setupInterrupts(true, false, LOW)`, `setupInterruptPin(pin, CHANGE)`, figure 3-8.
#[test]
fn interrupt_on_change() {
    let mut b = i2c("MCP23017-E/SO", &PINS);
    b.drive("GPA7", 0.0);
    b.drive("GPB1", 3.3);
    assert_eq!([b.level("INTA"), b.level("INTB")], [Level::High; 2], "active low, push-pull");
    for pin in [7, 9] {
        bit(&mut b, GPINTEN, pin, true);
        bit(&mut b, INTCON, pin, false);
    }
    assert_eq!(b.level("INTA"), Level::High);
    b.drive("GPA7", 3.3);
    assert_eq!([b.level("INTA"), b.level("INTB")], [Level::Low, Level::High]);
    assert_eq!([read(&mut b, INTF), read(&mut b, INTF + 1)], [0x80, 0]);
    b.drive("GPA7", 0.0);
    assert_eq!(read(&mut b, INTCAP) & 0x80, 0x80, "the level when it happened");
    // 3.6.4: the change back was still waiting
    assert_eq!(b.level("INTA"), Level::Low);
    assert_eq!(read(&mut b, GPIO) & 0x80, 0);
    assert_eq!(b.level("INTA"), Level::High);
    // both ports on both pins
    bit(&mut b, IOCON, 6, true);
    b.drive("GPB1", 0.0);
    assert_eq!([b.level("INTA"), b.level("INTB")], [Level::Low; 2]);
    read(&mut b, GPIO);
    assert_eq!(b.level("INTA"), Level::Low, "table 3-6: the other port does not clear it");
    read(&mut b, GPIO + 1);
    assert_eq!([b.level("INTA"), b.level("INTB")], [Level::High; 2]);
    // active high, then open drain
    bit(&mut b, IOCON, 1, true);
    assert_eq!(b.level("INTA"), Level::Low);
    bit(&mut b, IOCON, 2, true);
    assert_eq!(volts(&b, "INTA"), None);
}

/// `setupInterruptPin(7, LOW)`, figure 3-9: stays while the condition does.
#[test]
fn interrupt_against_default() {
    let mut b = i2c("MCP23017-E/SO", &PINS);
    b.drive("GPA7", 3.3);
    bit(&mut b, INTCON, 7, true);
    bit(&mut b, DEFVAL, 7, true);
    bit(&mut b, GPINTEN, 7, true);
    assert_eq!(b.level("INTA"), Level::High);
    b.drive("GPA7", 0.0);
    assert_eq!(b.level("INTA"), Level::Low);
    read(&mut b, GPIO);
    assert_eq!(b.level("INTA"), Level::Low);
    b.drive("GPA7", 3.3);
    assert_eq!(b.level("INTA"), Level::Low, "until it is read");
    read(&mut b, INTCAP);
    assert_eq!(b.level("INTA"), Level::High);
}

/// 3.2.1 and 3.5.6
#[test]
fn banks_and_byte_mode() {
    let mut b = i2c("MCP23017-E/SO", &PINS);
    assert!(b.i2c_write(0x20, &[OLAT, 0x11, 0x22]));
    assert_eq!(b.i2c_read(0x20, OLAT, 4).unwrap(), [0x11, 0x22, 0xFF, 0xFF], "rolls over to IODIRA");
    b.i2c_write(0x20, &[IOCON, 0x20]);
    assert_eq!(b.i2c_read(0x20, OLAT, 4).unwrap(), [0x11, 0x22, 0x11, 0x22]);
    b.i2c_write(0x20, &[IOCON, 0x80]);
    assert_eq!([read(&mut b, 0x0A), read(&mut b, 0x1A), read(&mut b, 0x05), read(&mut b, 0x15)], [0x11, 0x22, 0x80, 0x80]);
    b.i2c_write(0x20, &[0x05, 0xA0]);
    assert_eq!(b.i2c_read(0x20, 0x1A, 3).unwrap(), [0x22; 3]);
    b.drive("~RESET", 0.0);
    assert!(b.i2c_read(0x20, 0, 1).is_none());
    assert!(b.found("chip-held-in-reset"));
    b.drive("~RESET", 3.3);
    assert_eq!(b.i2c_read(0x20, IOCON, 1).unwrap(), [0]);
}

#[test]
fn addresses() {
    let mut pins = PINS;
    (pins[1].1, pins[3].1) = ("+3V3", "+3V3");
    let mut b = i2c("MCP23017-E/SO", &pins);
    assert!(b.i2c_read(0x20, 0, 1).is_none());
    assert_eq!(b.i2c_read(0x25, 0, 1).unwrap(), [0xFF]);
    pins[2].1 = "";
    let mut b = i2c("MCP23017-E/SO", &pins);
    assert!(b.i2c_read(0x25, 0, 1).is_none());
    assert!(b.found("i2c-address-floating"));
}

/// The library over SPI: `0x40 | address << 1 | read`, register, value.
#[test]
fn over_spi_with_hardware_address() {
    let mut pins = PINS;
    pins[2].1 = "+3V3"; // address 2
    let mut b = spi("MCP23S17-E/SO", &pins);
    b.transfer(&[0x40, IODIR, 0xFE]);
    b.transfer(&[0x40, GPIO, 0x01]);
    assert_eq!(b.level("GPA0"), Level::High);
    assert_eq!(b.transfer(&[0x41, IODIR, 0, 0])[2..], [0xFE, 0xFF]);
    b.transfer(&[0x44, GPIO, 0x00]);
    assert_eq!(b.level("GPA0"), Level::High, "HAEN is off: only address 0");
    b.transfer(&[0x40, IOCON, 0x08]);
    b.transfer(&[0x40, GPIO, 0x00]);
    assert_eq!(b.level("GPA0"), Level::High);
    b.transfer(&[0x44, GPIO, 0x00]);
    assert_eq!(b.level("GPA0"), Level::Low);
    assert_eq!(b.transfer(&[0x45, IODIR, 0])[2], 0xFE);
    b.quiet();
}

#[test]
fn the_small_ones() {
    let pins =
        [("VDD", "+3V3"), ("A0", "+3V3"), ("A1", "GND"), ("A2", "GND"), ("RESET", "~RESET"), ("INTA", "INT"), ("GPA3", "GP3")];
    let mut b = i2c("MCP23008-E/SO", &pins);
    assert!(b.i2c_write(0x21, &[0x00, 0xF7]));
    assert!(b.i2c_write(0x21, &[0x0A, 0x08]));
    assert_eq!(b.level("GP3"), Level::High);
    assert_eq!(b.i2c_read(0x21, 0x0A, 2).unwrap(), [0x08, 0xF7]);
    assert_eq!(b.state("U1")["latch"], json!(8));
    let mut b = spi("MCP23S08-E/SO", &[&pins[..3], &pins[4..]].concat());
    b.transfer(&[0x40, 0x00, 0xF7]);
    b.transfer(&[0x40, 0x09, 0x08]);
    assert_eq!(b.level("GP3"), Level::High);
    b.quiet();
}

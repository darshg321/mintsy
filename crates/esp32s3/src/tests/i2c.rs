//! I2C by register access, in the order of `i2c_master.c`, `i2c_hal_iram.c` and `i2c_ll.h` of ESP-IDF 6.1.
#![allow(clippy::decimal_bitwise_operands)] // exponents and pad numbers
use crate::gpio::signal;
use crate::interrupt::source;
use crate::rig::{Rig, part, resistors};
use board::PartSpec;
use serde_json::json;

const I2C: u32 = 0x6001_3000;
const CTR: u32 = I2C + 0x04;
const SR: u32 = I2C + 0x08;
const FIFO_CONF: u32 = I2C + 0x18;
const DATA: u32 = I2C + 0x1C;
const INT_RAW: u32 = I2C + 0x20;
const INT_CLR: u32 = I2C + 0x24;
const INT_ENA: u32 = I2C + 0x28;
const COMD: u32 = I2C + 0x58;
const SP_CONF: u32 = I2C + 0x80;

const RSTART: u32 = 6 << 11;
const STOP: u32 = 2 << 11;
const END: u32 = 4 << 11;
/// `ack_en`, as the driver sets it for every write.
const fn write(count: u32) -> u32 {
    1 << 11 | 1 << 8 | count
}
const fn read(count: u32, nack: bool) -> u32 {
    3 << 11 | (nack as u32) << 10 | count
}

const NACK: u32 = 1 << 10;
const TIME_OUT: u32 = 1 << 8;
const COMPLETE: u32 = 1 << 7;
const LOST: u32 = 1 << 5;
const END_DETECT: u32 = 1 << 3;

fn eeprom(scl: &str, sda: &str) -> PartSpec {
    part("U2", "Eeprom", &[("SCL", scl), ("SDA", sda)], &json!({ "address": 0x50 }))
}

/// SCL on GPIO9, SDA on GPIO8, with 4.7 k to 3V3 where asked for.
fn rig(mut parts: Vec<PartSpec>, pulls: &[(&str, &str, f64)]) -> Rig {
    parts.extend(resistors(pulls));
    let mut rig = Rig::with(parts);
    rig.enable(0, 7);
    // i2c_common_set_pins
    for (pad, line) in [(9, signal::I2C_SCL), (8, signal::I2C_SDA)] {
        rig.pad(pad, 0);
        rig.open_drain(pad);
        rig.route_out(pad, line);
        rig.route_in(pad, line);
    }
    // i2c_ll_master_init, then i2c_hal_set_bus_timing for 400 kHz: 40 MHz / 5 = 8 MHz, 20 clocks per period
    rig.modify(CTR, 0x1F, 1 << 4 | 3);
    rig.modify(I2C + 0x54, 0xFF, 4);
    rig.write(I2C, 9);
    rig.write(I2C + 0x38, 2 << 9 | 5);
    rig.write(I2C + 0x40, 4);
    rig.write(I2C + 0x44, 4);
    rig.write(I2C + 0x48, 4);
    rig.write(I2C + 0x4C, 4);
    rig.write(I2C + 0x0C, 1 << 5 | 14); // 2^14 clocks: 2 ms
    rig.modify(CTR, 1 << 11, 1 << 11);
    // s_i2c_transaction_start
    rig.write(INT_ENA, NACK | TIME_OUT | COMPLETE | LOST | END_DETECT);
    rig
}
const PULLS: [(&str, &str, f64); 2] = [("GPIO8", "3V3", 4700.0), ("GPIO9", "3V3", 4700.0)];

impl Rig {
    fn list(&mut self, bytes: &[u8], commands: &[u32]) {
        for byte in bytes {
            self.write(DATA, u32::from(*byte));
        }
        for (index, command) in commands.iter().enumerate() {
            self.write(COMD + index as u32 * 4, *command);
        }
        self.modify(CTR, 1 << 11 | 1 << 5, 1 << 11 | 1 << 5); // i2c_hal_master_trans_start
    }
    /// Waits for the interrupt and clears it, as the handler does.
    fn interrupt(&mut self) -> (u32, u64) {
        let took = self.wait(source::I2C, 20_000_000);
        let flags = self.read(I2C + 0x2C);
        self.write(INT_CLR, flags);
        (flags, took)
    }
}

#[test]
fn writes_and_reads_a_memory_with_the_timing_of_the_wire() {
    let mut rig = rig(vec![eeprom("GPIO9", "GPIO8")], &PULLS);
    rig.list(&[0xA0, 0x10, 0x55, 0x66], &[RSTART, write(4), STOP]);
    assert_eq!(rig.read(SR) >> 4 & 1, 0); // START not over
    let (flags, took) = rig.interrupt();
    assert_eq!(flags, COMPLETE);
    // hold 5, 4 bytes of 9 periods of 10 + 6 + 3 (TRM 27.4.7), stop 10; at 8 MHz
    assert_eq!(took, (5 + 36 * 19 + 10) * 125);
    assert_eq!(rig.state("U2")["log"], "S50w 10 55 66 P");
    assert_eq!(rig.read(COMD) >> 31 & rig.read(COMD + 8) >> 31, 1);
    assert_eq!(rig.read(SR) >> 4 & 1, 0);

    // write the address, repeated START, read three, the last one refused
    rig.list(&[0xA0, 0x10, 0xA1], &[RSTART, write(2), RSTART, write(1), read(2, false), read(1, true), STOP]);
    assert_eq!(rig.interrupt().0, COMPLETE);
    assert_eq!(rig.read(SR) >> 8 & 0x3F, 3);
    assert_eq!([rig.read(DATA), rig.read(DATA), rig.read(DATA)], [0x55, 0x66, 0x12]);
    assert_eq!(rig.read(SR) >> 8 & 0x3F, 0);
    assert_eq!(rig.state("U2")["log"], "S50w 10 55 66 P S50w 10 S50r <55 <66 <12 P");
}

/// More than fits the FIFO: the driver ends each part with END and goes on where it stopped.
#[test]
fn an_end_pauses_the_transfer() {
    let mut rig = rig(vec![eeprom("GPIO9", "GPIO8")], &PULLS);
    let bytes: Vec<u8> = [0xA0, 0].into_iter().chain((0..30).map(|n| n ^ 0xFF)).collect();
    rig.list(&bytes, &[RSTART, write(32), END]);
    assert_eq!(rig.interrupt().0, END_DETECT);
    assert_eq!(rig.read(SR) >> 4 & 1, 1, "still busy");
    rig.run(1_000_000);
    rig.list(&[0x77], &[write(1), STOP]);
    assert_eq!(rig.interrupt().0, COMPLETE);
    let memory = &rig.state("U2")["memory"];
    assert_eq!((&memory[0], &memory[29], &memory[30], &memory[31]), (&json!(255), &json!(226), &json!(0x77), &json!(31)));
}

#[test]
fn nobody_there_ends_in_nack_and_stop() {
    let mut rig = rig(vec![eeprom("GPIO9", "GPIO8")], &PULLS);
    rig.list(&[0x42, 1, 2], &[RSTART, write(3), STOP]);
    let (flags, took) = rig.interrupt();
    assert_eq!((flags, took), (NACK, (5 + 9 * 19) * 125));
    assert_eq!(rig.read(SR) & 1, 1); // RESP_REC
    assert_eq!(rig.interrupt().0, COMPLETE); // the STOP it makes by itself
    assert_eq!(rig.read(SR) >> 4 & 1, 0);
    assert_eq!(rig.state("U2")["log"], "S21w");
    // without the check it goes on, and reads ones
    rig.modify(FIFO_CONF, 1 << 13, 1 << 13);
    rig.modify(FIFO_CONF, 1 << 13, 0);
    rig.list(&[0x43], &[RSTART, 1 << 11 | 1, read(1, true), STOP]);
    assert_eq!(rig.interrupt().0, COMPLETE);
    assert_eq!(rig.read(DATA), 0xFF);
}

#[test]
fn a_clock_that_stays_low_times_out() {
    let mut rig = rig(vec![eeprom("GPIO9", "GPIO8")], &[PULLS[0], ("GPIO9", "GND", 1.0)]);
    rig.list(&[0xA0], &[RSTART, write(1), STOP]);
    let (flags, took) = rig.interrupt();
    assert_eq!((flags, took), (TIME_OUT, 2_048_000));
    assert!(rig.found("i2c-bus-low"));
    assert_eq!(rig.state("U2")["log"], "");
}

#[test]
fn a_data_line_that_stays_low_loses_the_arbitration() {
    let mut rig = rig(vec![eeprom("GPIO9", "GPIO8")], &[PULLS[1], ("GPIO8", "GND", 1.0)]);
    rig.list(&[0xA0], &[RSTART, write(1), STOP]);
    assert_eq!(rig.interrupt().0, LOST);
    assert!(rig.found("i2c-bus-low"));
    assert_eq!(rig.read(SR) >> 3 & 1, 1);
}

#[test]
fn swapped_wires_get_no_answer() {
    let mut rig = rig(vec![eeprom("GPIO8", "GPIO9")], &PULLS);
    rig.list(&[0xA0], &[RSTART, write(1), STOP]);
    assert_eq!(rig.interrupt().0, NACK);
    assert!(rig.found("i2c-swapped"));
}

#[test]
fn the_pull_ups_of_the_chip_are_enough_to_talk() {
    let mut rig = rig(vec![eeprom("GPIO9", "GPIO8")], &[]);
    rig.list(&[0xA0], &[RSTART, write(1), STOP]);
    assert_eq!(rig.interrupt().0, TIME_OUT); // nothing holds the lines up
    rig.pad(8, 1 << 8);
    rig.pad(9, 1 << 8);
    rig.modify(FIFO_CONF, 1 << 13, 1 << 13);
    rig.list(&[0xA0], &[RSTART, write(1), STOP]);
    assert_eq!(rig.interrupt().0, COMPLETE);
}

#[test]
fn a_push_pull_data_pin_is_reported() {
    let mut rig = rig(vec![eeprom("GPIO9", "GPIO8")], &PULLS);
    rig.modify(0x6000_4074 + 8 * 4, 1 << 2, 0);
    rig.list(&[0xA0], &[RSTART, write(1), STOP]);
    assert_eq!(rig.interrupt().0, NACK);
    assert!(rig.found("i2c-push-pull"));
}

/// `i2c_ll_master_clr_bus`: nine pulses on SCL, then the bit clears itself.
#[test]
fn clears_the_bus_with_clock_pulses() {
    let mut rig = rig(vec![eeprom("GPIO9", "GPIO8")], &PULLS);
    rig.soc.fabric.set_trace(true);
    rig.write(SP_CONF, 9 << 1 | 1);
    rig.modify(CTR, 1 << 11, 1 << 11);
    assert_eq!(rig.read(SP_CONF) & 1, 1);
    rig.run(9 * 19 * 125 + 5000);
    assert_eq!(rig.read(SP_CONF) & 1, 0);
    let net = rig.soc.gpio.pin(9).and_then(|p| rig.soc.fabric.net_of(p)).unwrap();
    let falls =
        |e: &board::TraceEvent| matches!(e, board::TraceEvent::Level { net: n, level: board::Level::Low, .. } if *n == net);
    assert_eq!(rig.soc.fabric.take_trace().iter().filter(|e| falls(e)).count(), 9);
}

#[test]
fn a_reset_lets_go_of_the_bus() {
    let mut rig = rig(vec![eeprom("GPIO9", "GPIO8")], &PULLS);
    rig.list(&[0xA0, 1], &[RSTART, write(2), END]);
    rig.interrupt();
    rig.modify(0x600C_0020, 1 << 7, 1 << 7);
    rig.modify(0x600C_0020, 1 << 7, 0);
    assert_eq!((rig.read(SR) >> 4 & 1, rig.read(INT_RAW)), (0, 2));
    assert_eq!(rig.state("U2")["log"], "S50w 01 P");
}

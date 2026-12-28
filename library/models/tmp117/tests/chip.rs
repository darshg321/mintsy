//! TMP117 on a bench: what a program sees of it. The numbers are typed from the datasheet, SNOSD82D, not taken from the entry.
#![allow(clippy::unwrap_used)]
use board::Level;
use serde_json::json;
use testbench::{Bench, MS, be16};

const TEMPERATURE: u8 = 0x00;
const CONFIGURATION: u8 = 0x01;
const HIGH_LIMIT: u8 = 0x02;
const LOW_LIMIT: u8 = 0x03;
const UNLOCK: u8 = 0x04;
const OFFSET: u8 = 0x07;

/// 100 ms after power-up, with ADD0 and ALERT on these nets. The first result, of eight conversions, comes 25.5 ms later.
fn bench_with(address_pin: &str) -> Bench {
    testbench::register(&tmp117::MODULE);
    testbench::i2c("TMP117MAIDRVR", &[("VDD", "+3V3"), ("ADD0", address_pin), ("ALERT", "~ALERT")])
}
fn bench() -> Bench {
    bench_with("GND")
}
/// After the first result.
fn measuring() -> Bench {
    let mut bench = bench();
    bench.wait(30 * MS);
    bench
}
#[track_caller]
fn read(bench: &mut Bench, register: u8) -> u16 {
    be16(&bench.i2c_read(0x48, register, 2).expect("an answer"))
}
#[track_caller]
fn write(bench: &mut Bench, register: u8, value: u16) {
    let [high, low] = value.to_be_bytes();
    assert!(bench.i2c_write(0x48, &[register, high, low]));
}
/// The next result at this temperature: a cycle takes a second.
fn result_at(bench: &mut Bench, celsius: f64) -> u16 {
    bench.give("temperature_c", celsius);
    bench.wait(1000 * MS);
    read(bench, TEMPERATURE)
}

#[test]
fn registers_after_power_up() {
    let mut bench = bench();
    // table 7-3; no result yet
    for (register, value) in
        [(0x0F, 0x0117), (0x00, 0x8000), (0x01, 0x0220), (0x02, 0x6000), (0x03, 0x8000), (0x04, 0), (0x07, 0)]
    {
        assert_eq!(read(&mut bench, register), value, "register {register}");
    }
    bench.quiet();
}

#[test]
fn temperatures_as_in_table_7_1() {
    let mut bench = measuring();
    let table =
        [(-25.0, 0xF380), (-0.125, 0xFFF0), (0.0, 0x0000), (0.125, 0x0010), (1.0, 0x0080), (25.0, 0x0C80), (100.0, 0x3200)];
    for (celsius, counts) in table {
        assert_eq!(result_at(&mut bench, celsius), counts, "{celsius} °C");
    }
    assert_eq!(result_at(&mut bench, 21.5), 0x0AC0); // 21.5 * 128
    assert_eq!(result_at(&mut bench, -12.5), 0xF9C0); // -12.5 * 128 = -1600
    bench.quiet();
}

#[test]
fn a_result_takes_its_time_and_sets_a_flag() {
    let mut bench = bench();
    bench.wait(20 * MS); // 1.5 ms and eight times 15.5 ms are not over
    assert_eq!(read(&mut bench, TEMPERATURE), 0x8000);
    bench.wait(10 * MS);
    assert_eq!(read(&mut bench, CONFIGURATION), 0x2220, "data ready");
    assert_eq!(read(&mut bench, CONFIGURATION), 0x0220, "cleared by reading it");
    assert_eq!(read(&mut bench, TEMPERATURE), 0x0C80);
    bench.give("temperature_c", 30.0);
    bench.wait(900 * MS);
    assert_eq!(read(&mut bench, TEMPERATURE), 0x0C80, "the next cycle is not over");
    bench.wait(150 * MS);
    assert_eq!(read(&mut bench, TEMPERATURE), 0x0F00);
    assert_eq!(read(&mut bench, CONFIGURATION), 0x0220, "reading the result clears the flag too");
}

#[test]
fn the_pointer_stays() {
    let mut bench = bench();
    assert!(bench.i2c_write(0x48, &[0x0F]));
    assert_eq!(bench.i2c_receive(0x48, 1), Some(vec![0x01]), "half a word");
    assert_eq!(bench.i2c_receive(0x48, 2), Some(vec![0x01, 0x17]));
    assert_eq!(bench.i2c_receive(0x48, 2), Some(vec![0x01, 0x17]));
}

#[test]
fn shutdown_and_one_shot() {
    let mut bench = measuring();
    write(&mut bench, CONFIGURATION, 0x0400);
    assert_eq!(result_at(&mut bench, 40.0), 0x0C80, "asleep");
    write(&mut bench, CONFIGURATION, 0x0C00); // one conversion without averaging
    bench.wait(14 * MS);
    assert_eq!(read(&mut bench, CONFIGURATION), 0x0C00);
    bench.wait(3 * MS);
    assert_eq!(read(&mut bench, CONFIGURATION), 0x2400, "ready, and asleep again");
    assert_eq!(read(&mut bench, TEMPERATURE), 0x1400);
    assert_eq!(result_at(&mut bench, 50.0), 0x1400, "only one");
    write(&mut bench, CONFIGURATION, 0x0800);
    assert_eq!(read(&mut bench, CONFIGURATION), 0x0000, "10 is continuous too and reads back as 00");
}

#[test]
fn address_pin() {
    for (net, address) in [("GND", 0x48), ("+3V3", 0x49), ("MOSI", 0x4A), ("SCK", 0x4B)] {
        let mut bench = bench_with(net);
        for asked in 0x48..=0x4B {
            let wanted = (asked == address).then(|| vec![0x01, 0x17]);
            assert_eq!(bench.i2c_read(asked, 0x0F, 2), wanted, "ADD0 at {net}, {asked:#x}");
        }
        bench.quiet();
    }
}

#[test]
fn the_offset_is_added_and_the_sum_is_limited() {
    let mut bench = measuring();
    write(&mut bench, OFFSET, 0xFF80); // -1 °C
    assert_eq!(result_at(&mut bench, 25.0), 0x0C00);
    write(&mut bench, OFFSET, 0x7FFF);
    assert_eq!(result_at(&mut bench, 25.0), 0x7FFF);
}

#[test]
fn alert_mode() {
    let mut bench = measuring();
    write(&mut bench, HIGH_LIMIT, 0x0F00); // 30 °C
    write(&mut bench, LOW_LIMIT, 0x0500); // 10 °C
    assert_eq!(bench.level("~ALERT"), Level::High);
    result_at(&mut bench, 35.0);
    assert_eq!(bench.level("~ALERT"), Level::Low);
    result_at(&mut bench, 25.0);
    assert_eq!(bench.level("~ALERT"), Level::Low, "until somebody looks");
    assert_eq!(read(&mut bench, CONFIGURATION), 0x8220);
    assert_eq!(bench.level("~ALERT"), Level::High);
    result_at(&mut bench, 5.0);
    // SMBus alert response, figure 7-11: the address, and 0 for the low limit
    assert_eq!(bench.i2c_receive(0x0C, 1), Some(vec![0x90]));
    assert_eq!(bench.level("~ALERT"), Level::High);
    assert_eq!(bench.i2c_receive(0x0C, 1), None, "nothing to say any more");
    result_at(&mut bench, 35.0);
    assert_eq!(bench.i2c_receive(0x0C, 1), Some(vec![0x91]));
    write(&mut bench, CONFIGURATION, 0x0228); // active high
    read(&mut bench, CONFIGURATION);
    assert_eq!(bench.level("~ALERT"), Level::Low);
}

#[test]
fn therm_mode_and_data_ready_at_the_pin() {
    let mut bench = measuring();
    write(&mut bench, HIGH_LIMIT, 0x0F00);
    write(&mut bench, LOW_LIMIT, 0x0C80); // 25 °C
    write(&mut bench, CONFIGURATION, 0x0230);
    for (celsius, level) in [(20.0, Level::High), (31.0, Level::Low), (27.0, Level::Low), (24.0, Level::High)] {
        result_at(&mut bench, celsius);
        read(&mut bench, CONFIGURATION);
        assert_eq!(bench.level("~ALERT"), level, "{celsius} °C, and reading changes nothing");
    }
    write(&mut bench, CONFIGURATION, 0x0224);
    bench.wait(1000 * MS);
    assert_eq!(bench.level("~ALERT"), Level::Low);
    read(&mut bench, TEMPERATURE);
    assert_eq!(bench.level("~ALERT"), Level::High);
}

#[test]
fn settings_last_only_in_the_eeprom() {
    let mut bench = measuring();
    write(&mut bench, HIGH_LIMIT, 0x1234);
    assert!(bench.i2c_write(0x00, &[0x06]), "general call");
    bench.wait(2 * MS);
    assert_eq!(read(&mut bench, HIGH_LIMIT), 0x6000);

    write(&mut bench, UNLOCK, 0x8000);
    write(&mut bench, HIGH_LIMIT, 0x1234);
    assert_eq!(read(&mut bench, UNLOCK), 0xC000, "busy");
    bench.wait(8 * MS);
    assert_eq!(read(&mut bench, UNLOCK), 0x8000);
    write(&mut bench, CONFIGURATION, 0x0C20); // one-shot cannot be stored, it becomes shutdown
    bench.wait(8 * MS);
    bench.quiet();
    bench.drive("+3V3", 0.0);
    bench.wait(10 * MS);
    bench.drive("+3V3", 3.3);
    bench.wait(10 * MS);
    assert_eq!(read(&mut bench, HIGH_LIMIT), 0x1234);
    assert_eq!(read(&mut bench, CONFIGURATION), 0x0420);
    assert_eq!(read(&mut bench, UNLOCK), 0x0000, "locked again");
}

#[test]
fn soft_reset_takes_two_milliseconds_in_which_writes_are_lost() {
    let mut bench = measuring();
    write(&mut bench, LOW_LIMIT, 0x0100);
    write(&mut bench, CONFIGURATION, 0x0222);
    assert_eq!(read(&mut bench, CONFIGURATION), 0x1220, "busy");
    assert_eq!(read(&mut bench, TEMPERATURE), 0x8000);
    write(&mut bench, LOW_LIMIT, 0x0100);
    assert!(bench.found("silent"));
    bench.wait(2 * MS);
    assert_eq!(read(&mut bench, CONFIGURATION), 0x0220);
    assert_eq!(read(&mut bench, LOW_LIMIT), 0x8000);
}

#[test]
fn it_is_silent_without_supply() {
    let mut bench = bench();
    bench.drive("+3V3", 0.0);
    bench.wait(10 * MS);
    assert_eq!(bench.i2c_read(0x48, 0x0F, 2), None);
    assert_eq!(bench.state("U1")["temperature_c"], json!(25.0));
}

//! TMP117 as a program sees it. The numbers are from SNOSD82D, not from the model.
use testbench::{Bench, MS, be16};

fn bench() -> Bench {
    testbench::register(&tmp117::MODULE);
    testbench::i2c("TMP117AIDRVR", &[("VDD", "+3V3"), ("ADD0", "GND")])
}
fn register(bench: &mut Bench, number: u8) -> u16 {
    be16(&bench.i2c_read(0x48, number, 2).expect("an answer"))
}

/// Table 7-3 and 7.3.1: -256 °C until the first conversion is complete.
#[test]
fn after_power_up() {
    let mut bench = bench();
    assert_eq!([0x0F, 0x00, 0x01].map(|number| register(&mut bench, number)), [0x0117, 0x8000, 0x0220]);
    assert_eq!(bench.i2c_read(0x49, 0x0F, 2), None, "that is the address with ADD0 at V+");
}

/// Table 7-1: 25 °C is 0C80h, -25 °C is F380h, one step is 7.8125 m°C.
#[test]
fn temperatures() {
    let mut bench = bench();
    for (celsius, counts) in [(25.0, 0x0C80), (-25.0, 0xF380), (100.0, 0x3200), (0.0078125, 0x0001)] {
        bench.give("temperature_c", celsius);
        bench.wait(1100 * MS);
        assert_eq!(register(&mut bench, 0x01) & 0x2000, 0x2000, "a new result is announced");
        assert_eq!(register(&mut bench, 0x00), counts, "{celsius}");
    }
    bench.quiet();
}

/// 7.5.3.1.3: the pointer stays, so a second read needs no address.
#[test]
fn reading_again() {
    let mut bench = bench();
    register(&mut bench, 0x0F);
    assert_eq!(bench.i2c_receive(0x48, 2), Some(vec![0x01, 0x17]));
    // the flags in the configuration cannot be written
    assert!(bench.i2c_write(0x48, &[0x01, 0xF4, 0x20]));
    assert_eq!(register(&mut bench, 0x01), 0x0420);
}

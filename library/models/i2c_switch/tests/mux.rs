//! Two sensors with the same address on two channels of a PCA9545A: what such a switch is for.
#![allow(clippy::unwrap_used)]
use board::Level;
use serde_json::json;
use testbench::{Bench, chip, part, register, resistor};

const MS: u64 = 1_000_000;

fn bench() -> Bench {
    register(&i2c_switch::MODULE);
    register(&tmp117::MODULE);
    let figures = json!({ "supply": [2.3, 5.5], "address": 0x70, "ohms": 13, "pass_share": 0.58 });
    let mut pins =
        vec![("VCC", "+3V3"), ("GND", "GND"), ("SCL", "SCK"), ("SDA", "MOSI"), ("A0", "GND"), ("A1", "+3V3"), ("INT", "INT")];
    pins.extend([("SC0", "C0"), ("SD0", "D0"), ("SC1", "C1"), ("SD1", "D1"), ("INT0", "I0"), ("INT1", "I1"), ("RESET", "RESET")]);
    let sensor = |name: &str, clock: &str, data: &str| {
        chip(name, "TMP117MAIDRVR", &[("GND", "GND"), ("VDD", "+3V3"), ("SCL", clock), ("SDA", data), ("ADD0", "GND")])
    };
    let mut parts = vec![part("U1", "I2cSwitch", "", figures, &pins), sensor("U2", "C0", "D0"), sensor("U3", "C1", "D1")];
    for (at, net) in ["SCK", "MOSI", "C0", "D0", "C1", "D1", "INT", "I0", "I1", "RESET"].into_iter().enumerate() {
        parts.push(resistor(&format!("R{at}"), 4.7e3, net, "+3V3"));
    }
    let mut bench = Bench::new(parts);
    bench.drive("+3V3", 3.3);
    bench.wait(100 * MS);
    for (name, celsius) in [("U2", 20.0), ("U3", 40.0)] {
        bench.fabric.set(name, "temperature_c", &json!(celsius)).unwrap();
    }
    bench.wait(2_000 * MS);
    bench
}
/// Register 0 of a TMP117 in steps of 1/128 of a degree.
fn celsius(bench: &mut Bench) -> Option<f64> {
    let bytes = bench.i2c_ask(0x48, &[0], 2)?;
    Some(f64::from(i16::from_be_bytes([bytes[0], bytes[1]])) / 128.0)
}

/// Figure 8-3: 1 1 1 0 0 A1 A0, and one bit for each channel. "All channels are deselected" after power-on.
#[test]
fn only_the_chosen_channel_is_on_the_bus() {
    let mut bench = bench();
    assert_eq!(celsius(&mut bench), None, "no channel is chosen after power-on");
    assert!(!bench.i2c_write(0x70, &[1]), "A1 is high");
    assert!(bench.i2c_write(0x72, &[0b01]));
    assert_eq!(celsius(&mut bench), Some(20.0));
    assert!(bench.i2c_write(0x72, &[0b10]));
    assert_eq!(celsius(&mut bench), Some(40.0));
    assert_eq!(bench.i2c_receive(0x72, 1), Some(vec![0b10]));
    bench.drive("RESET", 0.0);
    bench.release("RESET");
    assert_eq!(bench.i2c_receive(0x72, 1), Some(vec![0]));
    assert_eq!(celsius(&mut bench), None);
}

#[test]
fn an_interrupt_of_any_channel_shows() {
    let mut bench = bench();
    assert_eq!(bench.level("INT"), Level::High);
    bench.drive("I1", 0.0);
    assert_eq!(bench.level("INT"), Level::Low);
    assert_eq!(bench.i2c_receive(0x72, 1), Some(vec![0b10_0000]));
    bench.release("I1");
    assert_eq!(bench.level("INT"), Level::High);
}

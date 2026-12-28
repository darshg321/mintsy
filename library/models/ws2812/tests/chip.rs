//! Two LEDs in a chain, fed pulse by pulse as in "Data transfer time" and "Cascade method" of the data sheet.
#![allow(clippy::unwrap_used)]
use board::Ns;
use serde_json::{Value, json};
use testbench::{Bench, US, part, register};

const T0H: Ns = 400;
const T1H: Ns = 800;
const PERIOD: Ns = 1_250;

struct Chain {
    bench: Bench,
    high: f64,
}

impl Chain {
    fn new(supply: f64, high: f64) -> Self {
        register(&ws2812::MODULE);
        let figures = json!({ "supply": [3.5, 5.3], "high_ns": [400, 800], "reset_us": 50, "high_share": 0.7, "channel_ma": 12, "idle_ma": 0.6 });
        let led = |name: &str, input: &str, output: &str| {
            part(name, "Ws2812", "", figures.clone(), &[("VDD", "5V"), ("GND", "GND"), ("DIN", input), ("DOUT", output)])
        };
        let mut bench = Bench::new(vec![led("D1", "DATA", "NEXT"), led("D2", "NEXT", "")]);
        bench.drive("GND", 0.0);
        bench.drive("5V", supply);
        bench.drive("DATA", 0.0);
        bench.wait(100 * US);
        Self { bench, high }
    }
    fn pulse(&mut self, high: Ns) {
        self.bench.drive("DATA", self.high);
        self.bench.wait(high);
        self.bench.drive("DATA", 0.0);
        self.bench.wait(PERIOD - high);
    }
    /// Green, red, blue, the highest bit first.
    fn send(&mut self, red: u8, green: u8, blue: u8) {
        for byte in [green, red, blue] {
            (0..8).rev().for_each(|bit| self.pulse(if byte >> bit & 1 == 1 { T1H } else { T0H }));
        }
    }
    fn colors(&self) -> [Value; 2] {
        ["D1", "D2"].map(|name| self.bench.state(name)["color"].clone())
    }
}

#[test]
fn each_led_keeps_the_first_24_bits() {
    let mut chain = Chain::new(5.0, 5.0);
    chain.send(0x12, 0x34, 0x56);
    chain.send(0xFF, 0x00, 0x80);
    assert_eq!(chain.colors(), [json!("#000000"), json!("#000000")], "nothing shows before the pause");
    chain.bench.wait(60 * US);
    assert_eq!(chain.colors(), [json!("#123456"), json!("#ff0080")]);
    // 12 mA per channel at full brightness, and what the controller takes
    let amps = chain.bench.state("D2")["milliamps"].as_f64().unwrap();
    assert!((amps - (12.0 * (1.0 + 128.0 / 255.0) + 0.6)).abs() < 0.2, "{amps}");
    // a shorter message only reaches the first
    chain.send(1, 2, 3);
    chain.bench.wait(60 * US);
    assert_eq!(chain.colors(), [json!("#010203"), json!("#ff0080")]);
}

#[test]
fn a_pause_in_the_middle_starts_again() {
    let mut chain = Chain::new(5.0, 5.0);
    (0..10).for_each(|_| chain.pulse(T1H));
    chain.bench.wait(60 * US);
    chain.send(0x01, 0x80, 0x00);
    chain.bench.wait(60 * US);
    assert_eq!(chain.colors()[0], json!("#018000"));
}

/// 0.7 VDD are 3.5 V: 3.3 V from a processor work with most LEDs, and the data sheet does not promise it.
#[test]
fn a_low_level_works_and_is_reported() {
    let mut chain = Chain::new(5.0, 3.3);
    chain.send(0xAA, 0x55, 0x0F);
    chain.bench.wait(60 * US);
    assert_eq!(chain.colors()[0], json!("#aa550f"));
    assert!(chain.bench.found("level"));
    let mut enough = Chain::new(4.5, 3.3);
    enough.send(1, 1, 1);
    assert!(!enough.bench.found("level"));
}

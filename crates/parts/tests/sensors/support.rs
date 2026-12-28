//! A chip from the library on a bench.
use crate::chips_support::{BY_EDGES, Bench, MS, US, part, resistor};
use board::{I2cResult, PartSpec, PinSpec};
use library::{Condition, Library, pattern};
use serde_json::{Value, json};

/// The part with this number as the library describes it. Net "" means the pad is not connected.
pub fn chip(reference: &str, number: &str, pins: &[(&str, &str)]) -> PartSpec {
    linked::register();
    let library = Library::built_in().unwrap();
    let found = library.rules().iter().find_map(|rule| {
        let fits = |when: &&Condition| when.footprint.is_empty() && when.pins.is_none_or(|count| count == pins.len());
        let mut patterns = rule.when.iter().filter(fits).flat_map(|when| &when.id);
        patterns.find_map(|p| pattern::matches(p, number)).map(|captures| (rule, captures))
    });
    let (rule, captures) = found.unwrap_or_else(|| panic!("the library does not know {number}"));
    assert!(!library.entries()[rule.entry].generic, "{number} is only known by its symbol");
    let pins = pins.iter().enumerate().map(|(index, (name, net))| PinSpec {
        number: (index + 1).to_string(),
        name: (*name).into(),
        net: (!net.is_empty()).then(|| (*net).to_string()),
    });
    PartSpec {
        reference: reference.into(),
        value: number.into(),
        model: rule.model.clone(),
        params: library.params(rule, &captures),
        pins: pins.collect(),
        ..PartSpec::default()
    }
}

/// `U1` on an I2C bus with pull-ups, 100 ms after power-up. `pins` come on top of `GND`, `SCL` and `SDA`; nets that start
/// with `~` get a pull-up too.
pub fn i2c(number: &str, pins: &[(&str, &str)]) -> Bench {
    let mut bench = i2c_off(number, pins);
    bench.drive("+3V3", 3.3);
    bench.wait(100 * MS);
    bench
}

/// The same before power-up.
pub fn i2c_off(number: &str, pins: &[(&str, &str)]) -> Bench {
    i2c_among(number, pins, Vec::new())
}

/// The same with more parts around it.
pub fn i2c_among(number: &str, pins: &[(&str, &str)], others: Vec<PartSpec>) -> Bench {
    let mut all = vec![("GND", "GND"), ("SCL", "SCK"), ("SDA", "MOSI")];
    all.extend(pins);
    let mut parts = vec![chip("U1", number, &all)];
    let pulled = ["SCK", "MOSI"].into_iter().chain(pins.iter().map(|(_, net)| *net).filter(|net| net.starts_with('~')));
    parts.extend(pulled.enumerate().map(|(n, net)| resistor(&format!("R{n}"), 4.7e3, net, "+3V3")));
    parts.extend(others);
    Bench::new(parts)
}

/// `U1` alone on SPI, 100 ms after power-up. `pins` come on top of `GND`, `CS`, clock and data.
pub fn spi(number: &str, pins: &[(&str, &str)]) -> Bench {
    let clock = if pins.iter().any(|(name, _)| *name == "SCK") { vec![] } else { vec![("SCL", "SCK"), ("SDA", "MOSI")] };
    let mut all = [vec![("GND", "GND"), ("CS", "CS"), ("SDO", "MISO")], clock].concat();
    all.extend(pins);
    let mut parts = vec![chip("U1", number, &all)];
    let pulled = pins.iter().map(|(_, net)| *net).filter(|net| net.starts_with('~'));
    parts.extend(pulled.enumerate().map(|(n, net)| resistor(&format!("R{n}"), 4.7e3, net, "+3V3")));
    let mut bench = Bench::new(parts);
    bench.drive("+3V3", 3.3);
    bench.wait(100 * MS);
    bench
}

/// A coil between two nets.
pub fn coil(reference: &str, a: &str, b: &str) -> PartSpec {
    part(reference, "Ferrite", "antenna", json!({ "ohms": 0.5 }), &[("1", a), ("2", b)])
}

impl Bench {
    /// `out`, repeated start, `count` bytes: for register addresses of two bytes.
    pub fn i2c_ask(&mut self, address: u8, out: &[u8], count: usize) -> Option<Vec<u8>> {
        if BY_EDGES {
            return self.i2c_ask_by_edges(address, out, count);
        }
        let (scl, sda) = (Some(self.pin("SCK")), Some(self.pin("MOSI")));
        let ok = self.fabric.i2c_start(scl, sda, address, false) == I2cResult::Ack
            && out.iter().all(|byte| self.fabric.i2c_write(scl, *byte))
            && self.fabric.i2c_start(scl, sda, address, true) == I2cResult::Ack;
        let bytes = ok.then(|| (0..count).map(|_| self.fabric.i2c_read(scl)).collect());
        self.fabric.i2c_stop(scl);
        self.wait(25 * US * (2 + (out.len() + count) as u64));
        bytes
    }
    /// Change what the sensor `U1` measures.
    #[track_caller]
    pub fn give(&mut self, key: &str, value: impl Into<Value>) {
        self.fabric.set("U1", key, &value.into()).unwrap();
    }
    #[track_caller]
    pub fn quiet(&self) {
        assert!(self.fabric.findings().is_empty(), "{:#?}", self.fabric.findings());
    }
}

#[track_caller]
pub fn near(value: f64, wanted: f64, tolerance: f64) {
    assert!((value - wanted).abs() <= tolerance, "{value}, expected {wanted} +- {tolerance}");
}

pub fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}
pub fn le16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

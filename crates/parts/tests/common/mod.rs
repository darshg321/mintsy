//! Boards written as text, for tests: one part per line, `REF Model pin=net param:json`. `-` is an open pad.
#![allow(dead_code)] // every test file uses its own share
pub mod betaflight;
use board::{BoardSpec, Fabric, PartSpec, PinEvent, PinId, PinSpec, SerialByte};
use serde_json::{Value, json};

pub fn part(line: &str) -> PartSpec {
    let mut words = line.split_whitespace();
    let reference = words.next().expect("reference").to_string();
    let model = words.next().expect("model").to_string();
    linked::register();
    // plug-in modules hang on wires, not on pads
    let external = library::models::find(&model).is_some_and(|model| model.external);
    let mut spec = PartSpec { reference, model, external, ..PartSpec::default() };
    for (index, word) in words.enumerate() {
        if let Some((name, net)) = word.split_once('=') {
            let net = (net != "-").then(|| net.to_string());
            spec.pins.push(PinSpec { number: (index + 1).to_string(), name: name.into(), net });
        } else {
            let (key, value) = word.split_once(':').expect("pin=net or key:value");
            spec.params.insert(key.into(), serde_json::from_str(value).unwrap_or(json!(value)));
        }
    }
    spec
}

pub fn board(lines: &[&str]) -> Fabric {
    board_of(lines.iter().map(|line| part(line)).collect())
}
pub fn board_of(parts: Vec<PartSpec>) -> Fabric {
    let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let spec = BoardSpec { name: "test".into(), processors: vec!["U4".into()], nets, parts, faults: Vec::new() };
    Fabric::new(&spec, linked::model).expect("board builds")
}

pub fn pin(fabric: &Fabric, name: &str) -> PinId {
    fabric.pin_of(fabric.processors()[0], name).unwrap_or_else(|| panic!("no MCU pin {name}"))
}
/// What the MCU's pins heard since the last call.
pub fn events(fabric: &mut Fabric) -> Vec<PinEvent> {
    fabric.take_events(fabric.processors()[0])
}
pub fn volts(fabric: &Fabric, net: &str) -> Option<f64> {
    fabric.describe()["nets"][net]["volts"].as_f64()
}
pub fn state(fabric: &Fabric, reference: &str) -> Value {
    fabric.describe()["parts"][reference]["state"].clone()
}
pub fn powered(fabric: &Fabric, reference: &str) -> bool {
    fabric.describe()["parts"][reference]["powered"] == json!(true)
}
pub fn codes(fabric: &Fabric) -> Vec<&'static str> {
    fabric.findings().iter().map(|f| f.kind.name()).collect()
}
pub fn message(fabric: &Fabric, kind: &str) -> String {
    let all: Vec<String> =
        fabric.findings().iter().filter(|f| f.kind.name() == kind).map(|f| format!("{}: {}", f.brief(), f.text())).collect();
    assert!(!all.is_empty(), "no {kind} in {:#?}", fabric.findings());
    all.join("\n")
}
pub fn close(value: Option<f64>, expected: f64, tolerance: f64) -> bool {
    value.is_some_and(|v| (v - expected).abs() <= tolerance)
}

/// The MCU's UART, both ways.
pub struct Uart {
    pub tx: PinId,
    pub rx: PinId,
    pub baud: u32,
}
impl Uart {
    pub fn new(fabric: &mut Fabric, tx: &str, rx: &str, baud: u32) -> Self {
        let uart = Self { tx: pin(fabric, tx), rx: pin(fabric, rx), baud };
        if tx != rx {
            fabric.drive(uart.tx, 3.3, 30.0);
        }
        uart
    }
    pub fn send(&self, fabric: &mut Fabric, bytes: &[u8]) {
        for value in bytes {
            let byte = SerialByte::new(*value, self.baud);
            fabric.advance_to(fabric.now() + byte.duration());
            fabric.send_serial(self.tx, byte);
        }
    }
    /// Let time pass and return what arrived, as a receiver at our baud rate reads it.
    pub fn listen(&self, fabric: &mut Fabric, ns: u64) -> Vec<u8> {
        events(fabric);
        fabric.advance_to(fabric.now() + ns);
        let events = events(fabric);
        let heard = events.iter().filter_map(|event| match event {
            PinEvent::Serial { pin, byte, .. } if *pin == self.rx => byte.heard_at(self.baud, false),
            _ => None,
        });
        heard.collect()
    }
}
/// The supplies keep switching each other on and off.
pub fn unsettled(fabric: &Fabric) -> bool {
    fabric.findings().iter().any(|f| f.kind == board::Kind::Power && f.message.contains("do not settle"))
}

//! Small boards that are drawn here, with real chips of the library on them: what their copper does has to reach the chips. Each
//! demonstration comes with the change that makes the real board work, and with ideal wires, where nothing of it may happen.
#![allow(clippy::unwrap_used, clippy::format_push_string, clippy::needless_pass_by_value)]
use board::{BoardSpec, Fabric, Kind, Level, PartSpec, PinEvent, PinId, PinSpec, SerialByte};
use circuit::Circuit;
use kicad::layout::Layout;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Two copper layers with this much between them, ground on the back.
struct Drawing {
    height: f64,
    parts: Vec<PartSpec>,
    items: String,
    nets: Vec<String>,
}

impl Drawing {
    fn new(height: f64) -> Self {
        Self { height, parts: Vec::new(), items: String::new(), nets: vec![String::new(), "GND".into(), "VCC".into()] }
    }
    fn net(&mut self, name: &str) -> usize {
        self.nets.iter().position(|net| net == name).unwrap_or_else(|| {
            self.nets.push(name.into());
            self.nets.len() - 1
        })
    }
    /// A part with its pins as (role, net, x, y).
    fn part(&mut self, reference: &str, model: &str, params: Value, pins: &[(&str, &str, f64, f64)]) {
        let mut pads = String::new();
        for (index, (_, net, x, y)) in pins.iter().enumerate() {
            let id = self.net(net);
            let number = index + 1;
            pads += &format!(r#"(pad "{number}" smd circle (at {x} {y}) (size 0.3 0.3) (layers "F.Cu") (net {id} "{net}"))"#);
        }
        self.items += &format!(r#"(footprint "P" (layer "F.Cu") (at 0 0) (property "Reference" "{reference}") {pads})"#);
        let pin = |(index, (role, net, ..)): (usize, &(&str, &str, f64, f64))| PinSpec {
            number: (index + 1).to_string(),
            name: (*role).into(),
            net: Some((*net).into()),
        };
        self.parts.push(PartSpec {
            reference: reference.into(),
            value: model.into(),
            model: model.into(),
            params: params.as_object().cloned().unwrap_or_default(),
            pins: pins.iter().enumerate().map(pin).collect(),
            ..PartSpec::default()
        });
    }
    fn track(&mut self, net: &str, points: &[(f64, f64)]) {
        let id = self.net(net);
        for pair in points.windows(2) {
            let [(a, b), (c, d)] = [pair[0], pair[1]];
            self.items += &format!(r#"(segment (start {a} {b}) (end {c} {d}) (width 0.2) (layer "F.Cu") (net {id}))"#);
        }
    }
    /// Switched on, `U1` being a processor that the test plays.
    fn on(&self, real: bool) -> Fabric {
        linked::register();
        let mut nets = String::new();
        for (index, net) in self.nets.iter().enumerate() {
            nets += &format!(r#"(net {index} "{net}")"#);
        }
        let (height, thick) = (self.height, self.height + 0.07);
        let text = format!(
            r#"(kicad_pcb (version 20241229) (general (thickness {thick})) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) {nets}
            (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035)) (layer "dielectric 1" (type "core")
            (thickness {height}) (epsilon_r 4.4) (loss_tangent 0.02)) (layer "B.Cu" (type "copper") (thickness 0.035))))
            (zone (net 1) (net_name "GND") (layer "B.Cu") (polygon (pts (xy -20 -60) (xy 420 -60) (xy 420 60) (xy -20 60)))
            (filled_polygon (layer "B.Cu") (pts (xy -20 -60) (xy 420 -60) (xy 420 60) (xy -20 60)))) {} )"#,
            self.items
        );
        let layout = Layout::parse(&text).unwrap();
        let spec = BoardSpec {
            name: "drawn".into(),
            processors: vec!["U1".into()],
            nets: self.nets[1..].to_vec(),
            parts: self.parts.clone(),
            faults: Vec::new(),
        };
        let mut fabric = Fabric::new(&spec, linked::model).unwrap();
        for (net, volts) in [("GND", 0.0), ("VCC", 3.3)] {
            let pin = pin(&fabric, "U1", net);
            fabric.drive(pin, volts, 0.05);
        }
        if real {
            let signals = Circuit::new(&spec, &fabric, &BTreeMap::new()).signals(&layout);
            fabric.lay(Some(Box::new(signals)));
        }
        fabric.advance_to(1_000_000);
        fabric
    }
}
fn pin(fabric: &Fabric, part: &str, role: &str) -> PinId {
    fabric.pin_of(fabric.part(part).unwrap(), role).unwrap()
}
fn is_told(fabric: &Fabric, kind: Kind, about: &str) -> bool {
    fabric.findings().iter().any(|finding| finding.kind == kind && finding.is_about(about))
}

/// A flash chip at the end of a clock line of 30 cm, with a resistor right behind the driver.
fn flash(ohms: f64) -> Drawing {
    let mut board = Drawing::new(1.5);
    board.part(
        "U1",
        "MCU",
        json!({}),
        &[
            ("GND", "GND", 0.0, -10.0),
            ("VCC", "VCC", 0.0, -5.0),
            ("CK", "CK_A", 0.0, 0.0),
            ("DO", "MOSI", 0.0, 10.0),
            ("DI", "MISO", 0.0, 20.0),
            ("CS", "CS", 0.0, 30.0),
        ],
    );
    board.part("R1", "Resistor", json!({ "ohms": ohms }), &[("1", "CK_A", 2.0, 0.0), ("2", "CK", 3.0, 0.0)]);
    let x = 300.0;
    let pads = [
        ("CS", "CS", x, 30.0),
        ("DO", "MISO", x, 20.0),
        ("WP", "VCC", x + 5.0, 1.0),
        ("GND", "GND", x + 5.0, 2.0),
        ("DI", "MOSI", x, 10.0),
        ("CLK", "CK", x, 0.0),
        ("HOLD", "VCC", x + 5.0, 3.0),
        ("VCC", "VCC", x + 5.0, 4.0),
    ];
    board.part("U2", "W25Q128", json!({}), &pads);
    board.track("CK_A", &[(0.0, 0.0), (2.0, 0.0)]);
    board.track("CK", &[(3.0, 0.0), (x, 0.0)]);
    board.track("MOSI", &[(0.0, 10.0), (x, 10.0)]);
    board.track("MISO", &[(0.0, 20.0), (x, 20.0)]);
    board.track("CS", &[(0.0, 30.0), (x, 30.0)]);
    board
}
/// Asks the flash chip for its identification.
fn identify(fabric: &mut Fabric, driver_ohms: f64, hz: u32) -> Vec<u8> {
    let [cs, sck, mosi, miso] = ["CS", "CK", "DO", "DI"].map(|role| pin(fabric, "U1", role));
    fabric.drive(cs, 3.3, 30.0);
    fabric.drive(sck, 0.0, driver_ohms);
    fabric.drive(mosi, 0.0, driver_ohms);
    fabric.advance_to(fabric.now() + 100_000);
    fabric.drive(cs, 0.0, 30.0);
    let mut answer = Vec::new();
    for byte in [0x9F, 0, 0, 0] {
        answer.push(fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), byte, hz, 0));
        fabric.advance_to(fabric.now() + 1_000);
    }
    fabric.drive(cs, 3.3, 30.0);
    answer.split_off(1)
}
const JEDEC: [u8; 3] = [0xEF, 0x40, 0x18];

#[test]
fn a_long_clock_line_without_a_resistor_clocks_a_flash_chip_twice() {
    let (strong, hz) = (10.0, 10_000_000);
    let bare = flash(0.1);
    assert_eq!(identify(&mut bare.on(false), strong, hz), JEDEC, "ideal wires");
    let mut fabric = bare.on(true);
    assert_ne!(identify(&mut fabric, strong, hz), JEDEC);
    assert!(is_told(&fabric, Kind::Signal, "U2") && is_told(&fabric, Kind::Signal, "CK"));
    // the resistor takes the reflection up
    let mut fabric = flash(100.0).on(true);
    assert_eq!(identify(&mut fabric, strong, hz), JEDEC);
    assert!(!is_told(&fabric, Kind::Signal, "U2"));
    // and so does a weak output
    assert_eq!(identify(&mut bare.on(true), 80.0, hz), JEDEC);
}

#[test]
fn data_that_have_a_long_way_come_too_late_at_a_high_clock() {
    // there and back it is 60 cm, almost 4 ns; at 80 MHz half a period is 6 ns, and chip and master need most of it
    let board = flash(100.0);
    assert_eq!(identify(&mut board.on(true), 20.0, 10_000_000), JEDEC);
    assert_eq!(identify(&mut board.on(false), 20.0, 80_000_000), JEDEC, "ideal wires");
    let mut fabric = board.on(true);
    assert_ne!(identify(&mut fabric, 20.0, 80_000_000), JEDEC);
    assert!(is_told(&fabric, Kind::Signal, "U2"));
}

/// Two wires of 25 cm beside each other with this gap; the second one is an input with a pull-up resistor.
fn beside(gap: f64, driven: bool) -> usize {
    let mut board = Drawing::new(1.5);
    let y = 0.2 + gap;
    let pins = [
        ("GND", "GND", 0.0, -10.0),
        ("VCC", "VCC", 0.0, -5.0),
        ("LOUD", "LOUD", 0.0, 0.0),
        ("QUIET", "QUIET", 250.0, y),
        ("END", "LOUD", 250.0, 0.0),
    ];
    board.part("U1", "MCU", json!({}), &pins);
    let up = if driven { 30.0 } else { 100_000.0 };
    board.part("R1", "Resistor", json!({ "ohms": up }), &[("1", "QUIET", 0.0, y), ("2", "VCC", 0.0, y + 3.0)]);
    board.track("LOUD", &[(0.0, 0.0), (250.0, 0.0)]);
    board.track("QUIET", &[(0.0, y), (250.0, y)]);
    let mut fabric = board.on(true);
    let (loud, quiet) = (pin(&fabric, "U1", "LOUD"), pin(&fabric, "U1", "QUIET"));
    fabric.drive(loud, 3.3, 80.0);
    fabric.advance_to(fabric.now() + 1_000_000);
    assert_eq!(fabric.level(quiet), Level::High);
    fabric.take_events(fabric.part("U1").unwrap());
    fabric.drive(loud, 0.0, 80.0);
    fabric.advance_to(fabric.now() + 1_000_000);
    let events = fabric.take_events(fabric.part("U1").unwrap());
    let count = events.iter().filter(|event| matches!(event, PinEvent::Level { pin, .. } if *pin == quiet)).count();
    assert_eq!(count > 0, is_told(&fabric, Kind::Signal, "QUIET"));
    count
}

#[test]
fn an_edge_gets_over_to_a_wire_beside_it() {
    // down and up again, once or more
    let seen = beside(0.15, false);
    assert!(seen >= 2 && seen % 2 == 0, "{seen}");
    assert_eq!(beside(6.0, false), 0);
    assert_eq!(beside(0.15, true), 0);
}

/// An open wire that a resistor pulls up, with 100 pF at it.
fn pulled(ohms: f64, baud: u32) -> Option<u8> {
    let mut board = Drawing::new(1.5);
    let pins = [("GND", "GND", 0.0, -10.0), ("VCC", "VCC", 0.0, -5.0), ("TX", "TX", 0.0, 0.0), ("RX", "TX", 50.0, 0.0)];
    board.part("U1", "MCU", json!({}), &pins);
    board.part("R1", "Resistor", json!({ "ohms": ohms }), &[("1", "TX", 10.0, 0.0), ("2", "VCC", 10.0, 3.0)]);
    board.part("C1", "Capacitor", json!({ "farads": 100e-12 }), &[("1", "TX", 20.0, 0.0), ("2", "GND", 20.0, 3.0)]);
    board.track("TX", &[(0.0, 0.0), (10.0, 0.0), (20.0, 0.0), (50.0, 0.0)]);
    let mut fabric = board.on(true);
    let (tx, rx) = (pin(&fabric, "U1", "TX"), pin(&fabric, "U1", "RX"));
    fabric.release(tx);
    fabric.advance_to(fabric.now() + 1_000_000);
    fabric.send_serial(tx, SerialByte::new(0x55, baud));
    let events = fabric.take_events(fabric.part("U1").unwrap());
    events.iter().find_map(|event| match event {
        PinEvent::Serial { pin, byte, .. } if *pin == rx => Some(byte.value),
        _ => None,
    })
}

#[test]
fn a_weak_pull_up_is_too_slow_for_fast_characters() {
    // 100 kΩ and 110 pF are 11 µs, and half of the way up takes 0.7 of it: too much for bits of 8.7 µs, fine for 104 µs
    assert_eq!(pulled(100_000.0, 9_600), Some(0x55));
    assert_eq!(pulled(100_000.0, 115_200), Some(0));
    assert_eq!(pulled(4_700.0, 115_200), Some(0x55));
}

/// A flash chip 12 cm from its supply, with or without a capacitor beside it, and something in it that suddenly takes half an ampere.
/// Whether it went through that, and the lowest voltage that was seen at its pin.
fn burst(farads: Option<f64>, real: bool) -> (bool, f64) {
    let mut board = Drawing::new(1.5);
    board.part(
        "U1",
        "MCU",
        json!({ "source_nh": 60.0 }),
        &[("GND", "GND", 0.0, -3.0), ("VCC", "VCC", 0.0, 0.0), ("CS", "CS", 0.0, 20.0)],
    );
    let x = 120.0;
    let pads = [
        ("VCC", "VCC", x, 0.0),
        ("GND", "GND", x, 2.0),
        ("CS", "CS", x, 20.0),
        ("CLK", "N1", x, 5.0),
        ("DI", "N2", x, 6.0),
        ("DO", "N3", x, 7.0),
    ];
    board.part("U2", "W25Q128", json!({}), &pads);
    if let Some(farads) = farads {
        board.part("C1", "Capacitor", json!({ "farads": farads }), &[("1", "VCC", x - 1.0, 0.0), ("2", "GND", x - 1.0, 1.0)]);
    }
    board.track("VCC", &[(0.0, 0.0), (x, 0.0)]);
    board.track("CS", &[(0.0, 20.0), (x, 20.0)]);
    for y in [-3.0, 1.0, 2.0] {
        let x = if y < 0.0 {
            0.0
        } else if y < 1.5 {
            x - 1.0
        } else {
            x
        };
        board.items += &format!(r#"(via (at {x} {y}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#);
    }
    let mut fabric = board.on(real);
    let supply = pin(&fabric, "U2", "VCC");
    let powered = |fabric: &Fabric| fabric.describe()["parts"]["U2"]["powered"] == json!(true);
    assert!(powered(&fabric));
    fabric.load(supply, 0.5);
    let (start, mut held, mut lowest) = (fabric.now(), true, f64::INFINITY);
    for step in 1..=200 {
        fabric.advance_to(start + step * 50);
        held &= powered(&fabric);
        lowest = lowest.min(fabric.volts(supply).unwrap());
    }
    fabric.advance_to(start + 1_000_000);
    assert!(powered(&fabric), "it comes back");
    assert_eq!(!held, is_told(&fabric, Kind::Power, "U2"));
    (held, lowest)
}

#[test]
fn a_chip_without_a_capacitor_loses_its_supply_when_it_takes_more() {
    assert!(burst(None, false).0, "ideal wires");
    let (held, lowest) = burst(None, true);
    assert!(!held && lowest < 2.3, "{lowest}");
    assert!(burst(Some(10e-6), true).0);
}

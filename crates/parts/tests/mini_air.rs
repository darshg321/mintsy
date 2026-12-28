//! The real board as the importer reads it, without firmware. Skipped where the project or `kicad-cli` is missing.
mod common;
use board::{BoardSpec, Fabric};
use common::{close, codes, message, volts};
use std::path::Path;

fn load(file: &str) -> Option<BoardSpec> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards/mini-air").join(file);
    linked::register();
    match kicad::load_board(&path, kicad::Source::Schematic, &[]) {
        Ok(loaded) => Some(loaded.spec),
        Err(error) => {
            // a library or model that is missing is no reason to skip
            let text = format!("{error:#}");
            assert!(text.contains("does not exist"), "{text}");
            println!("skipped: {text}");
            None
        }
    }
}
fn settle(spec: &BoardSpec) -> Fabric {
    let mut fabric = Fabric::new(spec, linked::model).expect("board builds");
    fabric.advance_to(100_000_000);
    fabric
}
fn without(spec: &BoardSpec, reference: &str) -> BoardSpec {
    let mut spec = spec.clone();
    spec.parts.retain(|p| p.reference != reference);
    spec
}
fn is_dead(fabric: &Fabric, net: &str) -> bool {
    volts(fabric, net).is_none_or(|v| v.abs() < 0.01)
}

#[test]
fn rails_come_up_from_every_source() {
    let Some(spec) = load("board.toml") else { return };
    for (fabric, five) in [(settle(&spec), 4.946), (settle(&without(&spec, "USB1")), 4.946)] {
        assert!(close(volts(&fabric, "+BATT"), 8.0, 0.01), "{:?}", volts(&fabric, "+BATT"));
        assert!(close(volts(&fabric, "+5V"), five, 0.005), "{:?}", volts(&fabric, "+5V"));
        assert!(close(volts(&fabric, "+3.3V"), 3.3, 0.005) && close(volts(&fabric, "/ICM_3V3"), 3.3, 0.005));
        assert_eq!(codes(&fabric), ["limits"], "only the known issue A1, C11 on the battery");
    }

    let usb = settle(&without(&spec, "BAT1"));
    // the 1N5819WS drops 0.30 V at 100 mA: page 2 of its datasheet
    assert!(close(volts(&usb, "+5V"), 4.68, 0.03), "{:?}", volts(&usb, "+5V"));
    assert!(close(volts(&usb, "+3.3V"), 3.3, 0.005) && close(volts(&usb, "/ICM_3V3"), 3.3, 0.005));
    assert!(is_dead(&usb, "+BATT"));
    assert!(usb.findings().is_empty(), "{:#?}", usb.findings());
}

/// Everything is pulled out and put back, in both orders, and the capacitors on signal wires come to rest.
#[test]
fn dark_and_back() {
    let Some(spec) = load("board.toml") else { return };
    let mut fabric = settle(&spec);
    for order in [["USB1", "BAT1"], ["BAT1", "USB1"]] {
        for on in [false, true] {
            for plug in order {
                fabric.plug(plug, on).unwrap_or_else(|why| panic!("{why}"));
                fabric.advance_to(fabric.now() + 30_000_000);
            }
            assert_eq!(is_dead(&fabric, "+3.3V"), !on);
        }
    }
}

#[test]
fn a_reversed_battery_only_kills_the_esc() {
    let Some(mut spec) = load("board.toml") else { return };
    for pin in spec.parts.iter_mut().filter(|p| p.reference == "BAT1").flat_map(|p| &mut p.pins) {
        pin.name = if pin.name == "POS" { "NEG".into() } else { "POS".into() };
    }
    let fabric = settle(&without(&spec, "USB1"));
    for net in ["+BATT", "+5V", "+3.3V", "/ICM_3V3"] {
        assert!(is_dead(&fabric, net), "{net}: {:?}", volts(&fabric, net));
    }
    // the pin of the microcontroller that measures the battery gets -8 V through its divider; that chip is not here
    assert_eq!(codes(&fabric), ["limits"], "{:#?}", fabric.findings());
    assert!(message(&fabric, "limits").contains("ESC1"));
}

#[test]
fn the_straight_esc_cable_shorts_the_battery() {
    let Some(spec) = load("straight-esc-cable.toml") else { return };
    let fabric = settle(&spec);
    assert_eq!(codes(&fabric), ["power"], "{:#?}", fabric.findings());
    let text = message(&fabric, "power");
    assert!(text.contains("BAT1") && text.contains("both wired to GND"), "{text}");
    assert!(is_dead(&fabric, "+BATT"));
}

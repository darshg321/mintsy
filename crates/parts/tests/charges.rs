//! Capacitors on signal wires, against what the formulas say.
mod common;
use board::{Fabric, Level, Ns, PinEvent};
use common::{board, close, events, pin, volts};
use serde_json::json;

const US: Ns = 1_000;
const MS: Ns = 1_000 * US;

const MCU: &str = "U4 MCU VSS=GND VDD=+3V3 PA0=/A PA1=/B";
const SUPPLY: &str = "BAT1 Battery POS=+3V3 NEG=GND volts:3.3 ohms:0.02";

fn wait(fabric: &mut Fabric, time: Ns) {
    fabric.advance_to(fabric.now() + time);
}
/// A voltage that goes from one value to another with this time constant.
fn on_its_way(from: f64, to: f64, times: f64) -> f64 {
    to + (from - to) * (-times).exp()
}

/// The usual circuit at a reset pin: 10 k and 1 uF, 10 ms.
#[test]
fn a_reset_pin_rises_slowly() {
    let mut fabric = board(&[MCU, SUPPLY, "R1 Resistor 1=+3V3 2=/A ohms:10e3", "C1 Capacitor 1=/A 2=GND farads:1e-6"]);
    assert!(close(volts(&fabric, "/A"), 0.0, 0.01), "{:?}", volts(&fabric, "/A"));
    events(&mut fabric);
    for (time, times) in [(5, 0.5), (5, 1.0), (10, 2.0), (30, 5.0)] {
        wait(&mut fabric, time * MS);
        // it moves in steps of a tenth of a volt or less
        let expected = on_its_way(0.0, 3.3, times);
        assert!(close(volts(&fabric, "/A"), expected, 0.11), "{times}: {:?} for {expected}", volts(&fabric, "/A"));
    }
    wait(&mut fabric, 100 * MS);
    assert!(close(volts(&fabric, "/A"), 3.3, 2e-3), "{:?}", volts(&fabric, "/A"));
    // the pin takes it for high from 2.0 V on, which is after 9.3 ms
    let high = events(&mut fabric).into_iter().find_map(|event| match event {
        PinEvent::Level { level: Level::High, at, .. } => Some(at),
        _ => None,
    });
    let expected = 10e-3 * (3.3_f64 / (3.3 - 2.0)).ln() * 1e9;
    assert!(high.is_some_and(|at| (at as f64 / expected - 1.0).abs() < 0.1), "{high:?} for {expected}");
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

/// A pin charges a capacitor through a resistor and lets go. The wire stays where it is, as long as only insulation is on it.
#[test]
fn a_wire_keeps_its_voltage() {
    let mut fabric = board(&[MCU, SUPPLY, "R1 Resistor 1=/A 2=/B ohms:10e3", "C1 Capacitor 1=/B 2=GND farads:1e-7"]);
    let output = pin(&fabric, "PA0");
    assert_eq!(fabric.level(output), Level::Floating, "nothing has ever charged it");
    fabric.drive(output, 3.3, 30.0);
    wait(&mut fabric, 100 * US);
    assert!(close(volts(&fabric, "/B"), on_its_way(0.0, 3.3, 0.1), 0.05), "{:?}", volts(&fabric, "/B"));
    wait(&mut fabric, 100 * MS);
    fabric.release(output);
    wait(&mut fabric, US);
    assert_eq!(fabric.level(output), Level::High);
    wait(&mut fabric, 100 * MS);
    assert_eq!(fabric.level(output), Level::High);
    // with a pull-down in the pin it goes down with 60 k and 0.1 uF
    fabric.drive(output, 0.0, 50e3);
    wait(&mut fabric, 6 * MS);
    assert!(close(volts(&fabric, "/B"), on_its_way(3.3, 0.0, 1.0), 0.11), "{:?}", volts(&fabric, "/B"));
    // a strong output takes it along, through the resistor
    fabric.drive(output, 3.3, 30.0);
    wait(&mut fabric, 10 * MS);
    assert!(close(volts(&fabric, "/B"), 3.3, 5e-3), "{:?}", volts(&fabric, "/B"));
}

/// An output of thirty ohms has the capacitor full before anybody looks.
#[test]
fn a_strong_output_does_not_wait() {
    let mut fabric = board(&[MCU, SUPPLY, "C1 Capacitor 1=/A 2=GND farads:1e-7"]);
    let output = pin(&fabric, "PA0");
    for level in [3.3, 0.0, 3.3] {
        fabric.drive(output, level, 30.0);
        assert!(close(volts(&fabric, "/A"), level, 1e-3), "{:?}", volts(&fabric, "/A"));
    }
    wait(&mut fabric, 10 * MS);
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

/// Two on one wire are one, to whichever supply they go. Two stages one after the other are slower than each: the second one is at
/// 62.8 % after three times RC (the poles are at 0.382 and 2.618).
#[test]
fn several_capacitors() {
    let mut fabric = board(&[
        MCU,
        SUPPLY,
        "R1 Resistor 1=+3V3 2=/A ohms:10e3",
        "C1 Capacitor 1=/A 2=GND farads:5e-7",
        "C2 Capacitor 1=+3V3 2=/A farads:5e-7",
    ]);
    wait(&mut fabric, 10 * MS);
    assert!(close(volts(&fabric, "/A"), on_its_way(0.0, 3.3, 1.0), 0.11), "{:?}", volts(&fabric, "/A"));
    let mut fabric = board(&[
        MCU,
        SUPPLY,
        "R1 Resistor 1=+3V3 2=/A ohms:10e3",
        "C1 Capacitor 1=/A 2=GND farads:1e-7",
        "R2 Resistor 1=/A 2=/B ohms:10e3",
        "C2 Capacitor 1=/B 2=GND farads:1e-7",
    ]);
    wait(&mut fabric, 3 * MS);
    assert!(close(volts(&fabric, "/B"), 3.3 * 0.628, 0.15), "{:?}", volts(&fabric, "/B"));
    wait(&mut fabric, 30 * MS);
    assert!(close(volts(&fabric, "/B"), 3.3, 5e-3), "{:?}", volts(&fabric, "/B"));
}

/// A button that bounces for milliseconds is heard once behind 10 k and 1 uF... on its way up. On its way down it shorts the capacitor.
#[test]
fn a_button_that_bounces() {
    let mut fabric = board(&[
        MCU,
        SUPPLY,
        "R1 Resistor 1=+3V3 2=/A ohms:10e3",
        "C1 Capacitor 1=/A 2=GND farads:1e-6",
        "SW1 Switch 1=/A 2=GND",
    ]);
    fabric.set("SW1", "bounce", &json!(true)).unwrap_or_else(|why| panic!("{why}"));
    wait(&mut fabric, 100 * MS);
    fabric.set("SW1", "closed", &json!(true)).unwrap_or_else(|why| panic!("{why}"));
    wait(&mut fabric, 100 * MS);
    events(&mut fabric);
    fabric.set("SW1", "closed", &json!(false)).unwrap_or_else(|why| panic!("{why}"));
    wait(&mut fabric, 100 * MS);
    let edges =
        events(&mut fabric).into_iter().filter(|event| matches!(event, PinEvent::Level { level: Level::High, .. })).count();
    assert_eq!(edges, 1);
}

/// Without its supply a wire with a pull-up has nothing that could hold it, and the capacitor does not feed the board. It starts empty
/// when the supply is back.
#[test]
fn a_charge_feeds_nobody() {
    let mut fabric = board(&[MCU, SUPPLY, "R1 Resistor 1=+3V3 2=/A ohms:10e3", "C1 Capacitor 1=/A 2=GND farads:1e-6"]);
    wait(&mut fabric, 100 * MS);
    fabric.set("BAT1", "connected", &json!(false)).unwrap_or_else(|why| panic!("{why}"));
    wait(&mut fabric, MS);
    for net in ["+3V3", "/A"] {
        assert!(volts(&fabric, net).is_none_or(|volts| volts < 0.05), "{net}: {:?}", volts(&fabric, net));
    }
    fabric.set("BAT1", "connected", &json!(true)).unwrap_or_else(|why| panic!("{why}"));
    wait(&mut fabric, 10 * MS);
    assert!(close(volts(&fabric, "/A"), on_its_way(0.0, 3.3, 1.0), 0.11), "{:?}", volts(&fabric, "/A"));
}

/// A diode charges it to a forward voltage below the peak and does not take it back.
#[test]
fn a_diode_holds_the_peak() {
    let mut fabric = board(&[
        MCU,
        SUPPLY,
        "R1 Resistor 1=/A 2=/X ohms:1e3",
        "D1 Diode A=/X K=/B vf:0.3",
        "C1 Capacitor 1=/B 2=GND farads:1e-7",
    ]);
    let output = pin(&fabric, "PA0");
    fabric.drive(output, 3.3, 30.0);
    wait(&mut fabric, 10 * MS);
    assert!(close(volts(&fabric, "/B"), 3.0, 0.02), "{:?}", volts(&fabric, "/B"));
    fabric.drive(output, 0.0, 30.0);
    wait(&mut fabric, 10 * MS);
    assert!(close(volts(&fabric, "/B"), 3.0, 0.02), "{:?}", volts(&fabric, "/B"));
}

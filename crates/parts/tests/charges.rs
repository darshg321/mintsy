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

/// Behind a megohm the insulation is no longer nothing against it: the charge runs off through that, a gigohm, in 100 s.
#[test]
fn a_wire_that_nothing_holds() {
    let mut fabric = board(&[MCU, SUPPLY, "R1 Resistor 1=/A 2=/B ohms:1e6", "C1 Capacitor 1=/B 2=GND farads:1e-7"]);
    let output = pin(&fabric, "PA0");
    fabric.drive(output, 3.3, 30.0);
    wait(&mut fabric, 2_000 * MS);
    assert!(close(volts(&fabric, "/B"), 3.3, 0.01), "{:?}", volts(&fabric, "/B"));
    fabric.release(output);
    wait(&mut fabric, 20_000 * MS);
    assert!(close(volts(&fabric, "/B"), on_its_way(3.3, 0.0, 0.2), 0.11), "{:?}", volts(&fabric, "/B"));
}

/// A supply that only a resistor feeds takes from a charge, but gets nothing from it. So the circuit bends where the wire is as high as
/// the supply, and the wire comes to rest there from both sides.
#[test]
fn a_weak_supply_behind_the_wire() {
    let mut fabric = board(&[
        MCU,
        "BAT1 Battery POS=+5V NEG=GND volts:5 ohms:0.02",
        "R1 Resistor 1=+5V 2=+3V3 ohms:10e3",
        "R2 Resistor 1=+3V3 2=GND ohms:10e3",
        "R3 Resistor 1=+3V3 2=/A ohms:10e3",
        "C1 Capacitor 1=/A 2=GND farads:1e-7",
    ]);
    let output = pin(&fabric, "PA0");
    for level in [0.0, 5.0, 2.501, 2.499] {
        fabric.drive(output, level, 30.0);
        wait(&mut fabric, MS);
        fabric.release(output);
        wait(&mut fabric, 20 * MS);
        assert!(close(volts(&fabric, "/A"), 2.5, 0.01), "{level}: {:?}", volts(&fabric, "/A"));
        assert!(close(volts(&fabric, "+3V3"), 2.5, 0.01), "{level}: {:?}", volts(&fabric, "+3V3"));
    }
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

/// The capacitor does not feed a board whose supply is gone: its own capacitors are a thousand times larger. What is in it runs off through
/// the pull-up into the dead supply, and it goes on from there when that is back.
#[test]
fn a_charge_feeds_nobody() {
    let mut fabric = board(&[MCU, SUPPLY, "R1 Resistor 1=+3V3 2=/A ohms:10e3", "C1 Capacitor 1=/A 2=GND farads:1e-6"]);
    wait(&mut fabric, 100 * MS);
    fabric.set("BAT1", "connected", &json!(false)).unwrap_or_else(|why| panic!("{why}"));
    wait(&mut fabric, 5 * MS);
    assert!(volts(&fabric, "+3V3").is_none_or(|volts| volts < 0.05), "{:?}", volts(&fabric, "+3V3"));
    let left = on_its_way(3.3, 0.0, 0.5);
    assert!(close(volts(&fabric, "/A"), left, 0.11), "{:?}", volts(&fabric, "/A"));
    fabric.set("BAT1", "connected", &json!(true)).unwrap_or_else(|why| panic!("{why}"));
    assert!(close(volts(&fabric, "/A"), left, 0.11), "{:?}", volts(&fabric, "/A"));
    wait(&mut fabric, 5 * MS);
    assert!(close(volts(&fabric, "/A"), on_its_way(left, 3.3, 0.5), 0.11), "{:?}", volts(&fabric, "/A"));
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

/// A regulator whose enable pin is charged through a resistor starts once, when that pin is high enough, whatever else hangs on the wire:
/// another regulator that is fed from the first one, or a resistor from the output that keeps it on.
#[test]
fn an_enable_pin_with_a_capacitor() {
    const LDO: &str = "Ldo IN=+5V OUT=+3V3 GND=GND EN=/A volts:3.3 enable_volts:1.2 disable_volts:0.4";
    let more: [&[&str]; 3] = [
        &[],
        &[
            "U3 Ldo IN=+3V3 OUT=+1V2 GND=GND EN=/A volts:1.2 enable_volts:1.2 disable_volts:0.4",
            "C3 Capacitor 1=+1V2 2=GND farads:1e-6",
        ],
        &["R2 Resistor 1=/A 2=+3V3 ohms:100e3"],
    ];
    for more in more {
        let regulator = format!("U2 {LDO}");
        let mut parts = vec![
            MCU,
            "J1 Battery POS=+5V NEG=GND volts:5 ohms:0.02",
            &regulator,
            "R1 Resistor 1=+5V 2=/A ohms:10e3",
            "C1 Capacitor 1=/A 2=GND farads:1e-6",
            "C2 Capacitor 1=+3V3 2=GND farads:1e-5",
        ];
        parts.extend(more);
        let mut fabric = board(&parts);
        let is_on = |fabric: &Fabric| volts(fabric, "+3V3").is_some_and(|volts| volts > 3.0);
        assert!(!is_on(&fabric), "{more:?}");
        let (mut came, mut changes) = (0, 0);
        for step in 0..500 {
            let before = is_on(&fabric);
            wait(&mut fabric, 100 * US);
            if is_on(&fabric) != before {
                changes += 1;
                came = step;
            }
        }
        assert_eq!(changes, 1, "{more:?}");
        // it goes on somewhere between what is low for sure and what is high for sure
        let after = |volts: f64| 10e-3 * (5.0_f64 / (5.0 - volts)).ln() / 100e-6;
        assert!((after(0.35)..after(1.35)).contains(&f64::from(came)), "{came} {more:?}");
        assert!(fabric.findings().is_empty(), "{more:?}: {:#?}", fabric.findings());
    }
}

/// A capacitor to the supply takes the wire up with it, the reset of old for chips that want a high one. When the supply goes, the wire does
/// not go far below ground.
#[test]
fn a_capacitor_to_the_supply() {
    let mut fabric = board(&[MCU, SUPPLY, "R1 Resistor 1=GND 2=/A ohms:10e3", "C1 Capacitor 1=/A 2=+3V3 farads:1e-6"]);
    assert!(close(volts(&fabric, "/A"), 3.3, 0.11), "{:?}", volts(&fabric, "/A"));
    wait(&mut fabric, 10 * MS);
    assert!(close(volts(&fabric, "/A"), on_its_way(3.3, 0.0, 1.0), 0.11), "{:?}", volts(&fabric, "/A"));
    wait(&mut fabric, 100 * MS);
    fabric.set("BAT1", "connected", &json!(false)).unwrap_or_else(|why| panic!("{why}"));
    assert!(volts(&fabric, "/A").is_some_and(|volts| volts > -0.6), "{:?}", volts(&fabric, "/A"));
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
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

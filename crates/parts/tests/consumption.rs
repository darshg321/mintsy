//! Currents of LEDs, regulators and chips as a meter shows them.
#![allow(clippy::unwrap_used)]
mod common;
use board::Fabric;
use common::{board, pin, state, volts};

const MS: u64 = 1_000_000;

/// 3.3 V from a stiff source, an MCU that is fed from it, and an LED behind 330 ohm: anode or cathode at the MCU.
fn led(to_ground: bool) -> Fabric {
    let ends = if to_ground {
        ["R1 Resistor 1=/IO 2=/A ohms:330", "D1 Led A=/A K=GND vf:2 ohms:15"]
    } else {
        ["R1 Resistor 1=/IO 2=/K ohms:330", "D1 Led A=VCC K=/K vf:2 ohms:15"]
    };
    let mut fabric = board(&["U4 MCU VDD=VCC GND=GND IO=/IO", "U9 MCU OUT=VCC GND=GND", ends[0], ends[1]]);
    let source = fabric.pin_of(fabric.part("U9").unwrap(), "OUT").unwrap();
    fabric.drive(source, 3.3, 0.05);
    let (io, supply) = (pin(&fabric, "IO"), pin(&fabric, "VDD"));
    fabric.feed(&[io], supply);
    fabric
}
fn milliamperes(fabric: &Fabric, part: &str) -> f64 {
    fabric.measure(part).unwrap().pins[0].amps * 1e3
}

/// A quarter of the time on is a quarter of the current, whether the average or every edge is on the wire. An average of
/// 0.8 V is no voltage at which an LED conducts, and still it glows on the bench.
#[test]
fn an_led_glows_with_the_duty_of_a_fast_pwm() {
    for to_ground in [true, false] {
        let mut fabric = led(to_ground);
        let io = pin(&fabric, "IO");
        fabric.drive(io, if to_ground { 3.3 } else { 0.0 }, 30.0);
        let full = milliamperes(&fabric, "D1");
        let expected = 1e3 * 1.3 / (330.0 + 15.0 + 30.0);
        assert!((full - expected).abs() < 0.01 * expected, "{full} mA instead of {expected}");
        fabric.drive(io, if to_ground { 3.3 * 0.25 } else { 3.3 * 0.75 }, 30.0);
        let dimmed = milliamperes(&fabric, "D1");
        assert!((dimmed - full / 4.0).abs() < 0.02 * full, "{to_ground}: {dimmed} mA of {full} mA");
        fabric.drive(io, if to_ground { 0.0 } else { 3.3 }, 30.0);
        assert!(milliamperes(&fabric, "D1").abs() < 1e-3);
    }
}

/// The same from the charge that has gone through it, for a PWM made of edges: 1 kHz, 25 percent.
#[test]
fn the_charge_through_an_led_tells_its_average_current() {
    let mut fabric = led(true);
    let io = pin(&fabric, "IO");
    fabric.drive(io, 3.3, 30.0);
    let full = milliamperes(&fabric, "D1");
    fabric.drive(io, 0.0, 30.0);
    let charge = |fabric: &Fabric| state(fabric, "D1")["coulombs"].as_f64().unwrap();
    let before = charge(&fabric);
    for period in 0..100 {
        fabric.advance_to(period * MS);
        fabric.drive(io, 3.3, 30.0);
        fabric.advance_to(period * MS + MS / 4);
        fabric.drive(io, 0.0, 30.0);
    }
    let average = (charge(&fabric) - before) / 0.1 * 1e3;
    assert!((average - full / 4.0).abs() < 0.01 * full, "{average} mA of {full} mA");
}

/// The current of an LED at an output is part of what the regulator gives, and a regulator takes its own share.
#[test]
fn a_regulator_takes_what_leds_and_itself_need() {
    let mut fabric = board(&[
        "BT1 Battery POS=/IN NEG=GND volts:5 ohms:0.05",
        "U1 Ldo IN=/IN OUT=VCC GND=GND volts:3.3 vin_max:12 quiescent_ua:5000",
        "U4 MCU VDD=VCC GND=GND IO=/IO",
        "R1 Resistor 1=/IO 2=/A ohms:330",
        "D1 Led A=/A K=GND vf:2 ohms:15",
    ]);
    let (io, supply) = (pin(&fabric, "IO"), pin(&fabric, "VDD"));
    fabric.feed(&[io], supply);
    fabric.advance_to(20 * MS);
    let battery = |fabric: &Fabric| -fabric.measure("BT1").unwrap().pins[0].amps * 1e3;
    assert!((battery(&fabric) - 5.0).abs() < 0.01, "{} mA", battery(&fabric));
    fabric.drive(io, 3.3, 30.0);
    fabric.advance_to(40 * MS);
    let led = milliamperes(&fabric, "D1");
    assert!(led > 3.0 && (battery(&fabric) - 5.0 - led).abs() < 0.01, "{} mA with an LED of {led} mA", battery(&fabric));
    // the supply goes, and the high output does not hold it up
    fabric.set("BT1", "connected", &serde_json::json!(false)).unwrap();
    assert!(volts(&fabric, "VCC").unwrap_or(0.0) < 0.01, "{:?}", volts(&fabric, "VCC"));
}

/// Typical figures of its datasheet: 43.1, 2.2 and 6.0 mA at three supply pins. The entry says so, no code does.
#[test]
fn a_chip_that_always_takes_the_same() {
    let mut fabric = board(&[
        "U4 MCU VCC=VCC GND=GND",
        "U1 AT7456E DVDD=VCC AVDD=VCC PVDD=VCC DGND=GND AGND=GND PGND=GND CS=/CS SCLK=/SCK SDIN=/DI SDOUT=/DO CLKIN=/X1 XFB=/X2 \
         VIN=/VI VOUT=/VO supply_dvdd_ua:43100 supply_avdd_ua:2200 supply_pvdd_ua:6000",
    ]);
    let source = pin(&fabric, "VCC");
    fabric.drive(source, 5.0, 0.01);
    let taken: f64 = fabric.measure("U1").unwrap().pins.iter().take(3).map(|pin| pin.amps * 1e3).sum();
    assert!((taken - 51.3).abs() < 0.1, "{taken} mA");
}

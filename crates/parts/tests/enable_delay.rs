//! Regulators whose enable pin comes slowly, or stops half way. Many boards bring their supplies up one after the other with a
//! resistor and a capacitor at this pin.
mod common;
use board::{Fabric, Kind};
use common::{board, close, volts};

const MS: u64 = 1_000_000;
/// On for sure from 1.3 V, off for sure below 0.3 V.
const LDO: &str = "U2 Ldo IN=/IN OUT=/OUT EN=/EN GND=GND volts:3.3 dropout:0.25 vin_min:2.0 vin_max:6.0 amps_max:0.6 enable_volts:1.3 disable_volts:0.3";

fn output(fabric: &Fabric) -> f64 {
    volts(fabric, "/OUT").unwrap_or(0.0)
}
fn unsure(fabric: &Fabric) -> bool {
    fabric.findings().iter().any(|finding| finding.kind == Kind::Level)
}

#[test]
fn a_capacitor_at_the_enable_pin_delays_a_regulator() {
    let mut fabric = board(&[
        "U4 MCU VSS=GND",
        "B1 Battery POS=/IN NEG=GND volts:5 ohms:0.15",
        "R3 Resistor 1=/IN 2=/EN ohms:10000",
        "C39 Capacitor 1=/EN 2=GND farads:1e-6",
        LDO,
        "R1 Resistor 1=/OUT 2=GND ohms:10",
    ]);
    fabric.advance_to(1_000 * MS);
    assert!(close(volts(&fabric, "/OUT"), 3.3, 0.05), "{} V", output(&fabric));
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

/// 0.33 A through 0.5 Ohm take 0.17 V from the supply when it starts, and the divider follows: 1.31 V become 1.27 V. A regulator
/// with one threshold would switch off again, and on again, for ever.
#[test]
fn a_supply_that_sags_does_not_switch_it_off_again() {
    let mut fabric = board(&[
        "U4 MCU VSS=GND",
        "B1 Battery POS=/IN NEG=GND volts:5 ohms:0.5",
        "R3 Resistor 1=/IN 2=/EN ohms:73800",
        "R4 Resistor 1=/EN 2=GND ohms:26200",
        LDO,
        "R1 Resistor 1=/OUT 2=GND ohms:10",
    ]);
    fabric.advance_to(100 * MS);
    assert!(close(volts(&fabric, "/OUT"), 3.3, 0.05), "{} V, {:#?}", output(&fabric), fabric.findings());
}

#[test]
fn between_its_thresholds_it_stays_as_it_is() {
    let mut fabric = board(&[
        "U4 MCU VSS=GND EN=/EN",
        "B1 Battery POS=/IN NEG=GND volts:5 ohms:0.01",
        LDO,
        "R1 Resistor 1=/OUT 2=GND ohms:100",
    ]);
    let enable = common::pin(&fabric, "EN");
    let mut now = 0;
    for (volts, on) in [(0.8, false), (1.4, true), (0.8, true), (0.2, false), (0.8, false)] {
        fabric.drive(enable, volts, 10.0);
        now += 10 * MS;
        fabric.advance_to(now);
        assert_eq!(output(&fabric) > 3.0, on, "{volts} V at its enable pin");
    }
}

/// On its way through the middle nothing is wrong; staying there is.
#[test]
fn only_a_voltage_that_stays_in_between_is_reported() {
    let mut fabric = board(&[
        "U4 MCU VSS=GND EN=/EN",
        "B1 Battery POS=/IN NEG=GND volts:5 ohms:0.01",
        "C39 Capacitor 1=/EN 2=GND farads:1e-6",
        LDO,
    ]);
    let enable = common::pin(&fabric, "EN");
    fabric.drive(enable, 0.8, 10.0);
    fabric.advance_to(300 * MS);
    assert!(!unsure(&fabric), "{:#?}", fabric.findings());
    fabric.advance_to(700 * MS);
    assert!(unsure(&fabric));
}

/// 4.7 uF and 100 uF keep some of the supply when its plug is pulled, and the input goes slowly through where a regulator would be off. That is how every
/// board ends; an input that stays there is a mistake.
#[test]
fn a_supply_that_goes_is_no_mistake_and_one_that_is_too_low_is() {
    const BUCK: &str = "U2 Buck VIN=/IN VOUT=/OUT FB=/FB GND=GND vref:0.8 vin_min:4.5 vin_max:18.0";
    let parts = |battery: &'static str| {
        [
            battery,
            BUCK,
            "R1 Resistor 1=/OUT 2=/FB ohms:31250",
            "R2 Resistor 1=/FB 2=GND ohms:10000",
            "C1 Capacitor 1=/IN 2=GND farads:100e-6",
            "R3 Resistor 1=/IN 2=GND ohms:20000",
        ]
    };
    let stays_off = |fabric: &Fabric| fabric.findings().iter().any(|finding| finding.message.contains("stays off"));
    let mut fabric = board(&parts("B1 Battery POS=/IN NEG=GND volts:12 ohms:0.05"));
    fabric.advance_to(100 * MS);
    fabric.plug("B1", false).unwrap();
    let mut between = 0;
    for ms in (200..12_000).step_by(100) {
        fabric.advance_to(ms * MS);
        between += u32::from(volts(&fabric, "/IN").is_some_and(|volts| (0.5..4.5).contains(&volts)));
    }
    assert!(between > 15 && !stays_off(&fabric), "{between}: {:#?}", fabric.findings());

    let mut fabric = board(&parts("B1 Battery POS=/IN NEG=GND volts:3.3 ohms:0.05"));
    fabric.advance_to(300 * MS);
    assert!(!stays_off(&fabric), "it may still be on its way");
    fabric.advance_to(1_000 * MS);
    assert!(stays_off(&fabric), "{:#?}", fabric.findings());
}

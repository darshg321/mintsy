//! A look at the board as a whole: supplies that leave parts dark, what follows from them, currents, power and heat.
#![allow(clippy::unwrap_used)]
mod common;
use board::{Fabric, Finding, Severity};
use common::{board, board_of, part, pin};
use serde_json::json;

const MS: u64 = 1_000_000;
/// 5 V from outside, a 3.3 V regulator, a flash chip on its output with its bus on the processor.
const BATTERY: &str = "BAT1 Battery POS=+5V NEG=GND volts:5 ohms:0.05";
const LDO: &str = "U2 Ldo IN=+5V OUT=+3V3 EN=+5V GND=GND volts:3.3 dropout:0.3 vin_min:2 vin_max:6";
const FLASH: &str = "U3 W25Q128 VCC=+3V3 GND=GND CS=/CS CLK=/SCK DI=/MOSI DO=/MISO WP=+3V3 HOLD=+3V3";
const MCU: &str = "U4 MCU VSS=GND PA4=/CS PA5=/SCK PA6=/MISO PA7=/MOSI";

/// Runs with a look every 100 ms, as the machine does.
fn run(fabric: &mut Fabric, ms: u64) {
    for _ in 0..ms / 100 {
        fabric.advance_to(fabric.now() + 100 * MS);
        fabric.inspect();
    }
}
/// The battery is a plug-in, as on a real board.
fn supplied(lines: &[&str]) -> Fabric {
    board(lines)
}
fn read_id(fabric: &mut Fabric) {
    let [cs, sck, miso, mosi] = ["PA4", "PA5", "PA6", "PA7"].map(|name| pin(fabric, name));
    fabric.drive(cs, 0.0, 30.0);
    fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), 0x9F, 1_000_000, 0);
    fabric.drive(cs, 3.3, 30.0);
}
fn found(fabric: &Fabric) -> Vec<(String, Option<usize>)> {
    fabric.findings().iter().map(|f| (f.brief(), f.cause)).collect()
}

#[test]
fn a_good_supply_is_no_finding() {
    let mut fabric = supplied(&[BATTERY, LDO, FLASH, MCU]);
    run(&mut fabric, 2_000);
    read_id(&mut fabric);
    assert_eq!(found(&fabric), []);
}

#[test]
fn a_dead_supply_is_told_once_and_explains_the_silence_behind_it() {
    // nothing feeds the regulator
    let mut fabric = supplied(&[&LDO.replace("+5V", "/VIN"), FLASH, MCU]);
    run(&mut fabric, 400);
    read_id(&mut fabric);
    assert_eq!(found(&fabric), [("silent U3 supply".to_owned(), None)], "too early to judge the supply");
    run(&mut fabric, 2_000);
    let supply = fabric.findings().iter().position(|f| f.brief() == "power U3 +3V3").unwrap();
    // not even a connector leads there, so nobody can feed it
    assert_eq!(fabric.findings()[supply].severity, Severity::Error);
    assert!(fabric.findings()[supply].message.contains("nothing supplies +3V3"), "{:#?}", fabric.findings());
    assert_eq!(fabric.findings()[0].cause, Some(supply), "{:#?}", fabric.findings());
    assert_eq!(fabric.findings().iter().filter(|f: &&Finding| f.nets == ["+3V3"]).count(), 1);
}

/// The regulator lacks its capacitor, and something shorts what comes out of it: two troubles at the same pin, and both are said.
#[test]
fn a_missing_capacitor_does_not_hide_a_short() {
    let asks = r#"capacitors:[{"at":"OUT","uf":10,"without":"oscillates"}]"#;
    let mut fabric = supplied(&[BATTERY, &format!("{LDO} amps_max:0.6 {asks}"), FLASH, MCU, "R1 Resistor 1=+3V3 2=GND ohms:0.2"]);
    run(&mut fabric, 1_000);
    let says = |words: &str| fabric.findings().iter().any(|finding| finding.message.contains(words));
    assert!(says("U2 has no capacitor at +3V3"), "{:#?}", fabric.findings());
    assert!(says("shorted or overloaded"), "{:#?}", fabric.findings());
}

/// What a plug does wrong from the first moment on is over when it is pulled out: it is not how the board is built.
#[test]
fn a_short_in_a_plug_ends_with_the_plug() {
    let short = board::PartSpec { external: true, ..part("J1 Resistor 1=+3V3 2=GND ohms:0.2") };
    let own = [BATTERY, &format!("{LDO} amps_max:0.6"), FLASH, MCU].map(part);
    let mut fabric = board_of(own.into_iter().chain([short]).collect());
    run(&mut fabric, 1_000);
    let shorted = |fabric: &Fabric| {
        let mut all = fabric.findings().iter();
        all.find(|finding| finding.message.contains("shorted or overloaded")).map(Finding::is_open)
    };
    assert_eq!(shorted(&fabric), Some(true), "{:#?}", fabric.findings());
    fabric.plug("J1", false).unwrap();
    run(&mut fabric, 5_000);
    assert_eq!(shorted(&fabric), Some(false), "{:#?}", fabric.findings());
}

#[test]
fn a_part_that_was_switched_off_is_only_mentioned() {
    let mut fabric = supplied(&[BATTERY, "SW1 Switch 1=+5V 2=/SW", &LDO.replace("+5V", "/SW"), FLASH, MCU]);
    fabric.set("SW1", "closed", &json!(true)).unwrap();
    run(&mut fabric, 1_000);
    assert_eq!(found(&fabric), []);
    fabric.set("SW1", "closed", &json!(false)).unwrap();
    run(&mut fabric, 1_000);
    assert!(fabric.findings().iter().all(|f| f.severity == Severity::Info), "{:#?}", fabric.findings());
}

#[test]
fn currents_power_and_heat_can_be_measured() {
    // 5 V over 100 ohm: 50 mA, 0.25 W in the resistor and nowhere else
    let fabric = supplied(&[BATTERY, "R1 Resistor 1=+5V 2=GND ohms:100"]);
    let resistor = fabric.measure("R1").unwrap();
    let close = |value: f64, wanted: f64| assert!((value - wanted).abs() < 0.002 * wanted.abs().max(0.01), "{value} {wanted}");
    close(resistor.pins[0].amps, 0.05);
    close(resistor.pins[1].amps, -0.05);
    close(resistor.watts, 0.25);
    assert!(resistor.celsius > 60.0 && fabric.measure("R9").is_none());
    let battery = fabric.measure("BAT1").unwrap();
    close(battery.pins[0].amps, -0.05);
    close(battery.watts, -0.25);

    // a regulator burns what it takes off: 5 V to 3.3 V at 100 mA
    let fabric = supplied(&[BATTERY, LDO, "R1 Resistor 1=+3V3 2=GND ohms:33"]);
    let regulator = fabric.measure("U2").unwrap();
    assert!((regulator.watts - 0.17).abs() < 0.01, "{regulator:#?}");
}

#[test]
fn a_part_that_burns_is_reported() {
    // half a watt more or less: 5 V over 100 ohm gets warm, over 10 ohm it is 2.5 W in a two-pin part
    for (ohms, wanted) in [(100, vec![]), (10, vec!["limits R1".to_owned()])] {
        let mut fabric = supplied(&[BATTERY, &format!("R1 Resistor 1=+5V 2=GND ohms:{ohms}")]);
        run(&mut fabric, 300);
        assert_eq!(fabric.findings().iter().map(Finding::brief).collect::<Vec<_>>(), wanted, "{ohms} ohm");
    }
}

/// Several rails are dead because one regulator does not start: that one is the cause of all of them, also two steps away.
#[test]
fn a_regulator_that_does_not_start_is_the_cause_of_every_dead_rail() {
    let mut fabric = supplied(&[
        "BAT1 Battery POS=/IN NEG=GND volts:3.7 ohms:0.05",
        "U5 Buck VIN=/IN VOUT=+5V EN=/IN GND=GND volts:5 vin_min:4.5 vin_max:28",
        LDO,
        FLASH,
        MCU,
        "U6 W25Q128 VCC=/V2 GND=GND CS=/CS2 CLK=/SCK DI=/MOSI DO=/MISO WP=/V2 HOLD=/V2",
        "U7 Ldo IN=+3V3 OUT=/V2 EN=+3V3 GND=GND volts:2.8 dropout:0.3 vin_min:2 vin_max:6",
    ]);
    run(&mut fabric, 2_000);
    let all = fabric.findings();
    let roots: Vec<String> = all.iter().filter(|f| f.cause.is_none()).map(Finding::brief).collect();
    assert_eq!(roots, ["power U5 its start"], "{all:#?}");
    for net in ["+3V3", "/V2"] {
        let dark = all.iter().find(|f| f.nets == [net]).unwrap();
        assert!(dark.cause.is_some(), "{dark:#?}");
    }
}

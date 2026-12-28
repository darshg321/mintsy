//! Linear chargers with one resistor, and resettable fuses, against their data sheets.
mod common;
use board::Fabric;
use common::{board, close, codes, message, state, volts};
use serde_json::json;

const S: u64 = 1_000_000_000;

/// A part line with the figures of a library entry; `variant` is the text that its `[[match]]` recognises.
fn with_figures(line: &str, entry: &str, variant: &str) -> String {
    let library = library::Library::built_in().expect("library");
    let index = library.entries().iter().position(|found| found.name == entry).expect("entry");
    let rule = library.rules().iter().find(|rule| rule.entry == index && format!("{:?}", rule.when).contains(variant));
    let rule = rule.unwrap_or_else(|| panic!("{entry} has no {variant}"));
    rule.params.iter().fold(line.into(), |line, (key, value)| format!("{line} {key}:{value}"))
}
fn figure(fabric: &Fabric, part: &str, key: &str) -> Option<f64> {
    state(fabric, part)[key].as_f64()
}
fn run(fabric: &mut Fabric, ns: u64) {
    fabric.advance_to(fabric.now() + ns);
}

/// The first typical application of the data sheet: two LEDs from the supply.
const AROUND: [&str; 6] = [
    "U4 MCU VSS=GND PA0=/CE",
    "P1 Battery POS=/IN NEG=GND volts:5 ohms:0.05",
    "R1 Resistor 1=/IN 2=/A1 ohms:1000",
    "D1 Led A=/A1 K=/CHRG vf:2",
    "R2 Resistor 1=/IN 2=/A2 ohms:1000",
    "D2 Led A=/A2 K=/STDBY vf:2",
];
const TP4056: &str = "U1 LinearCharger VCC=/IN BAT=/BAT GND=GND PROG=/PROG CE=/IN TEMP=GND CHRG=/CHRG STDBY=/STDBY";

fn bench(chip: &str, ohms: u32, cell: &str) -> Fabric {
    let chip = with_figures(chip, "TP4056", "TP4056");
    let resistor = format!("R3 Resistor 1=/PROG 2=GND ohms:{ohms}");
    let mut fabric = board(&[&AROUND[..], &[&chip, &resistor, cell]].concat());
    run(&mut fabric, S);
    fabric
}
fn lights(fabric: &Fabric) -> [bool; 2] {
    ["D1", "D2"].map(|led| state(fabric, led)["lit"] == json!(true))
}

#[test]
fn the_resistor_sets_the_current() {
    let cell = "BT1 LiPo POS=/BAT NEG=GND level:50 capacity_mah:2000";
    // electrical characteristics, IBAT
    for (ohms, amps) in [(1100, 1.0), (2200, 0.5), (10_000, 0.11)] {
        let fabric = bench(TP4056, ohms, cell);
        assert!(close(figure(&fabric, "U1", "charge_amps"), amps, amps * 0.02), "{ohms}: {}", state(&fabric, "U1"));
        let supply = figure(&fabric, "P1", "amps");
        assert!(close(supply, amps + 0.003, 0.02), "{ohms}: the supply gives it, not {supply:?}");
        assert_eq!(lights(&fabric), [true, false]);
        assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
    }
    // an empty cell gets 130 mA first
    let fabric = bench(TP4056, 1100, "BT1 Battery POS=/BAT NEG=GND volts:2.6 ohms:0.1");
    assert!(close(figure(&fabric, "U1", "charge_amps"), 0.13, 0.003), "{}", state(&fabric, "U1"));
    // 330 Ohm would be 3.3 A
    assert!(message(&bench(TP4056, 330, cell), "charger-resistor").contains("3.33 A"));
}

#[test]
fn it_charges_until_the_cell_is_full_and_lets_go_without_a_supply() {
    let mut fabric = bench(TP4056, 1100, "BT1 LiPo POS=/BAT NEG=GND level:50 capacity_mah:1000 speed:3600");
    let seconds = (1..20).find(|_| {
        run(&mut fabric, S / 2);
        lights(&fabric) == [false, true]
    });
    assert!(seconds.is_some_and(|s| s <= 6), "{seconds:?} half hours: {}", state(&fabric, "U1"));
    assert!(close(volts(&fabric, "/BAT"), 4.2, 0.04), "{:?}", volts(&fabric, "/BAT"));
    fabric.set("P1", "connected", &json!(false)).expect("setting");
    run(&mut fabric, S);
    assert_eq!(state(&fabric, "U1")["state"], json!("no supply"));
    assert!(volts(&fabric, "/IN").is_none_or(|v| v < 0.1), "the cell does not feed the input: {:?}", volts(&fabric, "/IN"));
}

#[test]
fn mistakes_around_a_charger_are_explained() {
    let cell = "BT1 LiPo POS=/BAT NEG=GND level:50 capacity_mah:2000";
    let run = |chip: &str| bench(chip, 1100, cell);
    let open = run(&TP4056.replace("PROG=/PROG", "PROG=/ELSEWHERE"));
    assert!(message(&open, "charger-resistor").contains("never charges"));
    assert_eq!(figure(&open, "U1", "charge_amps"), Some(0.0));
    let floating = run(&TP4056.replace("CE=/IN", "CE=/CE"));
    assert!(message(&floating, "charger-enable-floating").contains("floats"));
    let cold = run(&TP4056.replace("TEMP=GND", "TEMP=/IN"));
    assert!(message(&cold, "charger-temperature").contains("TEMP"));
    assert_eq!(figure(&cold, "U1", "charge_amps"), Some(0.0));
    let off = run(&TP4056.replace("CE=/IN", "CE=GND"));
    assert_eq!((figure(&off, "U1", "charge_amps"), lights(&off)), (Some(0.0), [false, false]));
}

#[test]
fn a_three_state_status_pin_drives_both_ways() {
    let chip = "U1 LinearCharger VCC=/IN BAT=/BAT GND=GND PROG=/PROG CHRG=/STAT";
    let bench = |variant: &str, level: u32| {
        let chip = with_figures(chip, "MCP73831", variant);
        let cell = format!("BT1 LiPo POS=/BAT NEG=GND level:{level} capacity_mah:1000 speed:3600");
        let mut fabric = board(&[AROUND[0], AROUND[1], &chip, "R3 Resistor 1=/PROG 2=GND ohms:2000", &cell]);
        run(&mut fabric, S / 20);
        let charging = (figure(&fabric, "U1", "charge_amps"), volts(&fabric, "/STAT"));
        run(&mut fabric, 10 * S);
        (charging, volts(&fabric, "/STAT"))
    };
    let ((amps, low), high) = bench("MCP73831T-2AC", 50);
    assert!(close(amps, 0.5, 0.01) && close(low, 0.0, 0.05) && close(high, 5.0, 0.05), "{amps:?} {low:?} {high:?}");
    // "an open-drain output on the MCP73832"
    let (_, high) = bench("MCP73832T-2AC", 90);
    assert_eq!(high, None);
}

#[test]
fn a_resettable_fuse_trips_and_recovers() {
    let bench = |load: f64| {
        let fuse = with_figures("F1 PtcFuse 1=/IN 2=/OUT", "MF-NSMF", "\"MF-NSMF020\"");
        let load = format!("R1 Resistor 1=/OUT 2=GND ohms:{load}");
        board(&["U4 MCU VSS=GND", "P1 Battery POS=/IN NEG=GND volts:5 ohms:0.01", &fuse, &load])
    };
    // MF-NSMF020: holds 0.2 A, trips from 0.46 A on, at 1 A within 0.6 s; 0.6 to 2.6 Ohm
    let mut calm = bench(25.0);
    run(&mut calm, 60 * S);
    assert!(close(volts(&calm, "/OUT"), 5.0 * 25.0 / 26.6, 0.02) && codes(&calm).is_empty(), "{:?}", volts(&calm, "/OUT"));
    let mut warm = bench(15.0); // 0.3 A
    run(&mut warm, 60 * S);
    assert_eq!(codes(&warm), ["fuse-near-trip"]);
    assert_eq!(state(&warm, "F1")["tripped"], json!(false));
    let mut hot = bench(3.4); // 1 A
    run(&mut hot, S / 2);
    assert_eq!(state(&hot, "F1")["tripped"], json!(false), "{}", state(&hot, "F1"));
    run(&mut hot, S / 5);
    assert_eq!(state(&hot, "F1")["tripped"], json!(true), "{}", state(&hot, "F1"));
    assert!(volts(&hot, "/OUT").is_some_and(|v| v < 0.6), "{:?}", volts(&hot, "/OUT"));
    assert!(message(&hot, "fuse-tripped").contains("0.46 A"));
    // it stays off until the supply goes away for a while
    run(&mut hot, 100 * S);
    assert_eq!(state(&hot, "F1")["tripped"], json!(true));
    hot.set("P1", "connected", &json!(false)).expect("setting");
    run(&mut hot, 10 * S);
    assert_eq!(state(&hot, "F1")["tripped"], json!(false));
}

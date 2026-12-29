//! The Mini-Air power tree, healthy and broken: battery or USB -> 5 V -> two 3.3 V regulators.
mod common;
use board::{Fabric, Severity};
use common::{board, close, codes, message, pin, powered, state, volts};
use serde_json::json;

/// Net and part names as on the board; values from its schematic, params from the datasheets.
const BOARD: [&str; 18] = [
    "U4 MCU VSS=GND VDD=+3.3V PA5=/ICM_SCK PA11=/DM PA12=/DP",
    "J1 Connector 1=GND 2=/VBAT_IN",
    "Q1 PMosfet G=GND S=+BATT D=/VBAT_IN vgs_th:0.9 rds_on:0.05 vgs_max:12",
    "U5 Buck VIN=+BATT VOUT=+5V SW=- FB=/FB EN=- GND=GND vref:0.596 vin_min:4.1 vin_max:28",
    "R4 Resistor 1=+5V 2=/FB ohms:10e3",
    "R5 Resistor 1=/FB 2=GND ohms:1370",
    "U9 UsbConnector VBUS=/VBUS VBUS=/VBUS DP=/DP DM=/DM CC1=/CC1 CC2=/CC2 GND=GND",
    "R1 Resistor 1=/CC2 2=GND ohms:5100",
    "R2 Resistor 1=/CC1 2=GND ohms:5100",
    "D4 Diode A=/VBUS K=+5V vf:0.35 amps_max:1",
    "U3 Ldo IN=+5V EN=+5V OUT=+3.3V GND=GND PG=- volts:3.3",
    "U8 Ldo IN=+5V EN=+5V OUT=/ICM_3V3 GND=GND PG=- volts:3.3",
    "R6 Resistor 1=+3.3V 2=/LED ohms:330",
    "D1 Led A=/LED K=GND vf:2.0 color:red",
    "U2 ICM42688P VDD=/ICM_3V3 VDDIO=/ICM_3V3 GND=GND CS=/ICM_CS SCLK=/ICM_SCK SDI=/ICM_SDI SDO=/ICM_SDO INT1=/INT1",
    "C1 Capacitor 1=+BATT 2=GND farads:22e-6 volts_max:25",
    "L1 Ferrite 1=+3.3V 2=/VDDA ohms:0.5",
    "R17 Resistor 1=+3.3V 2=/HOLD ohms:10e3",
];
const BATTERY: &str = "BAT1 Battery POS=/VBAT_IN NEG=GND volts:7.4 ohms:0.02";
const USB: &str = "PC1 UsbHost VBUS=/VBUS DP=/DP DM=/DM CC=/CC1 GND=GND";

fn mini_air(extra: &[&str]) -> Fabric {
    board(&[&BOARD[..], extra].concat())
}
/// The same with some lines replaced, matched by reference.
fn modified(changes: &[&str], extra: &[&str]) -> Fabric {
    let name = |line: &str| line.split(' ').next().map(str::to_string);
    let lines: Vec<&str> = BOARD
        .iter()
        .map(|line| changes.iter().copied().find(|c| name(c) == name(line)).unwrap_or(line))
        .filter(|line| !line.contains("REMOVED"))
        .collect();
    board(&[&lines[..], extra].concat())
}

#[test]
fn battery_powers_everything() {
    let mut fabric = mini_air(&[BATTERY]);
    assert!(close(volts(&fabric, "+BATT"), 7.4, 0.01), "{:?}", volts(&fabric, "+BATT"));
    assert!(close(volts(&fabric, "+5V"), 0.596 * (1.0 + 10e3 / 1370.0), 0.002), "{:?}", volts(&fabric, "+5V"));
    for rail in ["+3.3V", "/ICM_3V3", "/VDDA", "/HOLD"] {
        assert!(close(volts(&fabric, rail), 3.3, 0.002), "{rail}: {:?}", volts(&fabric, rail));
    }
    assert!(powered(&fabric, "U2"));
    assert_eq!(state(&fabric, "D1")["lit"], json!(true));
    assert!(close(state(&fabric, "D1")["milliamps"].as_f64(), 1.3 / 0.345, 0.05), "{}", state(&fabric, "D1"));
    assert_eq!(state(&fabric, "Q1")["on"], json!(true));
    assert_eq!(state(&fabric, "Q1")["body_diode"], json!(false));
    assert!(volts(&fabric, "/VBUS").is_none_or(|v| v.abs() < 0.01), "the Schottky keeps the battery off the USB port");
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
    fabric.set("BAT1", "connected", &json!(false)).expect("setting");
    assert!(!powered(&fabric, "U2"));
    assert_eq!(state(&fabric, "D1")["lit"], json!(false));
}

#[test]
fn usb_alone_powers_the_logic() {
    let mut fabric = mini_air(&[USB]);
    assert!(close(volts(&fabric, "+5V"), 4.65, 0.02), "{:?}", volts(&fabric, "+5V"));
    assert!(close(volts(&fabric, "+3.3V"), 3.3, 0.002));
    assert!(powered(&fabric, "U2"));
    assert_eq!(state(&fabric, "U5")["mode"], json!("off"));
    assert!(volts(&fabric, "+BATT").is_none_or(|v| v < 0.01), "{:?}", volts(&fabric, "+BATT"));
    assert!(close(volts(&fabric, "/CC1"), 0.417, 0.01) && close(volts(&fabric, "/CC2"), 0.0, 1e-6));
    assert_eq!(fabric.linked_pin(pin(&fabric, "PA12"), "UsbHost", "DP").map(|p| fabric.pin_label(p)), Some("PC1.DP".into()));
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
    fabric.set("PC1", "connected", &json!(false)).expect("setting");
    assert!(!powered(&fabric, "U2"));
}

#[test]
fn battery_and_usb_together_do_not_fight() {
    let mut fabric = mini_air(&[USB, BATTERY]);
    assert!(close(volts(&fabric, "+5V"), 4.946, 0.002), "{:?}", volts(&fabric, "+5V"));
    assert_eq!(state(&fabric, "D4")["conducting"], json!(false));
    fabric.set("BAT1", "connected", &json!(false)).expect("setting");
    assert!(close(volts(&fabric, "+5V"), 4.65, 0.02), "USB takes over: {:?}", volts(&fabric, "+5V"));
    fabric.set("BAT1", "connected", &json!(true)).expect("setting");
    fabric.set("PC1", "connected", &json!(false)).expect("setting");
    assert!(close(volts(&fabric, "+5V"), 4.946, 0.002));
    assert!(volts(&fabric, "/VBUS").is_none_or(|v| v.abs() < 0.01), "no phantom VBUS: {:?}", volts(&fabric, "/VBUS"));
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn a_reversed_battery_is_blocked_by_the_fet() {
    let fabric = mini_air(&["BAT1 Battery POS=GND NEG=/VBAT_IN volts:7.4"]);
    assert!(close(volts(&fabric, "/VBAT_IN"), -7.4, 0.01));
    assert!(volts(&fabric, "+BATT").is_none_or(|v| v.abs() < 0.01), "{:?}", volts(&fabric, "+BATT"));
    assert!(!powered(&fabric, "U2"));
    assert!(fabric.findings().is_empty(), "protected, so nothing to report: {:#?}", fabric.findings());
}

#[test]
fn a_reversed_battery_without_protection_destroys_things() {
    let fabric = modified(&["Q1 Resistor 1=/VBAT_IN 2=+BATT ohms:0.01"], &["BAT1 Battery POS=GND NEG=/VBAT_IN volts:7.4"]);
    assert!(message(&fabric, "limits").contains("+BATT: -"), "{:#?}", fabric.findings());
}

#[test]
fn one_cell_is_too_little_for_the_buck() {
    let mut fabric = mini_air(&["BAT1 Battery POS=/VBAT_IN NEG=GND volts:3.7"]);
    assert!(close(volts(&fabric, "+BATT"), 3.7, 0.01));
    assert!(volts(&fabric, "+5V").is_some_and(|v| v < 0.01));
    fabric.advance_to(1_000_000_000); // it stays like that
    let text = message(&fabric, "power");
    assert!(text.contains("U5") && text.contains("3.70 V") && text.contains("4.10 V"), "{text}");
    // a fresh cell starts it, and hysteresis keeps it going below the start voltage
    fabric.set("BAT1", "volts", &json!(4.2)).expect("setting");
    assert!(close(volts(&fabric, "+5V"), 4.2 / 1.08, 0.01), "{:?}", volts(&fabric, "+5V"));
    fabric.set("BAT1", "volts", &json!(3.7)).expect("setting");
    assert!(close(volts(&fabric, "+3.3V"), 3.3, 0.1));
    fabric.set("BAT1", "volts", &json!(3.5)).expect("setting");
    assert!(!powered(&fabric, "U2"));
}

#[test]
fn a_short_on_one_rail_takes_down_only_that_rail() {
    let fabric = mini_air(&[BATTERY, "R99 Resistor 1=+3.3V 2=GND ohms:0.01"]);
    assert!(volts(&fabric, "+3.3V").is_some_and(|v| v < 0.05));
    assert!(powered(&fabric, "U2"), "the gyro has its own regulator");
    assert_eq!(codes(&fabric), ["power"]);
    let text = message(&fabric, "power");
    assert!(text.contains("U3") && text.contains("+3.3V") && text.contains("R99"), "{text}");

    let mut fabric = mini_air(&[BATTERY, "R99 Resistor 1=+5V 2=GND ohms:0.01"]);
    fabric.advance_to(100_000_000);
    assert!(!powered(&fabric, "U2"));
    assert_eq!(codes(&fabric), ["power"]);
    assert!(message(&fabric, "power").contains("U5"));
}

#[test]
fn a_buck_recovers_when_the_overload_goes_away() {
    let mut fabric = mini_air(&[BATTERY, "SW9 Switch 1=+5V 2=GND"]);
    fabric.set("SW9", "closed", &json!(true)).expect("setting");
    assert!(!powered(&fabric, "U2"));
    fabric.advance_to(50_000_000);
    fabric.set("SW9", "closed", &json!(false)).expect("setting");
    fabric.advance_to(100_000_000);
    assert!(powered(&fabric, "U2"), "{:#?}", fabric.findings());
}

#[test]
fn a_battery_short_burns() {
    let fabric = mini_air(&[BATTERY, "R99 Resistor 1=/VBAT_IN 2=GND ohms:0.01"]);
    let text = message(&fabric, "power");
    assert!(text.contains("BAT1") && text.contains("247 A") && text.contains("R99"), "{text}");
    assert!(!powered(&fabric, "U2"));
}

#[test]
fn wires_from_one_battery_pole_are_connected() {
    let fabric =
        mini_air(&["BAT1 Battery POS=/VBAT_IN POS=/V_ESC NEG=GND NEG=GND volts:7.4", "R12 Resistor 1=/V_ESC 2=GND ohms:110e3"]);
    assert!(close(volts(&fabric, "/V_ESC"), 7.4, 0.01) && close(volts(&fabric, "/VBAT_IN"), 7.4, 0.01));
    // the ESC cable of Mini-Air issue B1: battery plus on the ground pin of the board
    let fabric = mini_air(&["BAT1 Battery POS=/VBAT_IN POS=GND NEG=GND NEG=/V_ESC volts:7.4"]);
    assert!(message(&fabric, "power").contains("BAT1"));
}

#[test]
fn a_shorted_usb_port_switches_off() {
    let mut fabric = mini_air(&[USB, "R99 Resistor 1=/VBUS 2=GND ohms:0.01"]);
    fabric.advance_to(5_000_000);
    assert_eq!(state(&fabric, "PC1")["tripped"], json!(true));
    assert!(message(&fabric, "power").contains("/VBUS"));
}

#[test]
fn a_missing_divider_resistor_lets_the_buck_run_away() {
    let fabric = modified(&["R4 REMOVED"], &["BAT1 Battery POS=/VBAT_IN NEG=GND volts:11.1"]);
    assert!(volts(&fabric, "+5V").is_some_and(|v| v > 10.0), "{:?}", volts(&fabric, "+5V"));
    assert!(message(&fabric, "power").contains("U5"));
    let damaged: Vec<_> = fabric.findings().iter().filter(|f| f.kind.name() == "limits").map(|f| f.parts[0].clone()).collect();
    assert_eq!(damaged, ["U5", "U3", "U8"], "the module takes 7 V on its own output pin");
    // without the lower one the output equals the reference voltage
    let fabric = modified(&["R5 REMOVED"], &[BATTERY]);
    assert!(close(volts(&fabric, "+5V"), 0.596, 0.002), "{:?}", volts(&fabric, "+5V"));
}

#[test]
fn design_mistakes_are_found() {
    let fabric = modified(&["R1 REMOVED"], &[BATTERY]);
    assert!(message(&fabric, "power").contains("CC2"));

    let fabric = modified(&["R6 Resistor 1=+3.3V 2=/LED ohms:0.01"], &[BATTERY]);
    assert!(message(&fabric, "limits").contains("D1"));

    let fabric = modified(&["C1 Capacitor 1=+BATT 2=GND farads:22e-6 volts_max:6.3"], &[BATTERY]);
    assert!(message(&fabric, "limits").contains("C1"));

    let fabric = modified(&["Q1 PMosfet G=- S=+BATT D=/VBAT_IN"], &[BATTERY]);
    assert!(close(volts(&fabric, "+BATT"), 6.75, 0.02), "through the body diode: {:?}", volts(&fabric, "+BATT"));

    let fabric = modified(&["U3 Ldo IN=+BATT EN=+BATT OUT=+3.3V GND=GND volts:3.3"], &[BATTERY]);
    assert!(message(&fabric, "limits").contains("U3"));

    let fabric = modified(&["U3 Ldo IN=+5V EN=- OUT=+3.3V GND=GND volts:3.3"], &[BATTERY]);
    assert_eq!(state(&fabric, "U3")["enabled"], json!(false), "the LP5912 pulls EN down");
}

#[test]
fn a_level_shifter_without_pull_up_only_gets_to_the_gate_voltage() {
    let shifter = |pull: &str| {
        let mut fabric = board(&[
            "U4 MCU VSS=GND PB7=/SDA PB8=/SDA5",
            "P1 Battery POS=+3.3V NEG=GND volts:3.3",
            "P2 Battery POS=+5V NEG=GND volts:5",
            "Q1 NMosfet G=+3.3V S=/SDA D=/SDA5 vgs_th:1.0",
            "R1 Resistor 1=/SDA5 2=+5V ohms:4700",
            pull,
        ]);
        let idle = volts(&fabric, "/SDA");
        let far = pin(&fabric, "PB8");
        fabric.drive(far, 0.0, 30.0);
        let low = volts(&fabric, "/SDA");
        fabric.release(far);
        assert_eq!(volts(&fabric, "/SDA"), idle);
        assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
        (idle, low, volts(&fabric, "/SDA5"))
    };
    let (idle, low, far) = shifter("R2 Resistor 1=/SDA 2=+3.3V ohms:4700");
    assert!(close(idle, 3.3, 1e-3) && close(low, 0.0, 0.1) && close(far, 5.0, 1e-3), "{idle:?} {low:?} {far:?}");
    let (idle, low, _) = shifter("R2 Resistor 1=/OTHER 2=+3.3V ohms:4700");
    assert!(close(idle, 2.3, 0.01) && close(low, 0.0, 0.1), "{idle:?} {low:?}");
}

#[test]
fn a_regulator_on_a_weak_supply_is_explained() {
    let mut fabric = board(&[
        "U4 MCU VSS=GND VDD=+3.3V",
        "BAT1 Battery POS=+BATT NEG=GND volts:7.4",
        "R1 Resistor 1=+BATT 2=/IN ohms:470",
        "U3 Ldo IN=/IN EN=/IN OUT=+3.3V GND=GND volts:3.3",
        "R2 Resistor 1=+3.3V 2=GND ohms:47",
    ]);
    fabric.advance_to(100_000_000);
    let text = message(&fabric, "power");
    assert!(text.contains("U3") && text.contains("/IN"), "{text}");
}

#[test]
fn a_buck_chip_regulates_behind_its_inductor() {
    let fabric = board(&[
        "U4 MCU VSS=GND",
        "BAT1 Battery POS=+BATT NEG=GND volts:12",
        "U1 Buck VIN=+BATT SW=/SW FB=/FB EN=+BATT GND=GND vref:0.8",
        "L1 Ferrite 1=/SW 2=+5V ohms:0.1",
        "R1 Resistor 1=+5V 2=/FB ohms:52500",
        "R2 Resistor 1=/FB 2=GND ohms:10e3",
        "R3 Resistor 1=+5V 2=GND ohms:5",
    ]);
    assert!(close(volts(&fabric, "+5V"), 5.0, 0.002), "{:?}", volts(&fabric, "+5V"));
    assert!(close(volts(&fabric, "/SW"), 5.1, 0.005), "the inductor drops 0.1 V at 1 A: {:?}", volts(&fabric, "/SW"));
}

#[test]
fn a_buck_outside_its_ratings_is_reported() {
    let four_cells = "BAT1 Battery POS=/VBAT_IN NEG=GND volts:14.8";
    let fabric = modified(&["R5 Resistor 1=/FB 2=GND ohms:680"], &[four_cells]);
    assert!(close(volts(&fabric, "+5V"), 9.36, 0.01), "{:?}", volts(&fabric, "+5V"));
    assert!(message(&fabric, "power").contains("9.36 V"));
    let damaged: Vec<_> = fabric.findings().iter().filter(|f| f.kind.name() == "limits").map(|f| f.parts[0].clone()).collect();
    assert!(damaged.contains(&"U5".to_string()), "{damaged:?}");

    let fabric = mini_air(&["BAT1 Battery POS=/VBAT_IN NEG=GND volts:5.6"]);
    assert!(close(volts(&fabric, "+5V"), 4.946, 0.002), "it works on the bench");
    let text = message(&fabric, "power");
    assert!(text.contains("6.4 V in") && text.contains("5.60 V"), "{text}");

    let pads = "U5 Buck VIN=+BATT VOUT=+5V SW=- FB=/FB EN=- GND=GND DNC=GND DNC=/ALONE";
    let fabric = modified(&[pads], &[BATTERY]);
    assert_eq!(codes(&fabric), ["conflict"]);
    assert!(fabric.findings()[0].message.contains("pin 7"), "{}", fabric.findings()[0].message);
}

/// A battery that is empty keeps the buck off; one that is nearly empty lets it work without a reserve.
#[test]
fn a_buck_with_too_little_at_its_input_has_two_troubles() {
    let mut fabric = mini_air(&["BAT1 Battery POS=/VBAT_IN NEG=GND volts:3.7 ohms:0.02"]);
    fabric.advance_to(1_000_000_000);
    fabric.set("BAT1", "volts", &json!(4.6)).expect("setting");
    let told: Vec<_> = fabric.findings().iter().map(|finding| finding.brief()).collect();
    assert!(["power U5 its start", "power U5 its voltage"].iter().all(|one| told.iter().any(|own| own == one)), "{told:?}");
}

#[test]
fn an_enable_divider_must_be_clear() {
    let divider = |ohms: &str| {
        let ldo = "U3 Ldo IN=+5V EN=/EN OUT=+3.3V GND=GND PG=- volts:3.3";
        let bottom = format!("R31 Resistor 1=/EN 2=GND ohms:{ohms}");
        modified(&[ldo], &[BATTERY, "R30 Resistor 1=+5V 2=/EN ohms:30e3", &bottom])
    };
    assert_eq!(codes(&divider("10e3")), ["level"], "1.24 V");
    assert_eq!(codes(&divider("20e3")).len(), 0);
}

#[test]
fn an_ldo_in_dropout_says_so() {
    let fabric = modified(&["R4 Resistor 1=+5V 2=/FB ohms:6200"], &[BATTERY]);
    assert!(close(volts(&fabric, "+5V"), 3.293, 0.003), "{:?}", volts(&fabric, "+5V"));
    assert!(close(volts(&fabric, "+3.3V"), 3.293 - 0.18, 0.004), "{:?}", volts(&fabric, "+3.3V"));
    assert!(message(&fabric, "power").contains("+5V"));
}

/// Output of a regulator from the library behind `vin` that has to give `amps`.
fn behind(chip: &str, vin: f64, volts_out: f64, amps: f64) -> Fabric {
    let mut fabric = board(&[
        &format!("P1 Battery POS=/IN NEG=GND volts:{vin} ohms:0.0001"),
        &format!("U1 Ldo IN=/IN EN=/IN OUT=/OUT GND=GND {chip}"),
        &format!("R1 Resistor 1=/OUT 2=GND ohms:{}", volts_out / amps),
    ]);
    fabric.advance_to(20_000_000);
    fabric
}

/// Two documents that give the dropout at several currents: LD1117 page 12, a Darlington, 1.00, 1.05 and 1.10 V at 100, 500 and
/// 800 mA; SPX3819 page 2, a PNP transistor, 10, 125, 180 and 340 mV at 0.1, 50, 150 and 500 mA. With a limit of a hundredth of a
/// volt more at the input there is nothing to say, and with as much less the output follows the input.
#[test]
fn the_dropout_follows_the_current_as_in_the_datasheet() {
    linked::register();
    let library = library::Library::built_in().unwrap();
    let curves: [(&str, &[[f64; 2]]); 2] = [
        ("ld1117", &[[0.1, 1.0], [0.5, 1.05], [0.8, 1.1]]),
        ("spx3819", &[[1e-4, 0.01], [0.05, 0.125], [0.15, 0.18], [0.5, 0.34]]),
    ];
    for (id, curve) in curves {
        let entry = library.entry(id).unwrap();
        let points = &entry.rules["dropout_points"].value;
        let chip = format!("volts:3.3 vin_min:2 vin_max:15 amps_max:1.2 dropout_points:{}", points.to_string().replace(' ', ""));
        for [amps, dropout] in curve {
            let enough = behind(&chip, 3.3 + dropout + 0.03, 3.3, *amps);
            assert!(close(volts(&enough, "/OUT"), 3.3, 0.02), "{id} at {amps} A: {:?}", volts(&enough, "/OUT"));
            assert!(enough.findings().is_empty(), "{id} at {amps} A: {:?}", enough.findings());
            let low = behind(&chip, 3.0 + dropout, 3.0, *amps);
            assert!(close(volts(&low, "/OUT"), 3.0, 0.003), "{id} at {amps} A: {:?} instead of 3 V", volts(&low, "/OUT"));
            assert!(message(&low, "power").contains("cannot hold 3.30 V"));
        }
    }
}

/// An ME6211C33 needs 260 mV at 200 mA (page 8). From 3.5 V it holds 3.3 V at a few milliamperes, and not at 200.
#[test]
fn a_small_load_needs_little_dropout() {
    let chip = "volts:3.3 vin_min:2 vin_max:6 dropout:0.26 dropout_amps:0.2";
    let light = behind(chip, 3.5, 3.3, 0.005);
    assert!(close(volts(&light, "/OUT"), 3.3, 0.001) && light.findings().is_empty(), "{:?}", light.findings());
    let full = behind(chip, 3.5, 3.24, 0.2);
    assert!(close(volts(&full, "/OUT"), 3.24, 0.002), "{:?}", volts(&full, "/OUT"));
    assert!(message(&full, "power").contains("3.24 V"));
}

#[test]
fn a_switch_and_a_jumper_connect() {
    let mut fabric = board(&[
        "U4 MCU VSS=GND BOOT0=/BOOT0",
        "P1 Battery POS=+3.3V NEG=GND volts:3.3",
        "SW2 Switch 1=/BOOT0 2=+3.3V 1=/OTHER 2=-",
        "R24 Resistor 1=/BOOT0 2=GND ohms:10e3",
    ]);
    let boot = pin(&fabric, "BOOT0");
    assert_eq!(fabric.volts(boot), Some(0.0));
    fabric.set("SW2", "closed", &json!(true)).expect("setting");
    assert!(close(fabric.volts(boot), 3.3, 1e-3));
    assert!(close(volts(&fabric, "/OTHER"), 3.3, 1e-3), "pads of one pole are connected");
    fabric.set("SW2", "closed", &json!(false)).expect("setting");
    assert_eq!(fabric.volts(boot).map(|v| (v * 1e6).round()), Some(0.0));
}

/// Nonsense boards must neither hang nor panic nor invent voltages. Some really do oscillate; that is reported.
#[test]
fn random_power_circuits_settle() {
    const NETS: [&str; 7] = ["GND", "GND", "/A", "/B", "/C", "/D", "/E"];
    let mut seed = 0x9E37_79B9_u32;
    let mut random = move |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % below
    };
    let mut unstable = 0;
    for _ in 0..400 {
        let mut lines = vec!["U4 MCU VSS=GND PA0=/A PA1=/B".to_string(), "B1 Battery POS=/A NEG=GND volts:7.4".to_string()];
        for n in 0..10 {
            let kind = random(8);
            let mut net = || NETS[random(NETS.len())];
            let (a, b, c) = (net(), net(), net());
            lines.push(match kind {
                0 => format!("U1{n} Ldo IN={a} OUT={b} EN={a} GND=GND volts:3.3"),
                1 => format!("U1{n} Buck VIN={a} VOUT={b} FB={c} GND=GND"),
                2 => format!("D1{n} Diode A={a} K={b}"),
                3 => format!("D1{n} Led A={a} K={b}"),
                4 => format!("Q1{n} PMosfet G={a} S={b} D={c}"),
                5 => format!("Q1{n} NMosfet G={a} S={b} D={c}"),
                6 => format!("R1{n} Resistor 1={a} 2={b} ohms:10e3"),
                _ => format!("R1{n} Resistor 1={a} 2={b} ohms:100"),
            });
        }
        let mut fabric = board(&lines.iter().map(String::as_str).collect::<Vec<_>>());
        fabric.advance_to(30_000_000);
        if common::unsettled(&fabric) {
            unstable += 1;
            continue; // voltages are where the last pass left them
        }
        for net in &NETS[1..] {
            let volts = volts(&fabric, net).unwrap_or(0.0);
            assert!(volts.abs() < 20.0, "{net} at {volts} V on {lines:#?}");
        }
    }
    println!("{unstable} of 400 oscillate");
    assert!(unstable < 8, "{unstable} of 400 boards oscillate");
}

/// An adjustable linear regulator holds 0.8 V at its feedback pin, so the divider sets the output, and a current into the divider moves
/// it: this is how a laboratory supply is steered by a converter.
#[test]
fn a_divider_sets_a_linear_regulator() {
    let supply = |volts_in: &str, more: &[&str]| {
        let source = format!("BAT1 Battery POS=/IN NEG=GND volts:{volts_in} ohms:0.02");
        let parts = [
            &source,
            "U1 Ldo IN=/IN EN=/IN OUT=/OUT FB=/FB GND=GND volts:5.5 vref:0.8 dropout:0.17 vin_min:2.5",
            "R1 Resistor 1=/OUT 2=/FB ohms:22e3",
            "R3 Resistor 1=/OUT 2=GND ohms:1e3",
        ];
        board(&[&parts[..], more].concat())
    };
    let lower = "R2 Resistor 1=/FB 2=GND ohms:10e3";
    let plain = supply("5.0", &[lower]);
    assert!(close(volts(&plain, "/OUT"), 0.8 * 3.2, 0.002), "{:?}", volts(&plain, "/OUT"));
    assert!(plain.findings().is_empty(), "{:#?}", plain.findings());
    // (OUT - 0.8) / 22k = 0.8 / 10k + (0.8 - ADJ) / 33k
    for (adjust, expected) in [("0.001", 3.0927), ("2.0", 1.76), ("3.0", 1.0933)] {
        let source = format!("BAT2 Battery POS=/ADJ NEG=GND volts:{adjust} ohms:0.02");
        let steered = supply("5.0", &[lower, "R4 Resistor 1=/FB 2=/ADJ ohms:33e3", &source]);
        assert!(close(volts(&steered, "/OUT"), expected, 0.005), "{adjust}: {:?}", volts(&steered, "/OUT"));
    }
    // too little at the input: it gives what is left, and says so
    let low = supply("2.6", &[lower]);
    assert!(close(volts(&low, "/OUT"), 2.43, 0.01), "{:?}", volts(&low, "/OUT"));
    assert!(message(&low, "power").contains("2.56 V"), "{:#?}", low.findings());
    // without the way back it gives all it can
    let open = supply("5.0", &["R2 Resistor 1=/OTHER 2=GND ohms:10e3", "R5 Resistor 1=/FB 2=GND ohms:1"]);
    assert!(volts(&open, "/OUT") > Some(4.8), "{:?}", volts(&open, "/OUT"));
    assert!(message(&open, "power").contains("no feedback"), "{:#?}", open.findings());
}

/// A rail for sensors behind a FET. While a program holds it off, that is no mistake of the board; if only the wiring does, it is.
#[test]
fn a_rail_that_the_program_has_switched_off() {
    let found = |gate: &str| {
        let mut fabric = board(&[
            "U4 MCU VSS=GND VDD=+3V3 PA0=/ON",
            "BAT1 Battery POS=+3V3 NEG=GND volts:3.3 ohms:0.02",
            "Q1 PMosfet S=+3V3 G=/GATE D=+SENS",
            "R1 Resistor 1=+3V3 2=/GATE ohms:100e3",
            &format!("Q2 NMosfet D=/GATE S=GND G={gate}"),
            "R2 Resistor 1=/STRAP 2=GND ohms:10e3",
            "U5 Logic 1A=GND 1B=GND 1Y=/Y VCC=+SENS GND=GND family:LVC function:\"00\"",
        ]);
        let on = pin(&fabric, "PA0");
        fabric.drive(on, 0.0, 30.0);
        for _ in 0..8 {
            fabric.advance_to(fabric.now() + 100_000_000);
            fabric.inspect();
        }
        let about = |finding: &&board::Finding| finding.is_about("U5");
        fabric.findings().iter().find(about).map(|finding| (finding.severity, finding.message.clone()))
    };
    let (severity, message) = found("/ON").unwrap();
    assert!(severity == Severity::Info && message.contains("+SENS is switched off"), "{severity:?} {message}");
    let (severity, message) = found("/STRAP").unwrap();
    assert!(severity == Severity::Warning && message.contains("+SENS does not give U5"), "{severity:?} {message}");
}

/// The way from the USB port is there and a diode stands in it: which one is no riddle for the reader.
#[test]
fn a_diode_that_keeps_the_supply_away_is_named() {
    let chip = "U6 Logic 1A=GND 1B=GND 1Y=/Y VCC=+5V GND=GND family:HC function:\"00\"";
    let found = |diode: &str| {
        let mut fabric = modified(&["U5 REMOVED", "Q1 REMOVED", diode], &[USB, chip]);
        for _ in 0..8 {
            fabric.advance_to(fabric.now() + 100_000_000);
            fabric.inspect();
        }
        let finding = fabric.findings().iter().find(|finding| finding.kind == board::Kind::Power && finding.is_about("U6"));
        finding.map(|finding| finding.evidence.iter().map(|line| format!("{}: {}", line.what, line.shows)).collect::<Vec<_>>())
    };
    assert_eq!(found("D4 Diode A=/VBUS K=+5V vf:0.35 amps_max:1"), None);
    let shown = found("D4 Diode A=+5V K=/VBUS vf:0.35 amps_max:1").unwrap();
    assert!(shown.iter().any(|line| line.starts_with("D4 lets nothing through: ") && line.ends_with("/VBUS")), "{shown:?}");
}

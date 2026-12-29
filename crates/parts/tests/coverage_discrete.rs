//! Diode pairs, clamps, RGB LEDs, bipolar transistors and the FET level shifter.
mod common;
use board::Level;
use common::{board, close, codes, message, pin, state, volts};
use serde_json::json;

const B5: &str = "B1 Battery POS=+5V NEG=GND volts:5 ohms:0.01";
const B3: &str = "B2 Battery POS=+3V3 NEG=GND volts:3.3 ohms:0.01";
const MCU: &str = "U4 MCU VSS=GND PA0=/IN PA1=/OUT PA2=/X";

#[test]
fn a_schottky_pair_takes_the_higher_supply() {
    let array = r#"D1 DiodeArray A1=/USB A2=/BAT COM=/SYS junctions:[{"a":"A1","k":"COM","vf":0.3,"ohms":5},{"a":"A2","k":"COM","vf":0.3,"ohms":5}]"#;
    let parts = |usb: f64| format!("B1 Battery POS=/USB NEG=GND volts:{usb} ohms:0.01");
    let rest = [MCU, "B2 Battery POS=/BAT NEG=GND volts:3.7 ohms:0.01", array, "R1 Resistor 1=/SYS 2=GND ohms:1000"];
    let fabric = board(&[&[parts(5.0).as_str()], &rest[..]].concat());
    assert!(close(volts(&fabric, "/SYS"), 4.7, 0.05), "{:?}", volts(&fabric, "/SYS"));
    assert_eq!(state(&fabric, "D1")["junctions"][1]["conducting"], json!(false));
    let fabric = board(&[&[parts(0.0).as_str()], &rest[..]].concat());
    assert!(close(volts(&fabric, "/SYS"), 3.4, 0.05));
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn clamps_stay_quiet_until_the_voltage_is_too_high() {
    let clamp = "D1 DiodeArray K=/V A=GND volts:6.8 amps_max:5";
    let supply = |volts: f64| format!("B1 Battery POS=/IN NEG=GND volts:{volts}");
    let fabric = board(&[&supply(5.0), clamp, "R1 Resistor 1=/IN 2=/V ohms:10"]);
    assert!(close(volts(&fabric, "/V"), 5.0, 1e-3) && codes(&fabric).is_empty(), "{:#?}", fabric.findings());
    let fabric = board(&[&supply(12.0), clamp, "R1 Resistor 1=/IN 2=/V ohms:10"]);
    assert!(close(volts(&fabric, "/V"), 6.9, 0.02), "{:?}", volts(&fabric, "/V"));
    assert!(message(&fabric, "limits").contains("6.8 V"));
    // fitted the wrong way round it is a diode across the supply
    let fabric = board(&[&supply(5.0), "D1 DiodeArray K=GND A=/V volts:6.8 amps_max:5", "R1 Resistor 1=/IN 2=/V ohms:0.1"]);
    assert!(message(&fabric, "limits").contains("D1"));
    // a Zener diode is meant to conduct
    let fabric = board(&[&supply(12.0), "D1 DiodeArray K=/V A=GND zener:5.1 ohms:10", "R1 Resistor 1=/IN 2=/V ohms:1000"]);
    assert!(close(volts(&fabric, "/V"), 5.17, 0.02) && codes(&fabric).is_empty(), "{:?}", fabric.findings());
}

/// BZT52C3V3, DS18004 page 2: 3.3 V at 5 mA, 95 ohms there. So it is no 3.3 V at 1 mA, and more than that at 20 mA.
#[test]
fn a_zener_has_its_voltage_at_the_test_current() {
    let at = |ohms: f64| {
        let resistor = format!("R1 Resistor 1=/IN 2=/V ohms:{ohms}");
        let zener = "D1 DiodeArray K=/V A=GND zener:3.3 zeners:[[2.4,5,100],[3.3,5,95],[5.1,5,60]] watts:0.37";
        volts(&board(&["B1 Battery POS=/IN NEG=GND volts:12", zener, &resistor]), "/V").unwrap()
    };
    assert!(close(Some(at((12.0 - 3.3) / 0.005)), 3.3, 0.01), "{}", at(1740.0));
    assert!(at(9000.0) < 3.0);
}

#[test]
fn a_line_runs_through_a_protection_chip() {
    // the USBLC6-2 has each line on two pads, and boards lead D+ in at one and out at the other
    let clamp = r#"U6 DiodeArray IO1=/PORT IO1=/CHIP GND=GND junctions:[{"a":"GND","k":"IO1","vf":0.8}]"#;
    let mut fabric = board(&[clamp, "U4 MCU VSS=GND PA0=/CHIP", "J1 UsbHost VBUS=/VBUS GND=GND DP=/PORT DM=/DM"]);
    let chip = pin(&fabric, "PA0");
    fabric.drive(chip, 3.3, 1500.0);
    assert!(close(volts(&fabric, "/PORT"), volts(&fabric, "/CHIP").unwrap(), 0.01), "{:?}", volts(&fabric, "/PORT"));
    assert!(fabric.linked_pin(chip, "UsbHost", "DP").is_some());
}

#[test]
fn an_rgb_led_lights_one_colour_at_a_time() {
    let led = r#"LED1 DiodeArray COM=+5V R=/R G=/G junctions:[{"a":"COM","k":"R","vf":1.9,"ohms":9,"amps_max":0.03,"color":"red"},{"a":"COM","k":"G","vf":2.7,"ohms":18,"amps_max":0.03,"color":"green"}]"#;
    let mcu = "U4 MCU VSS=GND PA0=/PR PA1=/PG";
    let mut fabric = board(&[B5, mcu, led, "R1 Resistor 1=/R 2=/PR ohms:330", "R2 Resistor 1=/G 2=/PG ohms:330"]);
    let lit = |fabric: &board::Fabric| {
        let state = state(fabric, "LED1");
        [0, 1].map(|n| state["junctions"][n]["lit"] == json!(true))
    };
    assert_eq!(lit(&fabric), [false, false], "nobody drives the cathodes");
    let red = pin(&fabric, "PA0");
    fabric.drive(red, 0.0, 30.0);
    assert_eq!(lit(&fabric), [true, false]);
    // without a series resistor
    let mut fabric = board(&[B5, mcu, led, "R1 Resistor 1=/R 2=/PR ohms:0.01"]);
    fabric.drive(red, 0.0, 1.0);
    fabric.advance_to(1_000_000);
    assert!(message(&fabric, "limits").contains("LED1"));
}

#[test]
fn a_transistor_switches_a_load() {
    let parts = [B5, MCU, "Q1 Npn B=/B C=/OUT E=GND gain:100 ohms_on:5", "R2 Resistor 1=/OUT 2=+5V ohms:1000"];
    let mut fabric = board(&[&parts[..], &["R1 Resistor 1=/IN 2=/B ohms:4700"]].concat());
    let input = pin(&fabric, "PA0");
    assert!(close(volts(&fabric, "/OUT"), 5.0, 0.001), "off without base drive: {:?}", volts(&fabric, "/OUT"));
    fabric.drive(input, 3.3, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 0.025, 0.01), "{:?}", volts(&fabric, "/OUT"));
    assert_eq!(state(&fabric, "Q1")["mode"], json!("saturated"));
    fabric.drive(input, 0.0, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 5.0, 0.001), "{:?}", volts(&fabric, "/OUT"));
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());

    // a base resistor a hundred times too big: 5.6 uA times 100
    let mut fabric = board(&[&parts[..], &["R1 Resistor 1=/IN 2=/B ohms:470000"]].concat());
    fabric.drive(input, 3.3, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 5.0 - 0.564, 0.03), "{:?}", volts(&fabric, "/OUT"));
    assert!(message(&fabric, "level").contains("Q1"));

    // collector and emitter swapped: the load never gets switched
    let fabric =
        board(&[B5, MCU, "Q1 Npn B=/B E=/OUT C=GND", "R2 Resistor 1=/OUT 2=+5V ohms:1000", "R1 Resistor 1=/IN 2=/B ohms:4700"]);
    assert!(close(volts(&fabric, "/OUT"), 5.0, 0.01));
}

#[test]
fn pnp_high_side_switch_and_emitter_follower() {
    let parts = [B5, MCU, "Q1 Pnp B=/B C=/OUT E=+5V", "R1 Resistor 1=/B 2=/IN ohms:2200", "R2 Resistor 1=/OUT 2=GND ohms:1000"];
    let mut fabric = board(&parts);
    let input = pin(&fabric, "PA0");
    assert!(close(volts(&fabric, "/OUT"), 0.0, 0.001));
    fabric.drive(input, 0.0, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 4.97, 0.02), "{:?}", volts(&fabric, "/OUT"));
    // the classic mistake: a 3.3 V output cannot switch off a PNP on 5 V
    fabric.drive(input, 3.3, 30.0);
    assert!(volts(&fabric, "/OUT").is_some_and(|v| v > 4.0), "{:?}", volts(&fabric, "/OUT"));

    let mut fabric = board(&[B5, MCU, "Q1 Npn B=/IN C=+5V E=/OUT", "R2 Resistor 1=/OUT 2=GND ohms:1000"]);
    fabric.drive(input, 3.3, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 2.65, 0.05), "{:?}", volts(&fabric, "/OUT"));
    assert_eq!(state(&fabric, "Q1")["mode"], json!("follower"));
    fabric.drive(input, 0.0, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 0.0, 0.01), "{:?}", volts(&fabric, "/OUT"));
    assert!(!common::unsettled(&fabric), "{:#?}", fabric.findings());
}

/// Two NPNs with crossed base resistors, as on every ESP32 board: only one of RTS and DTR low pulls a line down.
#[test]
fn the_auto_reset_circuit_works() {
    let mut fabric = board(&[
        B3,
        "U4 MCU VSS=GND PA0=/DTR PA1=/RTS PA2=/EN PA3=/IO0",
        "Q1 Npn B=/B1 C=/EN E=/RTS",
        "Q2 Npn B=/B2 C=/IO0 E=/DTR",
        "R1 Resistor 1=/DTR 2=/B1 ohms:10000",
        "R2 Resistor 1=/RTS 2=/B2 ohms:10000",
        "R3 Resistor 1=/EN 2=+3V3 ohms:10000",
        "R4 Resistor 1=/IO0 2=+3V3 ohms:10000",
    ]);
    let pins = ["PA0", "PA1", "PA2", "PA3"].map(|name| pin(&fabric, name));
    for (dtr, rts, en, io0) in
        [(true, true, true, true), (true, false, false, true), (false, true, true, false), (false, false, true, true)]
    {
        fabric.drive(pins[0], if dtr { 3.3 } else { 0.0 }, 30.0);
        fabric.drive(pins[1], if rts { 3.3 } else { 0.0 }, 30.0);
        let got = [2, 3].map(|n| fabric.level(pins[n]) == Level::High);
        assert_eq!(got, [en, io0], "DTR {dtr}, RTS {rts}");
    }
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
}

/// The BSS138 circuit needs no model of its own: channel and body diode of `NMosfet` do it.
#[test]
fn the_bss138_level_shifter_works_both_ways() {
    let mut fabric = board(&[
        B5,
        B3,
        MCU,
        "Q1 NMosfet G=+3V3 S=/IN D=/OUT vgs_th:1.3 rds_on:1.0 vgs_max:20",
        "R1 Resistor 1=/IN 2=+3V3 ohms:10000",
        "R2 Resistor 1=/OUT 2=+5V ohms:10000",
    ]);
    let (low, high) = (pin(&fabric, "PA0"), pin(&fabric, "PA1"));
    assert!(close(fabric.volts(low), 3.3, 0.01) && close(fabric.volts(high), 5.0, 0.01));
    fabric.drive(low, 0.0, 30.0);
    assert_eq!(fabric.level(high), Level::Low);
    fabric.release(low);
    assert!(close(fabric.volts(high), 5.0, 0.01));
    fabric.drive(high, 0.0, 30.0);
    assert_eq!(fabric.level(low), Level::Low);
    fabric.release(high);
    assert!(close(fabric.volts(low), 3.3, 0.01) && close(fabric.volts(high), 5.0, 0.01));
    assert!(codes(&fabric).is_empty(), "{:#?}", fabric.findings());
}

/// SiSS05DN, 77029 page 1: the gate may be 20 V below the source, but only 16 V above it.
#[test]
fn a_gate_has_a_limit_in_each_direction() {
    let limits = |gate: f64, source: f64| {
        let gate = format!("B1 Battery POS=/G NEG=GND volts:{gate}");
        let source = format!("B2 Battery POS=/S NEG=GND volts:{source}");
        let fabric =
            board(&[&gate, &source, "Q1 PMosfet G=/G S=/S D=/D vgs_max:20 vgs_max_off:16", "R1 Resistor 1=/D 2=GND ohms:10000"]);
        codes(&fabric)
    };
    assert!(limits(0.0, 18.0).is_empty());
    assert_eq!(limits(0.0, 21.0), ["limits"]);
    assert_eq!(limits(20.0, 2.0), ["limits"]);
}

/// Too much voltage at the gate does not hide too much current through the channel.
#[test]
fn a_transistor_can_have_two_troubles() {
    let fabric = board(&[
        "B1 Battery POS=/G NEG=GND volts:21",
        "R1 Resistor 1=/G 2=/D ohms:4",
        "Q1 NMosfet G=/G S=GND D=/D vgs_max:20 rds_on:0.1 amps_max:3",
    ]);
    assert_eq!(codes(&fabric), ["limits"; 2], "{:#?}", fabric.findings());
}

/// It carries more than its rating, and what that makes of it in its small case is another thing.
#[test]
fn a_diode_can_get_too_much_current_and_too_hot() {
    let diode = "D1 Diode A=/D K=GND vf:0.7 ohms:0.05 amps_max:1";
    let mut fabric = board(&["B1 Battery POS=/A NEG=GND volts:12", "R1 Resistor 1=/A 2=/D ohms:1", diode]);
    fabric.inspect();
    let about: Vec<_> = fabric.findings().iter().filter(|f| f.is_about("D1")).map(|f| f.brief()).collect();
    assert_eq!(about, ["limits D1", "limits D1 heat"]);
}

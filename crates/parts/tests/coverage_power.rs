//! Load switches, supervisors, amplifiers and the things people and weather move.
mod common;
use board::Level;
use common::{board, close, codes, message, pin, state, volts};
use serde_json::json;

const B5: &str = "B1 Battery POS=+5V NEG=GND volts:5 ohms:0.01";
const MCU: &str = "U4 MCU VSS=GND PA0=/A PA1=/B PA2=/C";

#[test]
fn a_load_switch_switches_and_limits() {
    let switch = "U1 LoadSwitch IN=+5V OUT=/OUT EN=/A FAULT=/B GND=GND rds_on:0.1 amps_max:0.8 volts_min:4.5 discharge:470";
    let mut fabric = board(&[B5, MCU, switch, "R1 Resistor 1=/OUT 2=GND ohms:50", "R2 Resistor 1=/B 2=+5V ohms:10000"]);
    let (enable, fault) = (pin(&fabric, "PA0"), pin(&fabric, "PA1"));
    assert!(codes(&fabric).is_empty(), "firmware gets time to set up its pins");
    fabric.advance_to(1_100_000_000);
    assert!(message(&fabric, "level").contains("U1"));
    assert!(close(volts(&fabric, "/OUT"), 0.0, 0.01));
    fabric.drive(enable, 3.3, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 4.99, 0.01), "{:?}", volts(&fabric, "/OUT"));
    assert_eq!(fabric.level(fault), Level::High);
    fabric.drive(enable, 0.0, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 0.0, 0.01));

    // 2 ohms want 2.5 A
    let mut fabric = board(&[B5, MCU, switch, "R1 Resistor 1=/OUT 2=GND ohms:2", "R2 Resistor 1=/B 2=+5V ohms:10000"]);
    fabric.drive(enable, 3.3, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 1.6, 0.05), "{:?}", volts(&fabric, "/OUT"));
    assert!(message(&fabric, "power").contains("0.80 A"));
    assert_eq!(fabric.level(fault), Level::Low);

    // an active-low part wired like an active-high one
    let mut fabric = board(&[B5, MCU, &format!("{switch} active_low:true"), "R1 Resistor 1=/OUT 2=GND ohms:50"]);
    fabric.drive(enable, 3.3, 30.0);
    assert!(close(volts(&fabric, "/OUT"), 0.0, 0.01));
}

#[test]
fn a_supervisor_waits_and_watches() {
    let parts = |kind: &str| {
        [
            "B1 Battery POS=/V NEG=GND volts:3.3 ohms:0.01".to_string(),
            MCU.to_string(),
            format!("U1 Supervisor VDD=/V GND=GND RESET=/A MR=/B volts:3.08 delay_ms:240 {kind}"),
        ]
    };
    let make = |kind: &str| board(&parts(kind).iter().map(String::as_str).collect::<Vec<_>>());
    let mut fabric = make("");
    let (reset, manual) = (pin(&fabric, "PA0"), pin(&fabric, "PA1"));
    assert_eq!(fabric.level(reset), Level::Low);
    fabric.advance_to(239_000_000);
    assert_eq!(fabric.level(reset), Level::Low);
    fabric.advance_to(241_000_000);
    assert_eq!(fabric.level(reset), Level::High);
    fabric.set("B1", "volts", &json!(3.0)).expect("setting");
    assert_eq!(fabric.level(reset), Level::Low, "at once");
    assert!(message(&fabric, "silent").contains("3.00 V"));
    fabric.set("B1", "volts", &json!(3.3)).expect("setting");
    fabric.advance_to(500_000_000);
    assert_eq!(fabric.level(reset), Level::High);
    fabric.drive(manual, 0.0, 30.0);
    assert_eq!(fabric.level(reset), Level::Low);
    fabric.release(manual);
    fabric.advance_to(1_000_000_000);
    assert_eq!(fabric.level(reset), Level::High);

    // open drain without a pull-up never gets high
    let mut fabric = make("open_drain:true");
    fabric.advance_to(300_000_000);
    assert_eq!(fabric.volts(reset), None);
}

const AMP: &str = "U1 OpAmp V+=+5V V-=GND volts_min:1.8 volts_max:6 drop_high:0.025 drop_low:0.025";

#[test]
fn amplifiers_find_their_working_point() {
    let mut follower = board(&[B5, MCU, &format!("{AMP} 1IN+=/A 1IN-=/B 1OUT=/B")]);
    let input = pin(&follower, "PA0");
    for wanted in [1.0, 3.3, 0.5, 2.0] {
        follower.drive(input, wanted, 30.0);
        assert!(close(volts(&follower, "/B"), wanted, 1e-3), "{wanted}: {:?}", volts(&follower, "/B"));
    }
    follower.drive(input, 5.0, 30.0);
    assert!(close(volts(&follower, "/B"), 4.975, 1e-3), "stops at the rail");
    assert!(codes(&follower).is_empty(), "{:#?}", follower.findings());

    // non-inverting, gain 11, loaded
    let gain = [
        B5,
        MCU,
        &format!("{AMP} 1IN+=/A 1IN-=/F 1OUT=/B"),
        "R1 Resistor 1=/B 2=/F ohms:10000",
        "R2 Resistor 1=/F 2=GND ohms:1000",
        "R3 Resistor 1=/B 2=GND ohms:2000",
    ];
    let mut fabric = board(&gain);
    for (at, out) in [(0.1, 1.1), (0.3, 3.3), (0.05, 0.55), (1.0, 4.83), (0.2, 2.2)] {
        fabric.drive(input, at, 30.0);
        assert!(close(volts(&fabric, "/B"), out, 0.01), "{at}: {:?}", volts(&fabric, "/B"));
    }
    // inverting around half the supply
    let mut fabric = board(&[
        B5,
        MCU,
        &format!("{AMP} 1IN+=/REF 1IN-=/F 1OUT=/B"),
        "R1 Resistor 1=/A 2=/F ohms:10000",
        "R2 Resistor 1=/F 2=/B ohms:20000",
        "R3 Resistor 1=+5V 2=/REF ohms:10000",
        "R4 Resistor 1=/REF 2=GND ohms:10000",
    ]);
    fabric.drive(input, 2.0, 1.0);
    assert!(close(volts(&fabric, "/B"), 3.5, 0.01), "{:?}", volts(&fabric, "/B"));
    fabric.drive(input, 3.0, 1.0);
    assert!(close(volts(&fabric, "/B"), 1.5, 0.01), "{:?}", volts(&fabric, "/B"));
    assert!(!common::unsettled(&fabric));
}

#[test]
fn amplifier_mistakes_show() {
    // inputs swapped: positive feedback drives it into a rail
    let mut fabric = board(&[B5, MCU, &format!("{AMP} 1IN-=/A 1IN+=/B 1OUT=/B")]);
    let input = pin(&fabric, "PA0");
    fabric.drive(input, 2.0, 30.0);
    assert!(volts(&fabric, "/B").is_some_and(|v| !(0.1..4.9).contains(&v)), "{:?}", volts(&fabric, "/B"));
    // no power
    let mut fabric = board(&[B5, MCU, "U1 OpAmp V+=- V-=GND 1IN+=/A 1IN-=/B 1OUT=/B"]);
    fabric.drive(input, 2.0, 30.0);
    assert_eq!(volts(&fabric, "/B"), None);
    // an LM358 on 3.3 V does not see 3 V
    let mut fabric = board(&[
        "B1 Battery POS=+3V3 NEG=GND volts:3.3",
        MCU,
        "U1 OpAmp V+=+3V3 V-=GND 1IN+=/A 1IN-=/B 1OUT=/B volts_min:3 volts_max:32 drop_high:1.5 headroom:1.5",
    ]);
    fabric.drive(input, 3.0, 30.0);
    assert!(close(volts(&fabric, "/B"), 1.8, 0.01), "{:?}", volts(&fabric, "/B"));
    // a TL072 on 5 V does not see 1 V: its inputs need 4 V above the negative rail (SLOS080W, page 11)
    let mut fabric = board(&[
        B5,
        MCU,
        "U1 OpAmp V+=+5V V-=GND 1IN+=/A 1IN-=/B 1OUT=/B volts_min:4.5 volts_max:40 drop_high:1.5 drop_low:0.5 headroom:0 headroom_low:4",
    ]);
    fabric.drive(input, 1.0, 30.0);
    assert!(message(&fabric, "limits").contains("from 4.00 V"), "{}", message(&fabric, "limits"));
    // an input left open
    let mut fabric = board(&[B5, MCU, &format!("{AMP} 1IN+=/X 1IN-=/B 1OUT=/B")]);
    fabric.advance_to(1_100_000_000);
    assert!(message(&fabric, "level").contains("1IN+"));
}

#[test]
fn comparators_compare() {
    let parts = [
        B5,
        MCU,
        "U1 Comparator V+=+5V V-=GND 1IN+=/A 1IN-=/REF 1OUT=/B volts_min:2 volts_max:36 open_drain:true ohms:40 headroom:1.5",
        "R1 Resistor 1=+5V 2=/REF ohms:10000",
        "R2 Resistor 1=/REF 2=GND ohms:10000",
    ];
    let mut fabric = board(&[&parts[..], &["R3 Resistor 1=/B 2=+5V ohms:10000"]].concat());
    let input = pin(&fabric, "PA0");
    fabric.drive(input, 2.4, 30.0);
    assert!(close(volts(&fabric, "/B"), 0.02, 0.01), "{:?}", volts(&fabric, "/B"));
    fabric.drive(input, 2.6, 30.0);
    assert!(close(volts(&fabric, "/B"), 5.0, 0.01), "{:?}", volts(&fabric, "/B"));
    // the forgotten pull-up
    let mut fabric = board(&parts);
    fabric.drive(input, 2.6, 30.0);
    assert_eq!(volts(&fabric, "/B"), None);
}

#[test]
fn weather_and_fingers() {
    let mut fabric = board(&[
        "B1 Battery POS=+3V3 NEG=GND volts:3.3 ohms:0.01",
        "TH1 Thermistor 1=/T 2=GND ohms:10000 beta:3950",
        "R1 Resistor 1=+3V3 2=/T ohms:10000",
        "RV1 Potentiometer 1=GND W=/W 3=+3V3 ohms:10000",
        "SW1 Selector COM=/S T1=GND T2=+3V3 position:1",
    ]);
    assert!(
        close(volts(&fabric, "/T"), 1.65, 0.001)
            && close(volts(&fabric, "/W"), 1.65, 0.001)
            && close(volts(&fabric, "/S"), 0.0, 0.001)
    );
    fabric.set("TH1", "temperature_c", &json!(50)).expect("setting");
    // Adafruit's table for a 3950 K part: 3.592 k at 50 C
    assert!(close(volts(&fabric, "/T"), 3.3 * 3.592 / 13.592, 0.005), "{:?}", volts(&fabric, "/T"));
    fabric.set("RV1", "position", &json!(0.9)).expect("setting");
    assert!(close(volts(&fabric, "/W"), 2.97, 0.001));
    fabric.set("SW1", "position", &json!(2)).expect("setting");
    assert!(close(volts(&fabric, "/S"), 3.3, 0.001));
    fabric.set("SW1", "position", &json!(0)).expect("setting");
    assert!(volts(&fabric, "/S").is_none_or(|v| v.abs() < 1e-3));
    assert!(fabric.set("SW1", "position", &json!(9)).is_err() && fabric.set("TH1", "temperature_c", &json!("hot")).is_err());
}

#[test]
fn a_relay_needs_its_transistor() {
    let relay = "K1 Relay COIL1=+5V COIL2=/COIL COM=+5V NO=/NO NC=/NC coil:5 watts:0.36";
    let loads = ["R1 Resistor 1=/NO 2=GND ohms:1000", "R2 Resistor 1=/NC 2=GND ohms:1000"];
    let driver = ["Q1 Npn B=/BASE C=/COIL E=GND gain:75 ohms_on:2 amps_max:0.6", "R3 Resistor 1=/A 2=/BASE ohms:1000"];
    let mut fabric = board(&[&[B5, MCU, relay], &loads[..], &driver[..]].concat());
    let input = pin(&fabric, "PA0");
    assert!(close(volts(&fabric, "/NC"), 5.0, 0.01) && close(volts(&fabric, "/NO"), 0.0, 0.01));
    fabric.drive(input, 3.3, 30.0);
    assert!(close(volts(&fabric, "/NO"), 5.0, 0.01), "{} {:?}", state(&fabric, "K1"), fabric.findings());
    assert!(close(volts(&fabric, "/NC"), 0.0, 0.01));
    fabric.drive(input, 0.0, 30.0);
    assert!(close(volts(&fabric, "/NO"), 0.0, 0.01));

    // the coil straight on a GPIO pin
    let mut fabric = board(&[B5, MCU, &relay.replace("/COIL", "/A").replace("COIL1=+5V", "COIL1=GND")]);
    fabric.drive(input, 3.3, 30.0);
    fabric.advance_to(1_000_000);
    let text = message(&fabric, "limits");
    assert!(text.contains("U4") && text.contains("K1"), "{text}");
}

#[test]
fn a_relay_can_get_too_little_and_too_much() {
    let mut fabric = board(&[
        "B1 Battery POS=/COIL NEG=GND volts:7",
        "K1 Relay COIL1=/COIL COIL2=GND COM=GND NO=/NO NC=/NC coil:5 watts:0.36",
    ]);
    fabric.set("B1", "volts", &json!(0.0)).expect("setting");
    fabric.set("B1", "volts", &json!(2.0)).expect("setting");
    assert_eq!(codes(&fabric), ["limits"; 2], "{:#?}", fabric.findings());
}

#[test]
fn a_buck_with_only_a_switch_pin() {
    let fabric = board(&[
        "B1 Battery POS=/VIN NEG=GND volts:12 ohms:0.01",
        "U1 BuckSw VIN=/VIN SW=/SW FB=/FB GND=GND vref:0.8 vin_min:3.5 vin_max:28",
        "L1 Ferrite 1=/SW 2=+5V ohms:0.1",
        "R1 Resistor 1=+5V 2=/FB ohms:52300",
        "R2 Resistor 1=/FB 2=GND ohms:10000",
        "R3 Resistor 1=+5V 2=GND ohms:10",
    ]);
    assert!(close(volts(&fabric, "+5V"), 0.8 * 6.23, 0.005), "{:?}", volts(&fabric, "+5V"));
}

#[test]
fn a_usb_c_port_that_supplies_power_pulls_cc_up() {
    let port = |low: &str, high: &str| {
        let board = board(&[
            B5,
            "J1 UsbConnector VBUS=+5V GND=GND CC1=/CC1 CC2=/CC2 DP=/DP DM=/DM",
            &format!("R1 Resistor 1=/CC1 2={low} ohms:56000"),
            &format!("R2 Resistor 1=/CC2 2={high} ohms:56000"),
        ]);
        codes(&board)
    };
    assert!(port("+5V", "+5V").is_empty(), "a host port");
    assert_eq!(port("GND", "+5V"), ["power"], "one of them is wrong");
}

#[test]
fn a_usb_c_port_is_judged_by_its_resistors_not_by_a_dead_supply() {
    let port = |resistors: &[&str]| {
        let port = ["J1 UsbConnector VBUS=/VBUS GND=GND CC1=/CC1 CC2=/CC2 DP=/DP DM=/DM"];
        codes(&board(&[&port[..], resistors].concat())).len()
    };
    let host = ["R1 Resistor 1=/CC1 2=+5V ohms:56000", "R2 Resistor 1=/CC2 2=+5V ohms:56000"];
    assert_eq!(port(&host), 0, "pull-ups to a supply that is off");
    assert_eq!(port(&["R1 Resistor 1=/CC1 2=GND ohms:5100", "R2 Resistor 1=/CC2 2=GND ohms:5100"]), 0);
    assert_eq!(port(&["R1 Resistor 1=/CC1 2=GND ohms:5100"]), 1, "nothing at all on CC2");
}

/// TPS54560 datasheet, section 6.1: EN survives 8.4 V, more than most. Dividers for the undervoltage lockout make use of it.
#[test]
fn the_enable_pin_of_a_converter_has_a_rating_of_its_own() {
    let complains = |volts: f64| {
        let chip = "U1 BuckSw VIN=/IN SW=/SW FB=/FB EN=/EN GND=GND vref:0.8 vin_min:4.3 vin_max:60 en_abs:8.4";
        let enable = format!("B2 Battery POS=/EN NEG=GND volts:{volts} ohms:1");
        let mut fabric = board(&["U4 MCU VSS=GND", "B1 Battery POS=/IN NEG=GND volts:24 ohms:0.05", &enable, chip]);
        fabric.advance_to(10_000_000);
        fabric.findings().iter().any(|finding| finding.kind == board::Kind::Limits && finding.nets.iter().any(|net| net == "/EN"))
    };
    assert!(!complains(7.7));
    assert!(complains(9.0));
}

/// A keyboard in two halves has two sockets and two grounds on one board file. The other half hangs on the same computer.
#[test]
fn every_usb_cable_brings_the_ground_of_the_computer() {
    let cable = "P2 UsbHost VBUS=/right/VBUS GND=GNDR";
    let load = "R1 Resistor 1=/right/VBUS 2=GNDR ohms:100";
    let mut fabric = board(&["U4 MCU VSS=GND", "R2 Resistor 1=/left 2=GND ohms:1000", cable, load]);
    fabric.advance_to(10_000_000);
    assert!(close(volts(&fabric, "GNDR"), 0.0, 0.05), "{:?}", volts(&fabric, "GNDR"));
    assert!(close(volts(&fabric, "/right/VBUS"), 5.0, 0.05), "{:?}", volts(&fabric, "/right/VBUS"));
}

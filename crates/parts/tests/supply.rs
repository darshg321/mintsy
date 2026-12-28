//! A supply at a jack, and what is said about nets that nothing feeds.
mod common;
use board::{Fabric, Finding, Gives, Kind, PartSpec, Severity};
use common::{board, board_of, close, part, state, volts};
use serde_json::json;

const SECOND: u64 = 1_000_000_000;

/// Runs for a while and looks at the supplies as whoever runs a board does.
fn run(fabric: &mut Fabric, seconds: f64) {
    let end = fabric.now() + (seconds * SECOND as f64) as u64;
    while fabric.now() < end {
        fabric.advance_to((fabric.now() + SECOND / 10).min(end));
        fabric.inspect();
    }
}
fn power(fabric: &Fabric) -> Vec<&Finding> {
    fabric.findings().iter().filter(|finding| finding.kind == Kind::Power).collect()
}

#[test]
fn a_supply_gives_its_voltage_up_to_its_current() {
    let load =
        |ohms: f64| board(&["S1 Supply POS=/5V NEG=GND volts:5 amps_max:2", &format!("R1 Resistor 1=/5V 2=GND ohms:{ohms}")]);
    let mut light = load(5.0);
    run(&mut light, 1.0);
    assert!(close(volts(&light, "/5V"), 4.95, 0.01) && power(&light).is_empty(), "{:?}", light.findings());
    assert!(close(state(&light, "S1")["amps"].as_f64(), 0.99, 0.01), "{}", state(&light, "S1"));
    let mut heavy = load(1.0);
    run(&mut heavy, 0.5);
    let [finding] = &power(&heavy)[..] else { panic!("{:?}", heavy.findings()) };
    assert!(finding.severity == Severity::Error && finding.message.contains("2 A at most"), "{}", finding.message);
    assert_eq!(state(&heavy, "S1")["tripped"], json!(true));
    assert!(volts(&heavy, "/5V").is_none_or(|volts| volts < 0.1));
    // a stronger one carries it, and is tried at once
    heavy.set("S1", "amps_max", &json!(6.0)).expect("a setting");
    run(&mut heavy, 0.1);
    assert!(close(volts(&heavy, "/5V"), 4.76, 0.01), "{:?}", volts(&heavy, "/5V"));
    assert!(heavy.set("S1", "volts", &json!(-3.0)).is_err());
}

/// A converter and a second chip that the library does not have, on a supply that comes from a jack.
fn unknown_parts(jack: &str) -> Vec<PartSpec> {
    let mut converter = part("U2 Unmodelled VIN=/5V OUT=/1V8 GND=GND");
    converter.takes = vec!["1".into()];
    converter.gives = [("2".to_owned(), Gives::Power)].into();
    let mut chip = part("U9 Unmodelled VDD=/5V GND=GND");
    chip.takes = vec!["1".into()];
    let logic = "U3 Logic A=/IN Y=- VCC=/1V8 GND=GND family:LVC1G function:1G34";
    let mut processor = part("U4 MCU VDD=/1V8 GND=GND");
    processor.takes = vec!["1".into()];
    vec![converter, chip, part(logic), processor, part(jack), part("J1 Connector 1=/5V 2=GND")]
}

#[test]
fn a_supply_that_nothing_feeds_is_named_with_all_its_parts() {
    let mut loose = part("SUPPLY-J1 Supply POS=/5V NEG=GND volts:5");
    loose.pulled_out = true;
    let mut parts = unknown_parts("R9 Resistor 1=/IN 2=GND ohms:1e4");
    parts.push(loose);
    let mut fabric = board_of(parts);
    run(&mut fabric, 1.5);
    let found = power(&fabric);
    let about = |net: &str| found.iter().position(|finding| finding.nets == [net]).unwrap_or_else(|| panic!("{net}: {found:?}"));
    let source = found[about("/5V")];
    assert_eq!(source.parts, ["U2", "U9"], "{}", source.message);
    assert!(source.message.contains("nothing supplies /5V") && source.message.contains("SUPPLY-J1"), "{}", source.message);
    // behind the converter the processor is named too, and the cause is the net before it
    let behind = found[about("/1V8")];
    assert!(behind.parts.contains(&"U4".to_owned()), "{:?}", behind.parts);
    let cause = &fabric.findings()[behind.cause.expect("a cause")];
    assert_eq!(cause.nets, ["/5V"], "{}", cause.message);
    // with the plug in it is fed
    fabric.plug("SUPPLY-J1", true).expect("a plug");
    run(&mut fabric, 0.2);
    assert!(close(volts(&fabric, "/5V"), 5.0, 0.01));
}

#[test]
fn a_supply_that_nothing_leads_to_is_an_error() {
    let mut processor = part("U4 MCU VDD=+3.3V GND=GND");
    processor.takes = vec!["1".into()];
    let powered = ["S1 Supply POS=+3V3 NEG=GND volts:3.3", "R1 Resistor 1=+3V3 2=GND ohms:1000"];
    let mut parts: Vec<PartSpec> = powered.iter().map(|line| part(line)).collect();
    parts.push(processor);
    let mut fabric = board_of(parts);
    run(&mut fabric, 1.0);
    let [finding] = &power(&fabric)[..] else { panic!("{:?}", fabric.findings()) };
    assert_eq!((finding.severity, &finding.parts[..]), (Severity::Error, &["U4".to_owned()][..]), "{}", finding.message);
    assert!(finding.message.contains("nothing supplies +3.3V"), "{}", finding.message);
}

/// The pin of a regulator inside a chip is a supply pin in many symbols too. Only a capacitor hangs on it.
#[test]
fn the_inner_supply_of_an_unknown_chip_is_no_mistake() {
    let mut chip = part("U1 Unmodelled VDD=+3V3 VCAP=Net-(U1-VCAP) VREG=/VREG GND=GND");
    chip.takes = vec!["1".into(), "2".into(), "3".into()];
    let lines = ["S1 Supply POS=+3V3 NEG=GND volts:3.3", "C1 Capacitor 1=Net-(U1-VCAP) 2=GND", "C2 Capacitor 1=/VREG 2=GND"];
    let mut parts: Vec<PartSpec> = lines.iter().map(|line| part(line)).collect();
    parts.push(chip);
    let mut fabric = board_of(parts);
    run(&mut fabric, 1.0);
    assert!(power(&fabric).is_empty(), "{:?}", fabric.findings());
}

/// An I2C bus between a master and a display module, as its master starts to talk.
fn bus(pulls: &[&str], hz: u32) -> Vec<Finding> {
    with_bus(&[&["U2 TMP117 VDD=+3V3 GND=GND SCL=/SCL SDA=/SDA ADD0=GND ALERT=-"], pulls].concat(), hz)
}
fn with_bus(others: &[&str], hz: u32) -> Vec<Finding> {
    let lines = ["S1 Supply POS=+3V3 NEG=GND volts:3.3", "U4 MCU VDD=+3V3 VSS=GND PB6=/SCL PB7=/SDA"];
    let mut fabric = board(&[&lines[..], others].concat());
    let (scl, sda) = (common::pin(&fabric, "PB6"), common::pin(&fabric, "PB7"));
    // the resistors that a program can switch on in a pin
    for line in [scl, sda] {
        fabric.drive(line, 3.3, 45e3);
    }
    run(&mut fabric, 0.1);
    fabric.i2c_rate(Some(scl), hz);
    fabric.i2c_start(Some(scl), Some(sda), 0x48, false);
    fabric.findings().iter().filter(|finding| finding.kind == Kind::Signal).cloned().collect()
}

/// UM10204 rev. 7.0, table 10: 300 ns in fast mode. 45 kOhm and 10 pF take 0.8473 x 45k x 10p = 381 ns.
#[test]
fn an_i2c_bus_without_resistors_on_the_board_is_found() {
    let [finding] = &bus(&[], 400_000)[..] else { panic!("one finding: {:?}", bus(&[], 400_000)) };
    assert_eq!((finding.severity, &finding.nets[..]), (Severity::Warning, &["/SDA".to_owned(), "/SCL".to_owned()][..]));
    for part in ["no pull-up resistors on the board", "45 kΩ inside U4", "takes 0.4 µs", "400 kHz allows 0.3 µs"] {
        assert!(finding.message.contains(part), "{part}: {}", finding.message);
    }
    // a program that looks for a module on a header: nobody is there yet
    assert_eq!(with_bus(&["J1 Connector 1=/SCL 2=/SDA 3=+3V3 4=GND"], 400_000), []);
    // nor is a rotary encoder without an entry a chip, though it is on both wires
    assert_eq!(with_bus(&["SW1 Unmodelled A=/SCL B=/SDA C=GND"], 400_000), []);
    // slow enough for them, or with resistors
    assert_eq!(bus(&[], 100_000), []);
    assert_eq!(bus(&["R1 Resistor 1=+3V3 2=/SCL ohms:4700", "R2 Resistor 1=+3V3 2=/SDA ohms:4700"], 400_000), []);
    // resistors behind a jumper or on one line only do not help the other
    let half = bus(&["R1 Resistor 1=+3V3 2=/SCL ohms:4700"], 400_000);
    assert_eq!(half.len(), 1, "{half:?}");
}

/// A display that lies beside the board hears nothing, so there is nothing to say about it.
#[test]
fn a_module_that_is_not_plugged_in_is_not_talked_to() {
    let mut display = part("DISPLAY-J3 SSD1306 VDD=+3V3 GND=GND SCL=/SCL SDA=/SDA");
    (display.external, display.pulled_out) = (true, true);
    let figures = library::Library::built_in().expect("a library").entry("oled-module").expect("an entry").defaults();
    display.params.extend(figures);
    let lines = ["S1 Supply POS=+3V3 NEG=GND volts:3.3", "U4 MCU VDD=+3V3 VSS=GND PB6=/SCL PB7=/SDA"];
    let mut parts: Vec<PartSpec> = lines.iter().map(|line| part(line)).collect();
    parts.push(display);
    let mut fabric = board_of(parts);
    let (scl, sda) = (common::pin(&fabric, "PB6"), common::pin(&fabric, "PB7"));
    for line in [scl, sda] {
        fabric.drive(line, 3.3, 45e3);
    }
    run(&mut fabric, 0.1);
    let asked = |fabric: &mut Fabric| {
        let result = fabric.i2c_start(Some(scl), Some(sda), 0x3C, false);
        fabric.i2c_stop(Some(scl));
        matches!(result, board::I2cResult::Ack)
    };
    assert!(!asked(&mut fabric));
    let about = |fabric: &Fabric| fabric.findings().iter().filter(|finding| finding.is_about("DISPLAY-J3")).count();
    assert_eq!(about(&fabric), 0, "{:?}", fabric.findings());
    fabric.plug("DISPLAY-J3", true).expect("a plug");
    run(&mut fabric, 0.1);
    assert!(asked(&mut fabric), "{:?}", fabric.findings());
}

/// Two converters in a row that the library does not have: that the second supply is dead says nothing about the board.
#[test]
fn a_supply_that_an_unknown_part_makes_is_a_gap_in_the_library() {
    let unknown = |line: &str| {
        let mut converter = part(line);
        converter.takes = vec!["1".into()];
        converter.gives = [("2".to_owned(), Gives::Signal)].into();
        converter
    };
    let mut parts = vec![part("S1 Supply POS=/5V NEG=GND volts:5")];
    parts.extend(["U1 Unmodelled VIN=/5V OUT=/2V GND=GND", "U5 Unmodelled VIN=/2V OUT=/1V2 GND=GND"].map(unknown));
    let mut processor = part("U4 MCU VDD=/1V2 GND=GND");
    processor.takes = vec!["1".into()];
    parts.push(processor);
    let mut fabric = board_of(parts);
    run(&mut fabric, 1.5);
    let finding = power(&fabric).into_iter().find(|finding| finding.nets == ["/1V2"]).expect("the supply is dead").clone();
    let cause = &fabric.findings()[finding.cause.expect("a cause")];
    assert!(cause.kind == Kind::Library && cause.parts == ["U5"], "{cause:?}");
}

/// QMK holds the wire between two halves of a keyboard high with its weakest output while it listens: the other half still sends a clear
/// low. Two outputs of the same strength leave it in the middle.
#[test]
fn outputs_against_each_other_are_judged_by_who_wins() {
    let conflict = |weak: f64| {
        let mut fabric = board(&[
            "S1 Supply POS=+3V3 NEG=GND volts:3.3",
            "U4 MCU VDD=+3V3 VSS=GND PA0=/WIRE",
            "U5 MCU VDD=+3V3 VSS=GND PA0=/WIRE",
        ]);
        let [one, other] = ["U4", "U5"].map(|part| {
            let part = fabric.part(part).expect("a part");
            fabric.pin_of(part, "PA0").expect("a pin")
        });
        fabric.drive(one, 0.0, 20.0);
        fabric.drive(other, 3.3, weak);
        run(&mut fabric, 0.1);
        fabric.findings().iter().find(|finding| finding.kind == Kind::Conflict).cloned().expect("they fight")
    };
    let clear = conflict(250.0);
    assert!(clear.severity == Severity::Warning && clear.message.contains("the stronger one wins"), "{clear:?}");
    assert_eq!(conflict(20.0).severity, Severity::Error);
}

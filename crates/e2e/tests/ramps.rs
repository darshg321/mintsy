//! A 3D printer: RAMPS 1.4 on an Arduino Mega, five A4988, a hot end, a bed and three axes, run by Marlin as its makers publish it.
//! `boards/ramps/SOURCE.md` says where the board comes from and `tools/build-ramps.sh` builds the program.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, is_here};
use serde_json::{Value, json};

struct Printer(Session);

impl Printer {
    fn new() -> Option<Self> {
        if !is_here("ramps") {
            return None;
        }
        let session = Session::load(&board("ramps"), &[]);
        session.run(1.0);
        session.ask("serial open", &json!({ "baud": 250_000 }));
        session.ask("serial read", &json!({}));
        Some(Self(session))
    }
    /// Sends a line and returns what comes back until this text.
    fn say(&self, line: &str, until: &str, seconds: u32) -> String {
        self.0.ask("serial write", &json!({ "text": line }));
        let heard = self.0.ask("serial read", &json!({ "until": until, "seconds": seconds }));
        assert_eq!(heard["found"], true, "{line}: {heard}");
        heard["text"].as_str().unwrap().to_owned()
    }
    fn state(&self, part: &str) -> Value {
        self.0.part("part", part)["state"].clone()
    }
    fn number(&self, part: &str, key: &str) -> f64 {
        self.state(part)[key].as_f64().unwrap_or_else(|| panic!("{part} has no {key}"))
    }
}
/// The number behind "T:" or "X:".
fn told(text: &str, name: &str) -> f64 {
    let after = text.split(name).nth(1).unwrap_or_else(|| panic!("no {name} in {text}"));
    after.split_whitespace().next().unwrap().parse().unwrap()
}

/// M109 waits until the hot end has its temperature. Marlin works it out from the thermistor with a table of its own.
#[test]
fn it_heats_up_and_holds_the_temperature() {
    let Some(printer) = Printer::new() else { return };
    let (cold, hot) = (told(&printer.say("M105", "B@", 5), "T:"), 200.0);
    assert!((cold - 25.0).abs() < 1.0, "{cold}");
    printer.say("M140 S50", "ok", 5);
    printer.say("M109 S200", "ok", 200);
    printer.0.run(30.0);
    for _ in 0..3 {
        printer.0.run(5.0);
        let says = told(&printer.say("M105", "B@", 5), "T:");
        let (sensor, block) = (printer.number("HOTEND", "sensor_c"), printer.number("HOTEND", "temperature_c"));
        assert!(
            (says - sensor).abs() < 1.5 && (block - hot).abs() < 4.0,
            "Marlin says {says}, the sensor has {sensor}, the block {block}"
        );
    }
    // the bed takes longer, and gets its power through a transistor and a fuse of its own
    assert!(printer.number("BED", "temperature_c") > 30.0);
    assert!(printer.0.findings("U2").is_empty() && !printer.0.has_finding("limits", "F2"));
}

/// The cable of the heater comes off while it heats: Marlin sees that it gets no warmer and stops the machine.
#[test]
fn a_heater_that_comes_loose_stops_the_printer() {
    let Some(printer) = Printer::new() else { return };
    printer.say("M104 S200", "ok", 5);
    printer.0.run(20.0);
    printer.0.set("HOTEND", "heater_connected", &json!(false));
    let heard = printer.0.ask("serial read", &json!({ "until": "kill() called", "seconds": 90 }));
    assert_eq!(heard["found"], true, "{heard}");
    assert!(heard["text"].as_str().unwrap().contains("Heating failed, system stopped! Heater_ID: E0"), "{heard}");
}

/// M303 lets the temperature swing around a value and works out the constants of its regulator from that.
#[test]
fn it_tunes_its_regulator() {
    let Some(printer) = Printer::new() else { return };
    let report = printer.say("M303 E0 S150 C3", "DEFAULT_Kd", 300);
    let gain = told(&report, "DEFAULT_Kp");
    assert!((5.0..300.0).contains(&gain), "{report}");
}

/// 3200 microsteps for a turn: 80 for each millimetre with a pulley of 20 teeth, 400 with a screw of 8 mm.
#[test]
fn it_homes_and_goes_where_it_is_told() {
    let Some(printer) = Printer::new() else { return };
    printer.say("G28", "Count", 60);
    printer.say("G1 X100 Y50 Z15 F3000", "ok", 5);
    printer.say("M400", "ok", 30);
    let place = printer.say("M114", "Count", 5);
    for (axis, plug, is) in [("X:", "X-AXIS", 100.0), ("Y:", "Y-AXIS", 50.0), ("Z:", "Z-AXIS", 15.0)] {
        let at = printer.number(plug, "position_mm");
        assert!((told(&place, axis) - is).abs() < 0.01 && (at - is).abs() < 0.2, "{plug} is at {at}: {place}");
        assert_eq!(printer.number(plug, "lost_steps"), 0.0, "{plug}");
    }
}

/// Without its 12 V the logic runs from the computer, and the motors do not: the board says which supply is missing.
#[test]
fn without_its_supply_nothing_moves() {
    let Some(printer) = Printer::new() else { return };
    printer.0.part("unplug", "PSU");
    printer.0.run(2.0);
    printer.0.ask("serial open", &json!({ "baud": 250_000 }));
    printer.say("G1 X10 F3000", "ok", 5);
    printer.0.run(2.0);
    assert_eq!(printer.number("X-AXIS", "position_mm"), 60.0);
    assert!(printer.0.has_finding("power", "+12V") || printer.0.has_finding("power", "U2"), "{:?}", printer.0.findings(""));
}

//! The motherboard of the LumenPnP, a board of other people, with the makers' own build of the 3D printer firmware Marlin.
//! boards/lumenpnp/SOURCE.md says where both come from.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, is_here};
use serde_json::json;

/// 24 V at its barrel jack, and nothing else: the board makes 5 V and 3.3 V itself, and Marlin tells the computer who it is.
#[test]
fn marlin_answers_on_the_supply_of_the_board() {
    if !is_here("lumenpnp") {
        return;
    }
    let session = Session::load(&board("lumenpnp"), &[]);
    session.run(1.0);
    // TPS54560 with 0.8 V at FB (datasheet, section 6.5) and the divider of the schematic, then an AP1117-33
    let (five, three) = (session.volts("+5V"), session.volts("+3.3V"));
    assert!((five - 5.0).abs() < 0.25 && (three - 3.3).abs() < 0.05, "{five} V and {three} V");
    session.ask("serial write", &json!({ "text": "M115" }));
    // it looks for its stepper drivers first, which takes some seconds
    let heard = session.ask("serial read", &json!({ "until": "MACHINE_TYPE:LumenPnP", "seconds": 15 }));
    assert_eq!(heard["found"], true, "{heard}");
    assert!(heard["text"].as_str().unwrap().contains("FIRMWARE_NAME:Marlin"), "{heard}");
}

/// Without its 24 V the computer's 5 V do not feed it: the board says which supply is missing.
#[test]
fn usb_alone_does_not_run_it() {
    if !is_here("lumenpnp") {
        return;
    }
    let session = Session::load(&board("lumenpnp"), &[]);
    session.part("unplug", "PSU");
    session.run(1.0);
    assert!(session.volts("+3.3V") < 1.0, "{} V", session.volts("+3.3V"));
    assert!(session.has_finding("power", "+5V") || session.has_finding("power", "+3.3V"));
}

/// Asks Marlin something and returns what it says up to its "ok".
fn marlin(session: &Session, line: &str, until: &str) -> String {
    session.ask("serial write", &json!({ "text": line }));
    let heard = session.ask("serial read", &json!({ "until": until, "seconds": 30 }));
    assert_eq!(heard["found"], true, "{line}: {heard}");
    heard["text"].as_str().unwrap().to_owned()
}
fn state(session: &Session, part: &str) -> serde_json::Value {
    session.part("part", part)["state"].clone()
}
/// "X:100.00 Y:80.00 Z:20.00 ..." as Marlin's M114 says it.
fn told(text: &str, axis: &str) -> f64 {
    let after = text.split(axis).nth(1).unwrap_or_else(|| panic!("no {axis} in {text}"));
    after.split_whitespace().next().unwrap().parse().unwrap()
}

/// Marlin writes the registers of its six drivers over one wire each, reads them back, and works out the current from them: the numbers
/// of its report M122 are its own arithmetic with 0.11 ohms.
#[test]
fn marlin_talks_to_its_stepper_drivers() {
    if !is_here("lumenpnp") {
        return;
    }
    let session = Session::load(&board("lumenpnp"), &[]);
    session.run(3.0);
    marlin(&session, "M122", "Testing J connection");
    let report = marlin(&session, "M122", "Driver registers");
    assert!(!report.contains("Error"), "{report}");
    let line = |name: &str| -> Vec<String> {
        let line = report.lines().rfind(|line| line.starts_with(name)).unwrap_or_else(|| panic!("no {name}: {report}"));
        line[name.len()..].split_whitespace().map(str::to_owned).collect()
    };
    assert_eq!(line("CS actual"), ["25/31", "17/31", "17/31", "25/31", "5/31", "5/31"]);
    assert_eq!(line("RMS current"), ["795", "994", "994", "795", "183", "183"]);
    assert_eq!(line("msteps"), ["64", "64", "64", "8", "8", "8"]);
    let text = session.ask("serial read", &json!({ "until": "Testing J connection... OK", "seconds": 5 }));
    assert_eq!(text["found"], true, "{text}");
}

/// Homing ends at the switches, and then every place that Marlin names is the place where the axis is.
#[test]
fn it_homes_and_goes_where_it_is_told() {
    if !is_here("lumenpnp") {
        return;
    }
    let session = Session::load(&board("lumenpnp"), &[]);
    session.run(3.0);
    marlin(&session, "G28", "Count");
    marlin(&session, "G1 X100 Y80 Z20 F9000", "ok");
    marlin(&session, "M400", "ok");
    let place = marlin(&session, "M114", "Count");
    for (axis, plug) in [("X:", "X-AXIS"), ("Y:", "Y-LEFT"), ("Y:", "Y-RIGHT"), ("Z:", "Z-AXIS")] {
        let (is, says) = (state(&session, plug)["position_mm"].as_f64().unwrap(), told(&place, axis));
        assert!((is - says).abs() < 0.25, "{plug} is at {is} mm, and Marlin says {says}");
    }
    // the switches have been pressed: homing found them and did not just give up
    assert!((told(&place, "X:") - 100.0).abs() < 0.01 && state(&session, "X-AXIS")["at_ends"][0] == false);
    assert!(!session.has_finding("limits", "U6"));
}

/// Something in the way of the axis: Marlin cannot know, the bench shows it.
#[test]
fn a_blocked_axis_loses_its_steps() {
    if !is_here("lumenpnp") {
        return;
    }
    let session = Session::load(&board("lumenpnp"), &[]);
    session.run(3.0);
    session.set("X-AXIS", "blocked", &json!(true));
    marlin(&session, "G91", "ok");
    marlin(&session, "G1 X20 F3000", "ok");
    marlin(&session, "M400", "ok");
    let place = marlin(&session, "M114", "Count");
    assert!((told(&place, "X:") - 20.0).abs() < 0.01, "{place}");
    let axis = state(&session, "X-AXIS");
    assert_eq!(axis["position_mm"], 60.0);
    // 40 mm for a turn of 200 steps, and they are lost in fours
    assert_eq!(axis["lost_steps"], 100.0, "{axis}");
    assert!(session.has_finding("limits", "X-AXIS"));
}

/// With one coil turned round at its connector the axis runs away from its switch.
#[test]
fn a_turned_coil_turns_the_axis_round() {
    if !is_here("lumenpnp") {
        return;
    }
    let session = Session::load(&board("lumenpnp"), &["swap J3.1 J3.2"]);
    session.run(3.0);
    marlin(&session, "G91", "ok");
    marlin(&session, "G1 X20 F3000", "ok");
    marlin(&session, "M400", "ok");
    let place = state(&session, "X-AXIS")["position_mm"].as_f64().unwrap();
    assert!((place - 40.0).abs() < 0.3, "{place}");
}

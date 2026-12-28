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

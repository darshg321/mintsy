//! One look at every board with its real firmware, quick enough for every change: `cargo test -p e2e --profile fast --test smoke`.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, icey, is_here};
use serde_json::json;

/// What comes from the only open serial port until this text.
fn hears(session: &Session, text: &str) -> String {
    let heard = session.ask("serial read", &json!({ "until": text, "seconds": 5 }));
    assert_eq!(heard["found"], true, "{text}: {heard}");
    heard["text"].as_str().unwrap().to_owned()
}

/// Betaflight finds the sensors that are on the board.
#[test]
fn smoke_mini_air() {
    if !is_here("mini-air") {
        return;
    }
    let session = Session::load(&board("mini-air"), &[]);
    session.run(2.5);
    // the command line of the firmware
    session.ask("serial write", &json!({ "text": "#" }));
    hears(&session, "help'");
    session.ask("serial write", &json!({ "text": "status" }));
    let status = hears(&session, "Arming disable flags");
    for sensor in ["ICM42688P", "BMP280", "QMC5883L"] {
        assert!(status.contains(sensor), "{sensor}: {status}");
    }
}

/// Its own firmware prints what its sensors feel.
#[test]
fn smoke_ultisense() {
    if !is_here("ultisense") {
        return;
    }
    let session = Session::load(&board("ultisense"), &[]);
    session.set("U11", "temperature_c", &json!(31.5));
    // it prints all of them in turn, once per second
    let first = hears(&session, "Hdg:");
    let heard = first + &hears(&session, "Hdg:");
    for line in ["SHT41  | 31.5°C", "SGP40  | VOC Index", "TCS340 | R:"] {
        assert!(heard.contains(line), "{line}: {heard}");
    }
}

/// The FPGA gets its design over USB, and the project's own tool reads the flash.
#[test]
fn smoke_icey() {
    let Some(project) = icey::project().filter(|_| is_here("icey")) else { return };
    let session = Session::load(&board("icey"), &[]);
    session.run(0.05);
    assert_eq!((session.processor("U2").as_str(), session.led("LED2").as_str()), ("configured", "off"));
    session.start(&project.tool(&["tools/iceyprog.py", "id"]));
    assert!(session.ends().contains("ef 40 18"));
}

//! An Arduino Nano, a board of other people, as Arduino's own tools see it. boards/nano/SOURCE.md says where it comes from; the boot loader
//! and the sketch are those that `arduino.rs` names.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, is_here, missing};
use serde_json::json;
use std::path::{Path, PathBuf};

fn tools(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tools").join(path)
}
/// avrdude and its settings, whatever the version is.
fn avrdude() -> Option<[PathBuf; 2]> {
    let versions = std::fs::read_dir(tools("arduino/data/packages/arduino/tools/avrdude")).ok()?;
    let files = |folder: PathBuf| [folder.join("bin/avrdude"), folder.join("etc/avrdude.conf")];
    versions.flatten().map(|version| files(version.path())).find(|files| files.iter().all(|file| file.is_file()))
}

/// A new Nano: the power LED is lit, and that there is no sketch yet is a remark, whatever the chip does on its way through empty flash.
#[test]
fn without_a_sketch_nothing_is_wrong() {
    if !is_here("nano") {
        return;
    }
    if !tools("avr/e2e/optiboot_atmega328.hex").is_file() {
        return missing("Optiboot");
    }
    let session = Session::load(&board("nano"), &[]);
    session.run(3.0);
    let findings = session.ask("findings", &json!({ "all": true }));
    let said = findings.to_string();
    assert!(said.contains("IC3 has no sketch yet"), "{said}");
    assert!(!said.contains("\"error\"") && !said.contains("\"warning\""), "{said}");
    assert_ne!(session.led("PWR0"), "off", "{}", session.state());
    // the wrong way round it stays dark, and that is said
    session.stop();
    let session = Session::load(&board("nano"), &["swap PWR0.1 PWR0.2"]);
    session.run(0.5);
    assert_eq!(session.led("PWR0"), "off");
    assert!(session.has_finding("silent", "PWR0"), "{}", session.ask("findings", &json!({})));
}

/// avrdude pulls DTR, which resets the chip through C4; Optiboot takes the sketch and gives it back for comparison. Then the sketch
/// itself talks over the same cable.
#[test]
fn a_sketch_goes_in_over_usb_and_talks() {
    if !is_here("nano") {
        return;
    }
    let sketch = tools("avr/e2e/uno/avr_serial.ino.hex");
    let (Some([program, settings]), true) = (avrdude(), sketch.is_file()) else { return missing("avrdude or the sketch") };
    let session = Session::load(&board("nano"), &[]);
    let write = format!("flash:w:{}:i", sketch.canonicalize().unwrap().display());
    let words =
        ["-C", settings.to_str().unwrap(), "-p", "m328p", "-c", "arduino", "-P", "/dev/ttyUSB0", "-b", "115200", "-U", &write];
    let command: Vec<String> = [program.to_str().unwrap()].into_iter().chain(words).map(str::to_owned).collect();
    session.start(&command);
    session.hears("bytes of flash verified");
    session.ends();
    // opening the port resets the board, and for a second its boot loader takes what is sent, as on a real one
    let hears = |text: &str| {
        let heard = session.ask("serial read", &json!({ "until": text, "seconds": 5 }));
        assert_eq!(heard["found"], true, "{text}: {heard}");
    };
    hears("hello from pin 13");
    session.ask("serial write", &json!({ "text": "Nano" }));
    hears("got Nano");
}

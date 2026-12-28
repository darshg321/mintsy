//! An ESP32-C3-WROOM-02 on a small board, drawn with KiCad's own symbol, in the sleeps of ESP-IDF. The sketch is built by
//! `arduino-cli compile --fqbn esp32:esp32:esp32c3 --output-dir .tools/sketches/c3_sleep crates/e2e/sketches/c3_sleep`.
#![allow(clippy::unwrap_used)]
use e2e::{Session, missing, scratch};
use serde_json::json;
use std::path::Path;

const PARTS: [(&str, &str, &str); 7] = [
    ("U1", "ESP32-C3-WROOM-02", "RF_Module:ESP32-C3-WROOM-02"),
    ("SW1", "SW_Push", "Switch:SW_Push"),
    ("R1", "10k", "Device:R"),
    ("R2", "10k", "Device:R"),
    ("R3", "10k", "Device:R"),
    ("C1", "1uF", "Device:C"),
    ("C2", "10uF", "Device:C"),
];
const NETS: [(&str, &[&str]); 6] = [
    ("GND", &["U1.9", "U1.19", "SW1.2", "C1.2", "C2.2"]),
    ("+3V3", &["U1.1", "R1.1", "R2.1", "R3.1", "C2.1"]),
    ("/EN", &["U1.2", "R1.2", "C1.1"]),
    ("/IO8", &["U1.7", "R2.2"]),
    ("/BOOT", &["U1.8", "R3.2"]),
    ("/WAKE", &["U1.18", "SW1.1"]),
];

/// The figures are those of the datasheet of the module: 130 uA in light sleep, 5 uA in deep sleep (table 6-6).
#[test]
fn a_button_ends_every_kind_of_sleep() {
    let sketch = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tools/sketches/c3_sleep/c3_sleep.ino.merged.bin");
    if !sketch.is_file() {
        return missing(sketch.display());
    }
    let folder = scratch();
    std::fs::write(folder.join("c3-module.net"), e2e::netlist(&PARTS, &NETS)).unwrap();
    let supply =
        "[plugs.PS1]\nmodel = \"Battery\"\nwires = { POS = \"U1.1\", NEG = \"U1.9\" }\nparams = { volts = 3.3, ohms = 0.05 }\n";
    let program = format!("[program.U1]\nfile = \"{}\"\n", sketch.display());
    let file = folder.join("c3-module.toml");
    std::fs::write(&file, format!("[board]\nschematic = \"c3-module.net\"\n{program}{supply}")).unwrap();
    let session = Session::load(&file, &[]);
    let microamperes = || session.ask("part", &json!({ "part": "U1" }))["processor"]["supply_amps"].as_f64().unwrap() * 1e6;
    let console = || session.ask("part", &json!({ "part": "U1" }))["processor"]["console"].to_string();
    let press = || {
        session.ask("hold", &json!({ "part": "SW1" }));
        session.run(0.1);
        session.ask("release", &json!({ "part": "SW1" }));
    };
    session.run(2.0);
    assert!(console().contains("start 1, reset 1, cause 0"), "{}", console());
    assert!((microamperes() - 130.0).abs() < 1.0, "light sleep: {}", microamperes());
    press();
    session.run(0.5);
    // causes of `esp_sleep_source_t`: 7 is a GPIO, 4 the timer
    let text = console();
    assert!(text.contains("button after 1") && text.contains("ms, cause 7"), "{text}");
    assert!(text.contains("clock after 5") && text.contains("ms, cause 4"), "{text}");
    assert!((microamperes() - 5.0).abs() < 0.5, "deep sleep: {}", microamperes());
    press();
    session.run(0.5);
    // reset reason 8 of `esp_reset_reason_t` is the end of a deep sleep
    assert!(console().contains("start 2, reset 8, cause 7"), "{}", console());
    assert_eq!(session.findings("U1"), Vec::<serde_json::Value>::new());
}

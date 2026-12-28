//! Ultisense with its own firmware, unmodified: what it prints has to be what its sensors feel.
#![allow(clippy::unwrap_used)]
use control::{Desk, Keep};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

struct Bench(Arc<Desk>);

impl Bench {
    fn new(faults: &[&str]) -> Option<Self> {
        let project = Path::new(&std::env::var_os("HOME")?).join("coding/ultisense/Ultisense.kicad_sch");
        let board = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards/ultisense");
        // boards/ultisense/board.toml says how the firmware is built
        for needed in [&project, &board.join("build/firmware.ino.merged.bin")] {
            if !needed.is_file() {
                println!("skipped: {} is missing", needed.display());
                return None;
            }
        }
        control::keep_apart();
        let bench = Self(Desk::new(Keep::Here, None));
        let name = format!("ultisense-{:?}-{}", std::thread::current().id(), std::process::id());
        bench.ask("load", &json!({ "board": board, "faults": faults, "paused": true, "name": name }));
        Some(bench)
    }
    fn ask(&self, command: &str, given: &Value) -> Value {
        let answer = self.0.call(command, given.as_object().unwrap().clone());
        answer.unwrap_or_else(|error| panic!("{command} {given}: {error}"))
    }
    fn set(&self, part: &str, key: &str, value: &Value) {
        self.ask("set", &json!({ "part": part, "key": key, "value": value }));
    }
    /// What the firmware prints in this time.
    fn printed(&self, seconds: f64) -> String {
        self.ask("run", &json!({ "seconds": seconds }));
        self.ask("serial read", &json!({}))["text"].as_str().unwrap().to_owned()
    }
    fn has_finding(&self, kind: &str, about: &str) -> bool {
        let findings = self.ask("findings", &json!({ "about": about }));
        findings["findings"].as_array().unwrap().iter().any(|finding| finding["kind"] == kind)
    }
}

/// The last line that starts with this.
fn last<'a>(text: &'a str, sensor: &str) -> &'a str {
    text.lines().rfind(|line| line.starts_with(sensor)).unwrap_or_else(|| panic!("no {sensor} in {text}"))
}

#[test]
fn the_firmware_prints_what_the_sensors_feel() {
    let Some(bench) = Bench::new(&[]) else { return };
    assert!(bench.printed(3.0).contains("ESP-ROM:esp32s3"), "it starts from the real boot ROM");
    for (celsius, humidity, heading) in [(31.5, 40.0, 90.0), (-5.0, 80.0, 270.0)] {
        bench.set("U11", "temperature_c", &json!(celsius));
        bench.set("U11", "humidity_rh", &json!(humidity));
        bench.set("U13", "heading", &json!(heading));
        bench.printed(1.5); // a reading that was on its way
        let text = bench.printed(5.0);
        assert!(last(&text, "SHT41").contains(&format!("{celsius:.1}°C  {humidity:.1}%RH")), "{text}");
        let degrees: f64 = last(&text, "QMC630").split("Hdg:").nth(1).unwrap().trim_end_matches('°').parse().unwrap();
        assert!((degrees - heading).abs() < 1.0, "{text}");
        let count = text.lines().filter(|line| line.starts_with("SHT41")).count();
        assert!((4..=6).contains(&count), "{count} readings in 5 s, and it means to give one per second");
    }
    // more light, more of everything
    let lux =
        |text: &str| -> f64 { last(text, "TCS340").split("Lux:").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap() };
    let before = lux(&bench.printed(2.0));
    bench.set("U15", "light_lux", &json!(900));
    bench.printed(1.5);
    let after = lux(&bench.printed(2.0));
    assert!((after / before - 3.0).abs() < 0.3, "from 300 to 900 lux: {before}, {after}");
}

/// The firmware announces 13 bytes of payload for 10 and uses the prefix code 03. A phone gets the wrong address, on the real
/// board too, and somebody who looks at the tag sees it.
#[test]
fn the_tag_holds_what_the_firmware_really_writes() {
    let Some(bench) = Bench::new(&[]) else { return };
    bench.printed(2.0);
    let tag = bench.ask("part", &json!({ "part": "U10" }));
    assert_eq!(tag["state"]["ndef"][0]["uri"], "http://darsh.app\u{FFFD}\0\0", "{tag}");
}

#[test]
fn one_sensor_with_its_lines_swapped() {
    let Some(bench) = Bench::new(&["swap U11.1 U11.2"]) else { return };
    let text = bench.printed(3.0);
    assert!(last(&text, "SHT41").contains("ERR") && !last(&text, "QMC630").contains("ERR"), "only this one: {text}");
    assert!(bench.has_finding("silent", "U11"));
}

#[test]
fn a_sensor_that_is_missing() {
    let Some(bench) = Bench::new(&["remove U11"]) else { return };
    let text = bench.printed(3.0);
    assert!(last(&text, "SHT41").contains("ERR") && !last(&text, "QMC630").contains("ERR"), "only this one: {text}");
}

/// Not the missing pull-up: the Arduino library switches on those inside the chip, and with them the bus still works here. On a
/// bench 45k would be slow for nine chips, but rise times are not simulated.
#[test]
fn a_bus_that_is_held_down() {
    let Some(bench) = Bench::new(&["short SDA GND"]) else { return };
    let text = bench.printed(6.0);
    // for the other two the firmware prints zeros, because it does not look whether they answered
    for sensor in ["SHT41", "SGP40"] {
        let mut lines = text.lines().filter(|line| line.starts_with(sensor)).peekable();
        assert!(lines.peek().is_some() && lines.all(|line| line.contains("ERR")), "nobody can answer: {text}");
    }
    let findings = bench.ask("findings", &json!({}));
    let names_it = |f: &Value| f["severity"] != "info" && f.to_string().contains("I2C") || f["nets"].to_string().contains("SDA");
    assert!(findings["findings"].as_array().unwrap().iter().any(names_it), "{findings}");
}

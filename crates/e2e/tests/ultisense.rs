//! Ultisense with its own firmware, unmodified: what it prints has to be what its sensors feel.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board};
use serde_json::{Value, json};

/// Switches the board on, or says what of it is not on this computer.
fn on(faults: &[&str]) -> Option<Session> {
    e2e::is_here("ultisense").then(|| Session::load(&board("ultisense"), faults))
}
/// What the firmware prints in this time.
fn printed(bench: &Session, seconds: f64) -> String {
    bench.run(seconds);
    bench.ask("serial read", &json!({}))["text"].as_str().unwrap().to_owned()
}

/// The last line that starts with this.
fn last<'a>(text: &'a str, sensor: &str) -> &'a str {
    text.lines().rfind(|line| line.starts_with(sensor)).unwrap_or_else(|| panic!("no {sensor} in {text}"))
}

#[test]
fn the_firmware_prints_what_the_sensors_feel() {
    let Some(bench) = on(&[]) else { return };
    assert!(printed(&bench, 3.0).contains("ESP-ROM:esp32s3"), "it starts from the real boot ROM");
    for (celsius, humidity, heading) in [(31.5, 40.0, 90.0), (-5.0, 80.0, 270.0)] {
        bench.set("U11", "temperature_c", &json!(celsius));
        bench.set("U11", "humidity_rh", &json!(humidity));
        bench.set("U13", "heading", &json!(heading));
        printed(&bench, 1.5); // a reading that was on its way
        let text = printed(&bench, 5.0);
        assert!(last(&text, "SHT41").contains(&format!("{celsius:.1}°C  {humidity:.1}%RH")), "{text}");
        let degrees: f64 = last(&text, "QMC630").split("Hdg:").nth(1).unwrap().trim_end_matches('°').parse().unwrap();
        assert!((degrees - heading).abs() < 1.0, "{text}");
        let count = text.lines().filter(|line| line.starts_with("SHT41")).count();
        assert!((4..=6).contains(&count), "{count} readings in 5 s, and it means to give one per second");
    }
    // more light, more of everything
    let lux =
        |text: &str| -> f64 { last(text, "TCS340").split("Lux:").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap() };
    let before = lux(&printed(&bench, 2.0));
    bench.set("U15", "light_lux", &json!(900));
    printed(&bench, 1.5);
    let after = lux(&printed(&bench, 2.0));
    assert!((after / before - 3.0).abs() < 0.3, "from 300 to 900 lux: {before}, {after}");
}

/// The firmware announces 13 bytes of payload for 10 and uses the prefix code 03. A phone gets the wrong address, on the real
/// board too, and somebody who looks at the tag sees it.
#[test]
fn the_tag_holds_what_the_firmware_really_writes() {
    let Some(bench) = on(&[]) else { return };
    printed(&bench, 2.0);
    let tag = bench.ask("part", &json!({ "part": "U10" }));
    assert_eq!(tag["state"]["ndef"][0]["uri"], "http://darsh.app\u{FFFD}\0\0", "{tag}");
}

#[test]
fn one_sensor_with_its_lines_swapped() {
    let Some(bench) = on(&["swap U11.1 U11.2"]) else { return };
    let text = printed(&bench, 3.0);
    assert!(last(&text, "SHT41").contains("ERR") && !last(&text, "QMC630").contains("ERR"), "only this one: {text}");
    assert!(bench.has_finding("silent", "U11"));
}

#[test]
fn a_sensor_that_is_missing() {
    let Some(bench) = on(&["remove U11"]) else { return };
    let text = printed(&bench, 3.0);
    assert!(last(&text, "SHT41").contains("ERR") && !last(&text, "QMC630").contains("ERR"), "only this one: {text}");
}

/// Not the missing pull-up: the Arduino library switches on those inside the chip, and with them the bus still works here. On a
/// bench 45k would be slow for nine chips, but rise times are not simulated.
#[test]
fn a_bus_that_is_held_down() {
    let Some(bench) = on(&["short SDA GND"]) else { return };
    let text = printed(&bench, 6.0);
    // for the other two the firmware prints zeros, because it does not look whether they answered
    for sensor in ["SHT41", "SGP40"] {
        let mut lines = text.lines().filter(|line| line.starts_with(sensor)).peekable();
        assert!(lines.peek().is_some() && lines.all(|line| line.contains("ERR")), "nobody can answer: {text}");
    }
    let findings = bench.ask("findings", &json!({}));
    let names_it = |f: &Value| f["severity"] != "info" && f.to_string().contains("I2C") || f["nets"].to_string().contains("SDA");
    assert!(findings["findings"].as_array().unwrap().iter().any(names_it), "{findings}");
}

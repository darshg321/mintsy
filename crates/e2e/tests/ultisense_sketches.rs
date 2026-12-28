//! Everything on Ultisense that its own firmware does not use, with small sketches and the libraries people use for these parts.
//! To build them, from the root of BoardSim, for each `S` of `ultisense_i2c`, `ultisense_card` and `ultisense_sound`:
//!
//!     arduino-cli lib install "Adafruit SSD1306" "Adafruit MCP23017 Arduino Library" ICM45605
//!     arduino-cli compile --fqbn esp32:esp32:esp32s3:CDCOnBoot=cdc,USBMode=hwcdc --output-dir .tools/sketches/S crates/e2e/sketches/S
//!
//! What has to come out was set at a sensor, stands in a datasheet or in the sketch.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, is_here, missing, scratch};
use serde_json::{Value, json};
use std::path::Path;

fn with_sketch(sketch: &str) -> Option<Session> {
    let program = format!("../../.tools/sketches/{sketch}/{sketch}.ino.merged.bin");
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join(program);
    if !program.is_file() {
        missing(program.display());
        return None;
    }
    if !is_here("ultisense") {
        return None;
    }
    let file = scratch().join(format!("{sketch}.toml"));
    let text = format!(
        "[board]\nextends = \"{}\"\nname = \"{sketch}\"\n[program.U1]\nfile = \"{}\"\n",
        board("ultisense/board.toml").display(),
        program.display()
    );
    std::fs::write(&file, text).unwrap();
    Some(Session::load(&file, &[]))
}

/// What the sketch prints in this time.
fn printed(session: &Session, seconds: f64) -> String {
    session.run(seconds);
    session.ask("serial read", &json!({}))["text"].as_str().unwrap().to_owned()
}
fn last<'a>(text: &'a str, start: &str) -> &'a str {
    text.lines().rfind(|line| line.starts_with(start)).unwrap_or_else(|| panic!("no {start} in {text}"))
}
/// The number behind a word.
fn number(line: &str, word: &str) -> f64 {
    let mut words = line.split_whitespace().skip_while(|own| *own != word);
    words.nth(1).and_then(|number| number.parse().ok()).unwrap_or_else(|| panic!("no {word} in {line}"))
}

#[test]
fn motion_display_expander_and_buttons() {
    let Some(session) = with_sketch("ultisense_i2c") else { return };
    // somebody holds a push button between GPB0 and ground, both on headers
    session.ask("plug", &json!({ "part": "BTN1", "model": "Switch", "wires": { "1": "J7.9", "2": "J6.2" } }));
    let start = printed(&session, 1.0);
    for wanted in ["display 1", "expander 1", "imu 0"] {
        assert!(start.contains(wanted), "{wanted}: {start}");
    }

    // the board is turned
    session.set("U14", "accel_g", &json!([0.5, -0.25, 0.8]));
    session.set("U14", "gyro_dps", &json!([10.0, -20.0, 300.0]));
    let text = printed(&session, 0.5);
    assert_eq!(last(&text, "accel"), "accel 0.50 -0.25 0.80 gyro 10.0 -20.0 300.0");
    // blocks of ten samples at 100 Hz, each announced by an interrupt
    let line = last(&text, "fifo");
    let (blocks, ms) = (number(line, "blocks"), number(line, "at"));
    assert!(line.starts_with("fifo z 0.80") && (blocks - ms / 100.0).abs() <= 2.0, "{line}");

    // a frame, a square and a word
    let screen = session.screen("U12");
    let lit = |x: usize, y: usize| screen.rgb[(y * 128 + x) * 3..][..3].iter().any(|value| *value > 40);
    assert_eq!((screen.width, screen.height), (128, 64));
    assert!((0..128).all(|x| lit(x, 0) && lit(x, 63)) && (0..64).all(|y| lit(0, y) && lit(127, y)), "the frame");
    assert!((0..16).all(|i| lit(8 + i, 40 + i)) && !lit(7, 40) && !lit(24, 55), "the square");
    // the H of the 5 x 7 font: two bars, and one between them in the middle
    let letter: Vec<String> = (8..15).map(|y| (8..13).map(|x| if lit(x, y) { '#' } else { '.' }).collect()).collect();
    assert_eq!(letter, ["#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"]);

    // one of the eight outputs is high, and it moves on
    let mut seen = Vec::new();
    for _ in 0..8 {
        let high: Vec<usize> = (0..8).filter(|pin| session.volts(&format!("GPA{pin}")) > 3.0).collect();
        assert_eq!(high.len(), 1, "{high:?}");
        if !seen.contains(&high[0]) {
            seen.push(high[0]);
        }
        session.run(0.12);
    }
    assert!(seen.len() >= 6, "{seen:?}");

    // the inputs have pull-ups; the expander says by interrupt that one has changed
    let before = last(&printed(&session, 0.3), "changes").to_owned();
    assert!(before.contains("changes 0 port B FF"), "{before}");
    session.part("hold", "BTN1");
    session.part("hold", "SW2");
    let held = last(&printed(&session, 0.3), "changes").to_owned();
    assert!(number(&held, "changes") >= 1.0 && held.contains("port B FE") && held.ends_with("boot 0"), "{held}");
    session.part("release", "BTN1");
    session.part("release", "SW2");
    let after = last(&printed(&session, 0.3), "changes").to_owned();
    assert!(after.contains("port B FF") && after.ends_with("boot 1"), "{after}");
}

#[test]
fn a_card_in_its_socket() {
    let Some(session) = with_sketch("ultisense_card") else { return };
    let text = printed(&session, 2.0);
    // 3 is CARD_SDHC of the library; "line 0" to "line 999" with their line ends are 8890 bytes
    for wanted in ["card type 3, 64 MB", "log.txt has 8890 bytes, 1000 lines, same"] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
    let image = scratch().join("ultisense-card.img");
    session.ask("memory", &json!({ "part": "SD1", "file": image }));
    let bytes = std::fs::read(&image).unwrap();
    assert!(bytes.len() == 64 << 20 && bytes.windows(17).any(|part| part == b"line 998\nline 999"), "the file is on the card");

    session.part("unplug", "SD1");
    printed(&session, 0.6);
    assert_eq!(printed(&session, 1.5).trim_end().lines().last(), Some("no card"));
    session.part("plug", "SD1");
    assert!(printed(&session, 2.0).contains("  log.txt 8890"), "what was written stays");
}

#[test]
fn a_tone_in_the_room() {
    let Some(session) = with_sketch("ultisense_sound") else { return };
    // MSM261DGT003: -26 dBFS at 94 dB sound pressure, 1 kHz
    for (hz, db, level) in [(1000.0, 94.0, -26.0), (440.0, 74.0, -46.0)] {
        session.set("U5", "tone_hz", &json!(hz));
        session.set("U5", "sound_db", &json!(db));
        let text = printed(&session, 0.6);
        let line = last(&text, "heard");
        assert!(
            (number(line, "heard") - hz).abs() <= 10.0 && (number(line, "at") - level).abs() < 1.0,
            "{hz} Hz, {db} dB: {line}"
        );
    }
}

/// The converter rests at 0 V and the amplifier at half its supply, with no capacitor between them. So nothing is heard, and
/// the simulation says what is wrong with. With capacitors put in by hand the tones of the sketch come out.
#[test]
fn a_tone_from_the_speakers() {
    let Some(session) = with_sketch("ultisense_sound") else { return };
    let listen = |speaker: &str| {
        let heard = session.ask("sound", &json!({ "part": speaker, "seconds": 0.3 }));
        let figure = |key: &str| heard[key].as_f64().unwrap_or(0.0);
        (figure("rises_per_second"), figure("effective_volts"))
    };
    session.run(0.5);
    for part in ["U8", "LS1", "LS2"] {
        assert!(session.findings(part).iter().any(|finding| finding["severity"] == "error"), "{part}");
    }
    assert!(listen("LS1").1 < 0.01 && listen("LS2").1 < 0.01);

    for (capacitor, net, pad) in [("CX1", "Net-(U8-INL)", "U8.7"), ("CX2", "Net-(U8-INR)", "U8.10")] {
        session.ask("fault", &json!({ "fault": format!("cut {pad}") }));
        let wires = json!({ "1": net, "2": pad });
        session.ask("plug", &json!({ "part": capacitor, "model": "Capacitor", "wires": wires, "params": { "farads": 1e-6 } }));
    }
    session.run(0.5);
    // PCM5102A: 2.1 V effective at full scale, here 1000 of 32768. PAM8403: 24 dB, less by 470 Ohm in front of its 18 kOhm
    let volts = 2.1 * 1000.0 / 32768.0 * 15.8 * 18e3 / (18e3 + 470.0);
    for (speaker, hz) in [("LS1", 1200.0), ("LS2", 500.0)] {
        let (rises, effective) = listen(speaker);
        assert!((rises - hz).abs() < 5.0 && (effective / volts - 1.0).abs() < 0.05, "{speaker}: {rises} Hz, {effective} V");
    }
    let speakers = [session.findings("LS1"), session.findings("LS2")].concat();
    assert!(!speakers.iter().any(|finding| finding["severity"] == "error"), "{speakers:?}");
}

/// Charging, with the real mistake of the board and without it.
#[test]
fn the_charger_and_its_lamps() {
    if !is_here("ultisense") {
        return;
    }
    let session = Session::load(&board("ultisense"), &[]);
    let state = |part: &str| session.ask("part", &json!({ "part": part }))["state"].clone();
    let amps = |value: &Value| value.as_f64().unwrap_or_else(|| panic!("{value}"));
    // the speakers would take more than the charger gets from USB
    for speaker in ["LS1", "LS2"] {
        session.set(speaker, "connected", &json!(false));
    }
    session.run(2.0);
    // "Leaving ILIM unconnected disables all charging" (BQ24075, table 5-1), and the board leaves it open
    assert_eq!(state("BAT1")["charging"], false);
    assert!(session.has_finding("silent", "U3") || session.has_finding("power", "U3"), "{:?}", session.findings("U3"));
    // the lamps for "power good" and "charging" hang between an output that only pulls down and ground
    assert_eq!((session.led("D1").as_str(), session.led("D2").as_str()), ("off", "off"));
    let said = format!("{:?}", session.findings("U3"));
    assert!(said.contains("PGOOD") && said.contains("CHG"), "{said}");

    // a resistor held to the pin
    session.ask(
        "plug",
        &json!({ "part": "RX", "model": "Resistor", "wires": { "1": "U3.12", "2": "GND" }, "params": { "ohms": 1600 } }),
    );
    session.run(2.0);
    assert_eq!(state("BAT1")["charging"], true);
    // EN1 high, EN2 low: at most 500 mA from USB for board and battery together. ISET: 890 / 1800 Ohm = 0.494 A
    let (input, charge) = (amps(&state("U3")["input_amps"]), amps(&state("U3")["charge_amps"]));
    assert!(input > 0.4 && input <= 0.5 && charge > 0.2 && charge < 0.494, "{input} A in, {charge} A into the battery");
    let power = session.ask("consumption", &json!({}));
    assert!(power["being_charged"][0]["part"] == "BAT1" && !power["parts"].to_string().contains("BAT1"), "{power}");
    // too hot to charge
    session.set("TH1", "temperature_c", &json!(60));
    session.run(0.5);
    assert_eq!(amps(&state("U3")["charge_amps"]), 0.0);
}

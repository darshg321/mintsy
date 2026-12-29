//! Olimex's ESP32-C3-DevKit-Lipo, a board of other people, with the release of MicroPython: what somebody types at its prompt over USB
//! reaches the pins, and esptool talks to the chip. `tools/fetch-board.sh olimex-esp32-c3` and `tools/fetch-olimex-esp32-c3.sh`
//! get what these tests need.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board};
use serde_json::json;
use std::path::{Path, PathBuf};

fn tools() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tools")
}

fn on(faults: &[&str]) -> Option<Session> {
    e2e::is_here("olimex-esp32-c3").then(|| Session::load(&board("olimex-esp32-c3"), faults))
}

/// Types a line at the prompt and returns what comes back within a third of a second, the echo included.
fn enter(session: &Session, line: &str) -> String {
    session.ask("serial write", &json!({ "text": line }));
    session.run(0.3);
    heard(session)
}
fn heard(session: &Session) -> String {
    session.ask("serial read", &json!({}))["text"].as_str().unwrap().to_owned()
}

#[test]
fn the_prompt_moves_the_pins() {
    let Some(session) = on(&[]) else { return };
    session.run(2.0);
    // the port of the computer opens when it finds the device, which may be after the greeting
    let greeting = format!("{}{}", heard(&session), enter(&session, "import sys; print(sys.implementation)"));
    assert!(greeting.contains("ESP32C3 module with ESP32-C3"), "{greeting}");
    assert!((session.volts("+3.3V") - 3.3).abs() < 0.1, "{}", session.volts("+3.3V"));

    // the LED hangs between 3.3 V and GPIO8
    enter(&session, "from machine import Pin, ADC; led = Pin(8, Pin.OUT); led.value(0)");
    assert_eq!(session.led("LED1"), "green");
    enter(&session, "led.value(1)");
    assert_eq!(session.led("LED1"), "off");

    let button = "button = Pin(9, Pin.IN); print('button', button.value())";
    assert!(enter(&session, button).contains("\nbutton 1"));
    session.ask("hold", &json!({ "part": "BUT1" }));
    assert!(enter(&session, "print('button', button.value())").contains("\nbutton 0"));
    session.ask("release", &json!({ "part": "BUT1" }));
}

/// Nothing is wired to the I2C bus: a scan finds nobody, and that takes the time of 112 addresses at 100 kHz.
#[test]
fn nobody_answers_on_the_empty_bus() {
    let Some(session) = on(&[]) else { return };
    session.run(2.0);
    heard(&session);
    let scan = "from machine import I2C, Pin; bus = I2C(0, scl=Pin(3), sda=Pin(7), freq=100000); print('found', bus.scan())";
    let text = enter(&session, scan);
    assert!(text.contains("\nfound []"), "{text}");
}

/// The button of the board is the boot button: held while the board gets power, the chip waits for a download.
#[test]
fn the_boot_button_asks_for_a_download() {
    let Some(session) = on(&[]) else { return };
    session.ask("hold", &json!({ "part": "BUT1" }));
    session.run(1.0);
    assert_eq!(session.processor("U3"), "waiting for a download");
    assert!(session.has_finding("program", "U3"));
}

/// `crates/e2e/sketches/button_and_led`, built by
/// `arduino-cli compile --fqbn esp32:esp32:esp32c3:CDCOnBoot=cdc --output-dir .tools/sketches/S crates/e2e/sketches/S`, and the packed
/// esptool that comes with the same installation.
fn esptool(session: &Session, arguments: &[&str]) -> Option<String> {
    let folder = tools().join("arduino/data/packages/esp32/tools/esptool_py");
    let Some(program) = std::fs::read_dir(&folder).ok().and_then(|versions| versions.flatten().next()) else {
        e2e::missing(folder.display());
        return None;
    };
    let words = [program.path().join("esptool").to_str().unwrap(), "--port", "/dev/ttyACM0"].map(str::to_owned);
    session.start(&words.into_iter().chain(arguments.iter().map(|word| (*word).to_owned())).collect::<Vec<_>>());
    Some(session.ends())
}

/// esptool finds the chip that runs MicroPython at its USB port, brings it into its boot ROM, runs its stub there, looks at the flash and
/// starts the program again. Nothing is prepared for that, on either side.
#[test]
fn esptool_finds_the_chip_of_the_running_board() {
    let Some(session) = on(&[]) else { return };
    session.run(2.0);
    let Some(about) = esptool(&session, &["flash-id"]) else { return };
    for words in ["ESP32-C3 (QFN32) (revision v0.", "USB-Serial/JTAG", "Stub flasher running", "Detected flash size: 4MB"] {
        assert!(about.contains(words), "{words}: {about}");
    }
    session.run(2.0);
    heard(&session);
    assert!(enter(&session, "print(6 * 7)").contains(
        "
42"
    ));
}

/// TP4054 with 10 kOhm at PROG: 1000 V / 10 kOhm = 100 mA (page 4 of its datasheet) while the board runs from USB. Without the cable the
/// board goes on from the cell.
#[test]
fn a_cell_is_charged_and_takes_over() {
    if !e2e::is_here("olimex-esp32-c3") {
        return;
    }
    let file = e2e::scratch().join("olimex-with-cell.toml");
    let cell = "[plugs.CELL]\nmodel = \"LiPo\"\nvalue = \"LiPo cell\"\nwires = { POS = \"BAT1.1\", NEG = \"BAT1.2\" }\n";
    let base = board("olimex-esp32-c3/board.toml");
    std::fs::write(&file, format!("[board]\nextends = \"{}\"\nname = \"olimex-with-cell\"\n{cell}", base.display())).unwrap();
    let session = Session::load(&file, &[]);
    session.run(1.0);
    let state = |part: &str| session.ask("part", &json!({ "part": part }))["state"].clone();
    assert_eq!(state("U1")["state"], "charging");
    assert!((state("CELL")["amps"].as_f64().unwrap() + 0.1).abs() < 0.002, "{}", state("CELL"));
    assert_eq!(session.led("CHARGING1"), "yellow");
    session.ask("unplug", &json!({ "part": "USB1" }));
    session.run(0.5);
    assert_eq!(session.led("CHARGING1"), "off");
    assert!(state("CELL")["amps"].as_f64().unwrap() > 0.01, "{}", state("CELL"));
    assert!((session.volts("+3.3V") - 3.25).abs() < 0.1, "{}", session.volts("+3.3V"));
    assert_eq!(session.processor("U3"), "running");
}

/// The way of everybody with such a board: esptool writes another program over the one that runs, checks it and starts it, with
/// the files and addresses of an upload from Arduino. Nothing is prepared for that, on either side.
#[test]
fn esptool_puts_another_program_on_the_running_board() {
    let folder = tools().join("sketches/button_and_led");
    let files = [("0x0", "bootloader.bin"), ("0x8000", "partitions.bin"), ("0x10000", "bin")];
    let files = files.map(|(at, kind)| (at, folder.join(format!("button_and_led.ino.{kind}"))));
    if let Some((_, file)) = files.iter().find(|(_, file)| !file.is_file()) {
        return e2e::missing(file.display());
    }
    let Some(session) = on(&[]) else { return };
    session.run(2.0);
    let program = || session.ask("board", &json!({}))["programs"]["U3"].as_str().unwrap().to_owned();
    assert!(program().ends_with(".bin"), "{}", program());
    if esptool(&session, &["erase-flash"]).is_none() {
        return;
    }
    session.run(1.0);
    assert!(session.has_finding("program", "U3"), "there is no program any more");
    assert!(program().starts_with("nothing: erased at"), "{}", program());
    let mut words = vec!["write-flash"];
    words.extend(files.iter().flat_map(|(at, file)| [*at, file.to_str().unwrap()]));
    let Some(written) = esptool(&session, &words) else { return };
    assert_eq!(written.matches("Hash of data verified").count(), 3, "{written}");
    session.run(1.5);
    assert!(program().starts_with("written by another program at"), "{}", program());
    let over = session.ask("findings", &json!({ "about": "U3" }))["over"].clone();
    assert!(over[0]["message"].as_str().unwrap().contains("no bootloader") && over[0]["until"].is_number(), "{over}");
    assert_eq!(session.led("LED1"), "off");
    session.ask("hold", &json!({ "part": "BUT1" }));
    session.run(0.1);
    assert_eq!(session.led("LED1"), "green");
    let text = heard(&session);
    assert!(text.contains("pressed, start 1 of ESP32-C3, 160 MHz"), "{text}");
    assert_eq!(session.findings("U3"), Vec::<serde_json::Value>::new());
}

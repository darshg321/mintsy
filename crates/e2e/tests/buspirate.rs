//! A Bus Pirate 5 REV10 runs the firmware of its makers, unchanged: it tells its board revision by the charge of a capacitor, colours its
//! LEDs and its display over an SPI bus that it shares with two shift registers and a NAND flash, and answers at its prompt over USB. Then
//! it feeds a compass from its own supply, which it regulates and measures itself, and finds and reads it over I2C.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board};
use serde_json::json;
use std::path::PathBuf;

const PORT: &str = "U103 port 1";

/// The Bus Pirate with a compass at its pins. `None` when its files or its firmware are not here.
fn with_a_compass(name: &str) -> Option<(Session, PathBuf)> {
    let bus_pirate = board("buspirate5").join("board.toml");
    if !e2e::is_here("buspirate5") {
        return None;
    }
    let folder = std::env::temp_dir().join(format!("boardsim-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let wires = "wires = { VCC = \"J301.1\", SDA = \"J301.2\", SCL = \"J301.3\", GND = \"J301.10\" }";
    let toml = format!(
        "[board]\nextends = \"{}\"\n[plugs.COMPASS]\nmodel = \"Qmc5883l\"\n{wires}\n",
        bus_pirate.canonicalize().unwrap().display()
    );
    std::fs::write(folder.join("board.toml"), toml).unwrap();
    Some((Session::load(&folder.join("board.toml"), &[]), folder))
}

/// Without the colours and other commands for a terminal.
fn plain(heard: &str) -> String {
    let mut plain = String::new();
    let mut rest = heard;
    while let Some(at) = rest.find("\u{1b}[") {
        plain += &rest[..at];
        let end = rest[at + 2..].find(|c: char| c.is_ascii_alphabetic()).map_or(rest.len(), |end| at + 3 + end);
        rest = &rest[end..];
    }
    plain + rest
}
/// Types a line and returns all that comes back until this text is there, which has to be within ten seconds.
#[track_caller]
fn say(session: &Session, line: &str, until: &str) -> String {
    session.ask("serial write", &json!({ "port": PORT, "raw": true, "text": format!("{line}\r") }));
    let mut heard = String::new();
    for _ in 0..50 {
        session.run(0.2);
        heard += session.ask("serial read", &json!({ "port": PORT }))["text"].as_str().unwrap();
        if plain(&heard).contains(until) {
            return plain(&heard);
        }
    }
    panic!("{line:?} got no {until:?}: {:?}", plain(&heard));
}
/// To the first prompt. It listens once it has looked at its storage.
fn begin(session: &Session) {
    session.run(3.0);
    session.ask("serial open", &json!({ "port": PORT }));
    session.run(2.0);
    say(session, "", "VT100 compatible color mode? (Y/n)>");
    say(session, "n", "HiZ>");
}

#[test]
fn it_measures_and_scans() {
    let Some((session, folder)) = with_a_compass("buspirate") else { return };
    session.run(3.0);
    // red LEDs would say that the firmware is for another revision of the board
    let leds: Vec<String> = ["LED701", "LED703", "LED705", "LED720"].map(|led| session.led(led)).to_vec();
    assert!(leds.iter().any(|colour| colour != "off" && !colour.ends_with("0000")), "{leds:?}");
    let screen = session.screen("LCD201");
    let colours: std::collections::BTreeSet<&[u8]> = screen.rgb.chunks(3).collect();
    assert_eq!((screen.width, screen.height), (240, 320));
    assert!(colours.len() > 20, "{} colours", colours.len());
    assert_eq!(session.usb_devices(), 1);
    begin(&session);
    let about = say(&session, "i", "Active mode: HiZ");
    assert!(about.contains("Bus Pirate 5 REV10"), "{about}");
    // 13: the NAND flash answers and has no file system yet
    assert!(about.contains("Storage mount error: 13"), "{about}");

    say(&session, "m", "x to exit");
    say(&session, "5", "I2C speed");
    say(&session, "100", "Clock stretching"); // kHz
    say(&session, "", "I2C>");
    assert!(session.volts("VREF_VOUT") < 0.1);
    say(&session, "W 3.3", "Vref/Vout pin: 3.3V");
    let volts = session.volts("VREF_VOUT");
    assert!((3.2..3.4).contains(&volts), "{volts}");
    say(&session, "P", "Pull-up resistors: Enabled");
    let found = say(&session, "scan", "W/R pairs");
    assert!(found.contains("0x0D (0x1A W) (0x1B R)") && found.contains("1 W/R pairs"), "{found}");
    // register 0Dh of the QMC5883L is its identity, FFh
    let read = say(&session, "[0x1a 0x0d [0x1b r:1]", "I2C STOP");
    assert!(read.contains("TX: 0x1A ACK 0x0D ACK") && read.contains("RX: 0xFF"), "{read}");

    // its pins, by its own commands
    say(&session, "A 5", "IO5 set to OUTPUT: 1");
    say(&session, "a 6", "IO6 set to OUTPUT: 0");
    let (high, low) = (session.volts("BPIO5"), session.volts("BPIO6"));
    assert!(high > 3.1 && low < 0.3, "{high} {low}");
    std::fs::remove_dir_all(folder).unwrap();
}

/// Its firmware brings a flash translation layer and a file system for 128 MB of NAND flash.
#[test]
fn it_formats_its_flash() {
    let Some((session, folder)) = with_a_compass("buspirate-disk") else { return };
    begin(&session);
    say(&session, "format", "Erase the internal storage?");
    say(&session, "y", "Are you sure?");
    let heard = say(&session, "y", "Storage mounted");
    assert!(heard.contains("Format success!"), "{heard}");
    say(&session, "mkdir logs", "HiZ>");
    let listed = say(&session, "ls", "1 dirs, 0 files");
    assert!(listed.contains("logs/"), "{listed}");
    std::fs::remove_dir_all(folder).unwrap();
}

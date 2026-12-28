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

/// Types a line and returns what comes back within some seconds, without the colours.
fn say(session: &Session, line: &str, seconds: f64) -> String {
    session.ask("serial write", &json!({ "port": PORT, "raw": true, "text": format!("{line}\r") }));
    session.run(seconds);
    let heard = session.ask("serial read", &json!({ "port": PORT }))["text"].as_str().unwrap().to_owned();
    let mut plain = String::new();
    let mut rest = heard.as_str();
    while let Some(at) = rest.find("\u{1b}[") {
        plain += &rest[..at];
        let end = rest[at + 2..].find(|c: char| c.is_ascii_alphabetic()).map_or(rest.len(), |end| at + 3 + end);
        rest = &rest[end..];
    }
    plain + rest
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
    session.ask("serial open", &json!({ "port": PORT }));
    session.run(1.0);
    let asked = say(&session, "", 1.0);
    assert!(asked.contains("VT100 compatible color mode? (Y/n)>"), "{asked:?}");
    assert!(say(&session, "n", 1.0).contains("HiZ>"));
    let about = say(&session, "i", 1.0);
    assert!(about.contains("Bus Pirate 5 REV10") && about.contains("Active mode: HiZ"), "{about}");
    // 13: the NAND flash answers and has no file system yet
    assert!(about.contains("Storage mount error: 13"), "{about}");

    assert!(say(&session, "m", 1.0).contains("5. I2C"));
    say(&session, "5", 1.0);
    say(&session, "100", 1.0); // kHz
    assert!(say(&session, "", 1.0).contains("I2C>"));
    assert!(session.volts("VREF_VOUT") < 0.1);
    let supply = say(&session, "W 3.3", 1.5);
    assert!(supply.contains("Vref/Vout pin: 3.3V"), "{supply}");
    let volts = session.volts("VREF_VOUT");
    assert!((3.2..3.4).contains(&volts), "{volts}");
    assert!(say(&session, "P", 1.0).contains("Pull-up resistors: Enabled"));
    let found = say(&session, "scan", 1.0);
    assert!(found.contains("0x0D (0x1A W) (0x1B R)") && found.contains("1 W/R pairs"), "{found}");
    // register 0Dh of the QMC5883L is its identity, FFh
    let read = say(&session, "[0x1a 0x0d [0x1b r:1]", 1.0);
    assert!(read.contains("TX: 0x1A ACK 0x0D ACK") && read.contains("RX: 0xFF"), "{read}");

    // its pins, by its own commands
    say(&session, "A 5", 0.5);
    say(&session, "a 6", 0.5);
    let (high, low) = (session.volts("BPIO5"), session.volts("BPIO6"));
    assert!(high > 3.1 && low < 0.3, "{high} {low}");
    std::fs::remove_dir_all(folder).unwrap();
}

/// Its firmware brings a flash translation layer and a file system for 128 MB of NAND flash.
#[test]
fn it_formats_its_flash() {
    let Some((session, folder)) = with_a_compass("buspirate-disk") else { return };
    session.run(3.0);
    session.ask("serial open", &json!({ "port": PORT }));
    session.run(1.0);
    say(&session, "", 1.0);
    say(&session, "n", 1.0);
    assert!(say(&session, "format", 1.0).contains("Erase the internal storage?"));
    assert!(say(&session, "y", 0.5).contains("Are you sure?"));
    let heard = say(&session, "y", 5.0);
    assert!(heard.contains("Format success!") && heard.contains("FAT16"), "{heard}");
    say(&session, "mkdir logs", 1.0);
    let list = say(&session, "ls", 1.0);
    assert!(list.to_lowercase().contains("logs"), "{list}");
    std::fs::remove_dir_all(folder).unwrap();
}

//! The Icepi Zero with the gateware of its maker's examples: an LFE5U-25F with HDMI, SDRAM and an FT231X. Skipped where the board
//! or a bitstream is missing: `tools/fetch-board.sh icepi-zero` and `tools/build-icepi-zero.sh` bring them.
#![allow(clippy::unwrap_used)]
use e2e::Session;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What is plugged in: a computer at the debug port, which also supplies the board, and a monitor.
const PLUGS: &str = r#"
[plugs.PC1]
model = "UsbHost"
wires = { VBUS = ["J5.A4", "J5.B4"], GND = ["J5.A1", "J5.B1"], DP = "J5.A6", DM = "J5.A7", CC = "J5.A5" }
[plugs.MON1]
model = "HdmiMonitor"
wires = { "D2+" = "J2.2", "D2-" = "J2.3", "D1+" = "J2.5", "D1-" = "J2.6", "D0+" = "J2.8", "D0-" = "J2.9", "CK+" = "J2.11", "CK-" = "J2.12", HPD = "J2.19", "+5V" = "J2.18", GND = "J2.13" }
[plugs.SD1]
model = "SdCard"
wires = { DAT2 = "J6.1", DAT3 = "J6.2", CMD = "J6.3", VDD = "J6.4", CLK = "J6.5", GND = "J6.6", DAT0 = "J6.7", DAT1 = "J6.8" }
"#;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn bitstream(name: &str) -> Option<PathBuf> {
    let file = root().join(".ref/firmware/icepi-zero").join(format!("{name}.bit"));
    if !file.exists() {
        e2e::missing(file.display());
        return None;
    }
    Some(file)
}
/// The board with one of the examples in its flash, or without any program. No time has passed.
fn board(example: Option<&str>, test: &str) -> Option<Session> {
    if !root().join(".ref/boards/icepi-zero/hardware/v1.3/icepi-zero.kicad_sch").exists() {
        e2e::missing("the board, .ref/boards/icepi-zero");
        return None;
    }
    let program = match example {
        Some(name) => format!("[program.U1]\nfile = \"{}\"\ninto = \"U12\"\n", bitstream(name)?.display()),
        None => String::new(),
    };
    let schematic = root().join(".ref/boards/icepi-zero/hardware/v1.3/icepi-zero.kicad_sch");
    let folder = e2e::scratch().join(format!("icepi-zero-{test}"));
    std::fs::create_dir_all(&folder).unwrap();
    let text = format!("[board]\nname = \"icepi-zero\"\nschematic = \"{}\"\n{program}{PLUGS}", schematic.display());
    std::fs::write(folder.join("board.toml"), text).unwrap();
    Some(Session::load(&folder, &[]))
}
/// Runs until the FPGA has its design. After power-up it clears its memory for 33 ms, and then reads the flash.
fn configured(session: &Session) {
    for _ in 0..40 {
        session.run(0.01);
        if session.processor("U1") == "configured" {
            return;
        }
    }
    panic!("U1 is {}: {:?}", session.processor("U1"), session.findings("U1"));
}
fn part(session: &Session, name: &str) -> Value {
    session.ask("part", &json!({ "part": name }))["state"].clone()
}

#[test]
fn blinky_counts_on_the_leds() {
    let Some(session) = board(Some("blinky"), "blinky") else { return };
    configured(&session);
    let errors: Vec<Value> = session.findings("U1").into_iter().filter(|finding| finding["severity"] == "error").collect();
    assert!(errors.is_empty(), "{errors:#?}");
    // "0.67 s per blink": bit 24 of a counter of 50 MHz counts up the five LEDs
    let lit = |session: &Session| (1..=5).filter(|n| session.led(&format!("D{n}")) != "off").count();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..4 {
        seen.insert(lit(&session));
        session.run(0.671);
    }
    assert!(seen.contains(&1) && seen.len() >= 2, "{seen:?}");
}

/// 640 x 480 with 25 MHz: red grows downwards and green to the right (`dvi_out.sv`).
#[test]
fn the_monitor_shows_the_picture_of_the_dvi_example() {
    let Some(session) = board(Some("dvi"), "dvi") else { return };
    configured(&session);
    session.run(0.055);
    let monitor = part(&session, "MON1");
    assert_eq!(monitor["signal"], "640x480 at 60 Hz", "{monitor}");
    assert_eq!(monitor["pixel_mhz"], 25.0);
    let screen = session.screen("MON1");
    assert_eq!((screen.width, screen.height), (640, 480));
    let pixel = |x: usize, y: usize| [0, 1, 2].map(|c| screen.rgb[3 * (640 * y + x) + c]);
    let [red, green, blue] = pixel(100, 100);
    // the colours move on after the first pixel of each frame, which still has the ones of before
    for (x, y) in [(101, 100), (100, 101), (300, 200), (639, 479), (1, 0)] {
        let expected = [red.wrapping_add((y as i32 - 100) as u8), green.wrapping_add((x as i32 - 100) as u8), blue];
        assert_eq!(pixel(x, y), expected, "at {x}, {y}");
    }
    assert!(!session.has_finding("signal", "MON1"), "{:#?}", session.findings("MON1"));
}

/// "UART transmission example": every character comes back.
#[test]
fn the_serial_port_echoes() {
    let Some(session) = board(Some("uart"), "uart") else { return };
    configured(&session);
    // the computer takes its time to look at a new USB device
    session.run(0.3);
    session.ask("serial write", &json!({ "text": "hello Icepi" }));
    let heard = session.ask("serial read", &json!({ "until": "Icepi", "seconds": 2 }));
    assert_eq!(heard["found"], true, "{heard}");
}

/// The maker's first example with the SDRAM never drives its clock enable (Yosys: "`sdram_cke` is used but has no driver"), which the
/// tools make a low level of. So the memory hears nothing.
#[test]
fn a_memory_without_clock_enable_is_deaf() {
    let Some(session) = board(Some("sdram"), "sdram") else { return };
    configured(&session);
    // the PLL locks after 15 ms at most, and the design holds itself in reset for as long
    session.run(0.03);
    let memory = part(&session, "U11");
    assert_eq!(memory["clock_mhz"], 100.0, "{memory}");
    assert_eq!(memory["writes"], 0, "{memory}");
    assert!(session.has_finding("silent", "U11"), "{:#?}", session.findings("U11"));
}

/// `third-party/memtest`: random numbers go into all of the memory at 85.7 MHz and are read again.
#[test]
fn the_sdram_passes_the_memory_test() {
    let Some(session) = board(Some("memtest"), "memtest") else { return };
    configured(&session);
    // it begins when the PLL has locked, 15 ms after power-up at most
    session.run(0.018);
    let memory = part(&session, "U11");
    assert!(memory["writes"].as_u64() > Some(1_000) && memory["refreshes"].as_u64() > Some(10), "{memory}");
    assert!(session.findings("U11").is_empty(), "{:#?}", session.findings("U11"));
}

/// `boards/icepi-zero/designs/card.v`, our own, asks the card in the socket over SPI who it is.
#[test]
fn the_card_answers() {
    let Some(session) = board(Some("card"), "card") else { return };
    configured(&session);
    let heard = session.ask("serial read", &json!({ "until": "done", "seconds": 2 }));
    // SD Physical Layer Specification, 7.3.2: idle, and the voltage range and pattern of CMD8 come back
    assert!(heard["text"].as_str().unwrap().contains("01 01000001AA done"), "{heard}");
}

/// `openFPGALoader`, unmodified, finds the board on USB, and loads the FPGA through the FT231X, bit by bit.
#[test]
fn the_usual_tool_loads_the_fpga_over_usb() {
    let tool = root().join(".tools/oss-cad/oss-cad-suite/bin/openFPGALoader");
    if !tool.exists() {
        e2e::missing(tool.display());
        return;
    }
    let Some(design) = bitstream("counter") else { return };
    let Some(session) = board(None, "tool") else { return };
    // the computer takes its time to look at a new USB device
    session.run(0.3);
    // it waits for each transfer for so long by the clock on the wall, which may be too short on a busy computer
    let mut told = String::new();
    for _ in 0..4 {
        session.start(&[tool.display().to_string(), "-b".into(), "icepi-zero".into(), design.display().to_string()]);
        let result = session.ask("exec read", &json!({ "seconds": 1000 }));
        told = result["output"].as_str().unwrap().to_owned();
        if result["exit_code"] == 0 {
            break;
        }
    }
    assert!(told.contains("100"), "{told}");
    session.run(0.01);
    assert_eq!(session.processor("U1"), "configured");
}

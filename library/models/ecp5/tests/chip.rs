//! The whole chip on a board: how it gets its bitstream, and what its pads do. Times and levels are those of the data sheet
//! (FPGA-DS-02012) and of the configuration guide (FPGA-TN-02039), functions those of the Verilog in `designs/board.v`.
#![allow(clippy::unwrap_used)]
mod common;
mod rig;
use board::{Clock, Kind, Level};
use rig::{Rig, part};
use serde_json::json;
use std::path::Path;

/// Where the ports of `board.v` are.
const PLACES: [(&str, &str); 12] = [
    ("clk", "M1"),
    ("key", "C4"),
    ("led", "E13"),
    ("fast", "D14"),
    ("passed", "E12"),
    ("turned", "C13"),
    ("lane", "D13"),
    ("other", "K15"),
    ("bus", "K16"),
    ("seen", "L16"),
    ("locked", "L15"),
    ("slow", "G3"),
];
const OSCILLATOR: Clock = Clock { start: 0, rising: true, hertz: 50_000_000, divider: 1 };

/// Builds `designs/board.v`, once for all tests. `more`: options for `ecppack`.
fn bitstream(name: &str, more: &[&str]) -> Option<Vec<u8>> {
    let [yosys, nextpnr, pack] = ["yosys", "nextpnr-ecp5", "ecppack"].map(common::tool);
    let (yosys, nextpnr, pack) = (yosys?, nextpnr?, pack?);
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/designs/board.v");
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ecp5-board-{name}"));
    std::fs::create_dir_all(&folder).unwrap();
    let file = |name: &str| folder.join(name).to_str().unwrap().to_string();
    let verilog = std::fs::read_to_string(&source).unwrap();
    if std::fs::read_to_string(file("top.v")).unwrap_or_default() != verilog || !Path::new(&file("top.bit")).exists() {
        let place = |(port, ball): &(&str, &str)| {
            format!("LOCATE COMP \"{port}\" SITE \"{ball}\";\nIOBUF PORT \"{port}\" IO_TYPE=LVCMOS33 DRIVE=8 PULLMODE=UP;\n")
        };
        std::fs::write(file("top.lpf"), PLACES.iter().map(place).collect::<String>()).unwrap();
        let script = format!("read_verilog {}; synth_ecp5 -top top -json {}", source.to_str().unwrap(), file("top.json"));
        common::run(&yosys, &["-q", "-p", &script]);
        let [json, lpf, config] = ["top.json", "top.lpf", "top.config"].map(file);
        let arguments = ["-q", "--25k", "--package", "CABGA256", "--json", &json, "--lpf", &lpf, "--textcfg", &config];
        common::run(&nextpnr, &arguments);
        common::run(&pack, &[more, &[&config, &file("top.bit")]].concat());
        std::fs::write(file("top.v"), verilog).unwrap();
    }
    Some(std::fs::read(file("top.bit")).unwrap())
}

#[test]
fn boots_from_flash_with_the_sequence_and_timing_of_the_data_sheet() {
    let Some(image) = bitstream("fast", &["--compress", "--freq", "38.8"]) else { return };
    let mut rig = Rig::with_flash(&image);
    rig.clock("M1", OSCILLATOR);
    rig.run(1_000_000);
    assert_eq!((rig.level("DONE"), rig.level("INITN")), (Level::Low, Level::Low));
    assert_eq!(rig.level("E13"), Level::Low, "pads are open with a weak pull-down");
    let clear = rig.wait("INITN", Level::High, 10_000, 100_000_000).expect("INITN goes high");
    assert!((32_900_000..33_100_000).contains(&clear), "tICFG, {clear} ns");
    let done = rig.wait("DONE", Level::High, 1_000, 2_000_000_000).expect("DONE goes high") - clear;
    // some bytes at 2.4 MHz until the frequency is known, then the rest at 38.8 MHz
    let slowest = image.len() as u64 * 8_000 / 2_400 * 1_000;
    let fastest = image.len() as u64 * 8 * 10_000 / 388;
    assert!(done > fastest && done < fastest + slowest / 100, "{done} ns, {} bytes, {fastest} ns at least", image.len());
    let log = rig.state("U2")["log"].clone();
    assert!(log[0].as_str().unwrap().starts_with("03000000 "), "{log}");
    assert!(log.as_array().unwrap().len() == 1);
    rig.run(20_000);
    // bit 11 of a counter of 50 MHz changes every 40.96 us
    rig.wait("E13", Level::Low, 10, 100_000).unwrap();
    let first = rig.wait("E13", Level::High, 10, 100_000).unwrap();
    let second = rig.wait("E13", Level::Low, 10, 100_000).unwrap();
    assert!((second - first).abs_diff(40_960) <= 20, "{}", second - first);
    let findings: Vec<_> = rig.board.findings().iter().filter(|finding| finding.is_about("U1")).collect();
    assert!(findings.is_empty(), "{findings:?}");

    // a pulse on PROGRAMN starts it over; it takes the design away at once
    rig.drive("PROGRAMN", false);
    rig.run(1_000);
    assert_eq!((rig.level("DONE"), rig.level("INITN")), (Level::Low, Level::Low));
    rig.release("PROGRAMN");
    rig.wait("DONE", Level::High, 1_000_000, 2_000_000_000).expect("it boots again");
}

#[test]
fn says_what_is_wrong_with_the_contents_of_the_flash() {
    let Some(image) = bitstream("plain", &[]) else { return };
    let mut empty = Rig::with_flash(&[]);
    empty.run(400_000_000);
    let finding = empty.finding(Kind::Program);
    assert!(finding.evidence.iter().any(|e| e.shows.contains("FF FF FF FF")), "{finding:?}");
    assert!(!empty.is_done() && empty.level("INITN") == Level::Low);

    let mut broken = image.clone();
    let middle = broken.len() / 2;
    broken[middle] ^= 4;
    let mut rig = Rig::with_flash(&broken);
    rig.run(4_000_000_000);
    let finding = rig.finding(Kind::Silent);
    assert!(finding.evidence.iter().any(|e| e.shows.contains("checksum")), "{finding:?}");

    // the IDCODE of an LFE5U-45F
    let mut other = image;
    let at = other.windows(8).position(|bytes| bytes == [0xE2, 0, 0, 0, 0x41, 0x11, 0x10, 0x43]).unwrap();
    other[at + 6] = 0x20;
    let mut rig = Rig::with_flash(&other);
    rig.run(100_000_000);
    let finding = rig.finding(Kind::Silent);
    assert!(finding.evidence.iter().any(|e| e.shows.contains("LFE5U-45F")), "{finding:?}");
}

#[test]
fn takes_a_bitstream_over_jtag_as_the_tools_send_it() {
    let Some(image) = bitstream("small", &["--compress"]) else { return };
    // mode pins open: nothing but JTAG
    let mut rig = Rig::new(&[], [true; 3], Vec::new());
    rig.clock("M1", OSCILLATOR);
    rig.drive("TCK", false);
    rig.run(40_000_000);
    rig.walk("111110");
    assert_eq!(rig.register(0xE0), 0x4111_1043, "IDCODE");
    // the order of openFPGALoader: enable, erase, address, burst, disable
    for command in [0x1C, 0xC6, 0x0E, 0x46] {
        rig.instruction(command);
        rig.scan("100", [false; 8]);
        rig.walk("0000");
    }
    let status = rig.register(0x3C);
    assert!(status >> 9 & 1 == 1 && status >> 8 & 1 == 0 && status >> 12 & 3 == 0, "{status:08X}");
    rig.instruction(0x7A);
    let bits: Vec<bool> = image.iter().flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1)).collect();
    rig.scan("100", bits);
    rig.run(10_000);
    let status = rig.register(0x3C);
    assert!(status >> 8 & 1 == 1 && status >> 13 & 1 == 0, "DONE and no failure: {status:08X}");
    rig.instruction(0x26);
    assert!(rig.is_done());
    rig.run(200_000);
    rig.wait("E13", Level::High, 1_000, 100_000).expect("the counter runs");
    rig.wait("E13", Level::Low, 1_000, 100_000).expect("the counter runs");

    // the way to the flash: read four bytes of it through the chip
    rig.instruction(0x3A);
    let bits =
        |bytes: &[u8]| -> Vec<bool> { bytes.iter().flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1)).collect() };
    let out = rig.scan("100", bits(&[0x03, 0, 0, 0, 0, 0]));
    assert!(out[32..48].iter().all(|bit| *bit), "an empty flash");
}

#[test]
fn clocks_and_fast_bits_leave_as_such() {
    let Some(image) = bitstream("fast", &["--compress", "--freq", "38.8"]) else { return };
    let ear = |name: &str, pad: &str| part(name, "Ear", &json!({}), &[("IN", pad)]);
    let ears = vec![ear("E1", "D13"), ear("E2", "K15"), ear("E4", "C13"), ear("E5", "D14")];
    let mut rig = Rig::new(&image, [false, true, false], ears);
    rig.clock("M1", OSCILLATOR);
    rig.wait("DONE", Level::High, 1_000_000, 2_000_000_000).unwrap();
    // FPGA-DS-02012, "sysCLOCK PLL Timing": it may take 15 ms to lock, and until then something runs already
    rig.run(3_000_000);
    assert_eq!(rig.level("L15"), Level::Low, "the PLL is locked");
    assert!(rig.announced("E12").is_some());
    rig.run(13_000_000);
    assert_eq!(rig.level("L15"), Level::High, "the PLL is not locked");
    // 50 MHz / 2 * 5 = 125 MHz, a fifth of it, and both edges of 125 MHz
    let near = |value: &serde_json::Value, hertz: f64| (value.as_f64().unwrap_or(0.0) / hertz - 1.0).abs() < 1e-9;
    let [lane, single, turned, fast] = ["E1", "E2", "E4", "E5"].map(|name| rig.state(name));
    assert_eq!(rig.announced("E12").map(|clock| clock.hz()), Some(125e6));
    assert!(near(&fast["clock"], 25e6) && near(&turned["clock"], 25e6), "{turned} {fast}");
    // one of them falls where the other rises
    assert_ne!(fast["rising"], turned["rising"]);
    assert!(near(&lane["hertz"], 125e6), "{}", lane["hertz"]);
    let bits = lane["bits"].as_str().unwrap();
    assert!(lane["count"].as_u64().unwrap() > 500_000 && lane["gaps"] == 0, "{} {}", lane["count"], lane["gaps"]);
    // the pattern of the Verilog, whose highest two bits leave first
    let tail = &bits[bits.len() - 700..];
    let start = tail.find("0010111").unwrap();
    assert!(tail[start..].as_bytes().chunks(7).all(|seven| "0010111".as_bytes().starts_with(seven)), "{tail}");
    // a plain flip-flop has a bit per period, which are two here, and every second one of the same row
    let halved: Vec<u8> = "0010111".repeat(2).bytes().step_by(2).collect();
    let bits = single["bits"].as_str().unwrap();
    let pairs: Vec<&[u8]> = bits.as_bytes()[bits.len() - 140..].chunks(2).collect();
    assert!(pairs.iter().all(|pair| pair[0] == pair[1]), "{bits}");
    let row: Vec<u8> = pairs.iter().map(|pair| pair[0]).collect();
    assert!((0..7).any(|shift| row[shift..].chunks(7).all(|seven| halved.starts_with(seven))), "{bits}");
}

#[test]
fn pads_listen_drive_and_let_go() {
    let Some(image) = bitstream("fast", &["--compress", "--freq", "38.8"]) else { return };
    let mut rig = Rig::with_flash(&image);
    rig.clock("M1", OSCILLATOR);
    rig.drive("C4", false);
    rig.wait("DONE", Level::High, 1_000_000, 2_000_000_000).unwrap();
    rig.run(1_000_000);
    // key low: the bus is an input with a pull-up
    assert_eq!((rig.level("K16"), rig.level("L16")), (Level::High, Level::High));
    rig.drive("K16", false);
    rig.run(100);
    assert_eq!(rig.level("L16"), Level::Low);
    rig.release("K16");
    rig.drive("C4", true);
    rig.run(100);
    let levels: Vec<Level> = (0..64)
        .map(|_| {
            rig.run(20);
            assert_eq!(rig.level("K16"), rig.level("L16"));
            rig.level("K16")
        })
        .collect();
    let changes = levels.windows(2).filter(|two| two[0] != two[1]).count();
    assert_eq!(changes, 4, "bit 4 of the counter changes every 320 ns");
}

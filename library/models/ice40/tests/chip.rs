//! The whole chip on a board: how it gets its bitstream, and what its pads do. Times and levels are those of the data
//! sheets, functions those of the Verilog in `designs/`.
#![allow(clippy::unwrap_used)]
mod common;
mod rig;
use board::{Clock, Kind, Level, SerialByte};
use common::{build_file, run, scratch};
use rig::{Rig, flash, part};
use serde_json::json;
use std::path::{Path, PathBuf};

/// Builds `designs/<design>.v`, with pins given as `port=pin`.
fn build(design: &str, name: &str, parameters: &[(&str, u32)], pins: &str) -> Option<PathBuf> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/designs").join(format!("{design}.v"));
    let pins: Vec<String> = pins.split_whitespace().map(|pair| format!("set_io {}\n", pair.replace('=', " "))).collect();
    build_file(&source, name, parameters, &pins.concat())
}

const BOARD_PINS: &str = "a=6 y=9 oe=10 pad=11 seen=12 ddr=13 blink=18 outside=35 third=19 RGB0=39 RGB1=40 RGB2=41";
fn board_design(test: &str) -> Option<PathBuf> {
    build("board", &format!("chip_{test}"), &[], BOARD_PINS)
}

#[test]
fn boots_from_flash_with_the_sequence_and_timing_of_the_data_sheet() {
    let Some(file) = board_design("boot") else { return };
    let mut rig = Rig::with_flash(&file);
    rig.drive("6", false);
    rig.run(1_000_000);
    assert_eq!(rig.level("CDONE"), Level::Low, "CDONE is low before the configuration");
    assert_eq!(rig.level("9"), Level::High, "pads are open with a weak pull-up");
    let size = std::fs::read(&file).unwrap().len() as u64;
    let done = rig.wait("CDONE", Level::High, 1_000, 200_000_000).expect("CDONE goes high");
    // 1.2 ms of clearing, wake-up and 10 us, five bytes of command, then the image at 12 MHz
    let expected = 1_200_000 + 10_000 + (1 + 5 + size) * 8 * 1_000 / 12;
    assert!(done.abs_diff(expected) < 5_000, "{done} ns instead of {expected}");
    assert!(done < 140_000_000, "tCONFIG");
    assert_eq!(rig.level("9"), Level::High, "Y = !A: still the pull-up");
    rig.drive("6", true);
    // command B9 and 49 clocks; A = 1 makes Y low as soon as the pads are alive
    let alive = rig.wait("9", Level::Low, 100, 20_000).expect("pads come alive") - done;
    assert!((4_000..6_500).contains(&alive), "49 clocks and a command after CDONE, not {alive} ns");
    let log = rig.flash_log();
    assert_eq!(log.len(), 3, "{log:?}");
    assert!(log[0].ends_with("AB 1") && log[1].contains(" B000000 ") && log[2].ends_with("B9 1"), "{log:?}");
    assert_eq!(rig.findings(), Vec::<&str>::new());
}

#[test]
fn crossed_data_lines_keep_it_trying() {
    let Some(file) = board_design("crossed") else { return };
    let mut rig = Rig::new(vec![flash(&file, "P17", "P14")], &json!({}));
    rig.run(60_000_000);
    assert!(!rig.is_done());
    assert!(rig.flash_log().len() > 6, "it goes on trying: {:?}", rig.flash_log());
    let finding = rig.finding(Kind::Silent);
    let shows = |what: &str| finding.evidence.iter().any(|e| e.what.contains(what) || e.shows.contains(what));
    assert!(shows("FF FF FF FF") && shows("on P14") && shows("on P17"), "{finding:?}");
    // loading it as a slave works all the same
    rig.load(&std::fs::read(&file).unwrap());
    assert!(rig.is_done());
}

#[test]
fn an_empty_flash_leaves_it_unconfigured() {
    let mut rig = Rig::with_flash(Path::new("/nowhere"));
    rig.run(20_000_000);
    rig.finding(Kind::Program);
    assert!(!rig.is_done());
    // the image of another chip is another mistake, and must not hide behind the first one
    rig.load(&common::image_of_384(1, 0x20));
    let programs = rig.findings().iter().filter(|kind| **kind == Kind::Program.name()).count();
    assert_eq!(programs, 2, "{:?}", rig.board.findings());
}

#[test]
fn takes_its_bitstream_as_slave() {
    let Some(file) = board_design("slave") else { return };
    let image = std::fs::read(&file).unwrap();
    let mut rig = Rig::new(Vec::new(), &json!({}));
    rig.drive("6", true);
    rig.enter_slave();
    // the image ends with the wake-up command 01 06 and a byte of nothing
    let end = image.windows(2).rposition(|w| w == [0x01, 0x06]).unwrap() + 2;
    rig.shift(&image[..end - 1]);
    assert!(!rig.is_done());
    rig.shift(&image[end - 1..end]);
    assert!(rig.is_done(), "CDONE after the wake-up command");
    rig.drive("16", true);
    rig.shift(&[0; 6]);
    assert_eq!(rig.level("9"), Level::High, "48 clocks are not enough");
    rig.shift(&[0]);
    assert_eq!(rig.level("9"), Level::Low, "49 clocks are");
    // the reset wipes it
    rig.drive("CRESET", false);
    rig.run(1_000);
    assert_eq!((rig.level("CDONE"), rig.level("9")), (Level::Low, Level::High));
    assert_eq!(rig.findings(), Vec::<&str>::new());
}

/// A USB chip or microcontroller sends whole bytes and characters; the fabric makes edges of them.
#[test]
fn takes_whole_bytes_from_a_master() {
    let Some(file) = board_design("bytes") else { return };
    let mut rig = Rig::new(Vec::new(), &json!({}));
    rig.drive("6", true);
    rig.enter_slave();
    rig.drive("15", false);
    let [clock, data] = ["15", "17"].map(|pin| Some(rig.hand(pin)));
    let send = |rig: &mut Rig, bytes: &[u8]| {
        for byte in bytes {
            rig.run(1_333);
            rig.board.spi_transfer(clock, data, None, *byte, 6_000_000, 0);
        }
        rig.run(3_000);
    };
    send(&mut rig, &std::fs::read(&file).unwrap());
    assert!(rig.is_done(), "{:?}", rig.findings());
    rig.drive("16", true);
    send(&mut rig, &[0; 7]);
    assert_eq!(rig.level("9"), Level::Low, "Y = !A");
    // B at 115200: a start bit, 0x42 from the lowest bit up, a stop bit, inverted by the design
    rig.record(&["9"]);
    let input = rig.hand("6");
    let byte = SerialByte::new(0x42, 115_200);
    rig.board.send_serial(input, byte);
    rig.run(200_000);
    let edges: Vec<Level> = rig.log.iter().skip(1).map(|edge| edge.2).collect();
    assert_eq!(edges, [Level::High, Level::Low, Level::High, Level::Low, Level::High, Level::Low], "{:?}", rig.log);
    assert_eq!(rig.findings().iter().filter(|kind| **kind != "level").count(), 0, "{:?}", rig.findings());
}

#[test]
fn says_why_it_refuses_a_bitstream() {
    let Some(file) = board_design("refuse") else { return };
    let image = std::fs::read(&file).unwrap();
    let load = |image: &[u8]| {
        let mut rig = Rig::new(Vec::new(), &json!({}));
        rig.load(image);
        assert!(!rig.is_done());
        rig
    };
    let mut broken = image.clone();
    broken[50_000] ^= 1;
    let problem = |rig: &Rig| rig.finding(Kind::Silent).evidence.iter().find(|e| e.what == "problem").unwrap().shows.clone();
    assert!(problem(&load(&broken)).contains("checksum"));
    assert!(problem(&load(&vec![0xFF; 1000])).contains("7E AA 99 7E"));
    assert!(problem(&load(b"this is not a bitstream, it is only text")).contains("7E AA 99 7E"));
    // sent before the chip has cleared its memory
    let mut rig = Rig::new(Vec::new(), &json!({}));
    rig.drive("15", true);
    rig.drive("16", false);
    rig.drive("CRESET", false);
    rig.run(1_000);
    rig.drive("CRESET", true);
    rig.run(100_000);
    rig.shift(&image[..200]);
    rig.finding(Kind::Signal);
}

#[test]
fn pads_do_what_the_verilog_says() {
    let Some(file) = board_design("pads") else { return };
    let led = |net: &str, reference: &str| part(reference, "Resistor", &json!({ "ohms": 100.0 }), &[("1", "+3V3"), ("2", net)]);
    let mut rig = Rig::new(vec![led("P39", "R39"), led("P40", "R40"), led("P41", "R41")], &json!({}));
    rig.drive("6", false);
    rig.drive("10", false);
    rig.load(&std::fs::read(&file).unwrap());
    rig.run(200_000);

    assert_eq!(rig.level("9"), Level::High);
    rig.drive("6", true);
    rig.run(100);
    assert_eq!(rig.level("9"), Level::Low);

    // two outputs against each other leave a voltage that is neither low nor high; the input chooses all the same
    for (volts, shows) in [(1.0, Level::High), (1.8, Level::Low), (1.0, Level::High), (3.3, Level::Low)] {
        let hand = rig.hand("6");
        rig.board.drive(hand, volts, 20.0);
        rig.run(100);
        // it has to pass through a real level in between, because the board tells only about changes
        assert_eq!(rig.level("9"), shows, "{volts} V, Y = !A");
        rig.drive("6", volts < 1.4);
        rig.run(100);
    }
    rig.drive("6", true);
    rig.run(100);

    // open drain with the pull-up of the pad
    assert_eq!((rig.level("11"), rig.level("12")), (Level::High, Level::High));
    rig.drive("11", false);
    rig.run(100);
    assert_eq!(rig.level("12"), Level::Low, "the pad is read while it is open");
    rig.release("11");
    rig.drive("10", true);
    rig.run(100);
    assert_eq!((rig.level("11"), rig.level("12")), (Level::Low, Level::Low));

    // 12 MHz divided by 1024, and the clock itself through a DDR pad
    let edges = rig.edges("18", 1_000_000);
    let periods = edges.windows(3).map(|w| w[2].0 - w[0].0);
    assert!(edges.len() >= 23 && periods.into_iter().all(|p| p.abs_diff(85_333) <= 1), "{edges:?}");
    let edges = rig.edges("13", 1_000);
    assert_eq!(edges.len(), 24, "12 MHz has 24 edges in a microsecond: {edges:?}");

    // a clock that is only announced: 15 MHz / 3
    rig.clock("35", Clock { start: rig.now, rising: true, hertz: 15_000_000, divider: 1 });
    let edges = rig.edges("19", 10_000);
    assert!((99..=101).contains(&edges.len()), "5 MHz has 100 edges in 10 us, not {}", edges.len());

    // constant current sinks, half mode: 2 mA (off now), 6 mA and 12 mA through 100 ohms
    let amps = |pin: &str| (3.3 - rig.volts(pin).unwrap()) / 100.0 * 1e3;
    assert!(amps("39").abs() < 0.01 && (amps("40") - 6.0).abs() < 0.3 && (amps("41") - 12.0).abs() < 0.6);
    assert!(rig.findings().iter().all(|kind| *kind == "level"), "{:?}", rig.board.findings());
}

#[test]
fn the_pll_locks_and_makes_its_frequency() {
    // the output of the PLL takes the place of pad 35, which is the reference input too
    for (from_pad, pins) in [(0, "reset=6 outside=31 locked=9 half=10 raw=11"), (1, "reset=6 outside=35 locked=9 half=10 raw=11")]
    {
        let Some(file) = build("pll", &format!("chip_pll{from_pad}"), &[("FROM_PAD", from_pad)], pins) else { return };
        // this chip runs slow, as the one on the real board that these figures come from
        let mut rig = Rig::new(Vec::new(), &json!({ "hfosc_hz": 47.866e6 }));
        rig.drive("6", true);
        if from_pad == 1 {
            rig.clock("35", Clock { start: 0, rising: true, hertz: 12_000_000, divider: 1 });
        }
        rig.load(&std::fs::read(&file).unwrap());
        rig.run(300_000);
        assert_eq!(rig.level("9"), Level::Low, "held in reset");
        rig.drive("6", false);
        let start = rig.now;
        let locked = rig.wait("9", Level::High, 1_000, 200_000).expect("it locks") - start;
        assert!((40_000..60_000).contains(&locked), "tLOCK is 50 us, not {locked} ns");
        let mut hertz = |pin: &str| {
            let edges = rig.edges(pin, 10_000_000);
            (edges.len() - 1) as f64 * 128.0 / (edges.last().unwrap().0 - edges[0].0) as f64 * 1e9
        };
        let reference = if from_pad == 1 { 12e6 } else { 47.866e6 / 4.0 };
        let (fast, raw) = (hertz("10"), hertz("11"));
        assert!((fast / (reference * 67.0 / 32.0) - 1.0).abs() < 1e-5, "{fast}");
        assert!((raw / (47.866e6 / 4.0) - 1.0).abs() < 1e-4, "{raw}");
    }
}

#[test]
fn warm_and_cold_boot_go_through_the_table_of_the_applet() {
    let mut files = Vec::new();
    for number in 0..4 {
        let pins = "go=6 s0=9 s1=10 n0=11 n1=12";
        let Some(file) = build("boot", &format!("chip_image{number}"), &[("NUMBER", number)], pins) else { return };
        files.push(file.to_str().unwrap().to_string());
    }
    let folder = scratch("chip_multi");
    let mut arguments = vec!["-p1", "-o", "multi.bin"];
    arguments.extend(files.iter().map(String::as_str));
    run("icemulti", &folder, &arguments);
    let mut rig = Rig::with_flash(&folder.join("multi.bin"));
    for (pin, high) in [("6", false), ("9", true), ("10", true)] {
        rig.drive(pin, high);
    }
    let shown = |rig: &Rig| (rig.level("12") == Level::High, rig.level("11") == Level::High);
    rig.wait("CDONE", Level::High, 10_000, 200_000_000).unwrap();
    rig.run(100_000);
    assert_eq!(shown(&rig), (false, true), "-p1: image 1 at power-on");
    rig.drive("6", true);
    rig.run(100_000);
    assert!(!rig.is_done(), "it starts over");
    rig.drive("6", false);
    rig.wait("CDONE", Level::High, 10_000, 200_000_000).unwrap();
    rig.run(100_000);
    assert_eq!(shown(&rig), (true, true), "S1 S0 = 3");
}

#[test]
fn needs_its_supplies() {
    let Some(file) = board_design("supplies") else { return };
    let mut rig = Rig::with_flash(&file);
    rig.wait("CDONE", Level::High, 10_000, 200_000_000).unwrap();
    rig.run(100_000);
    rig.board.set("PS2", "volts", &json!(0.0)).unwrap();
    rig.run(1_000_000);
    assert!(!rig.chip.is_configured());
    rig.run(500_000_000); // it might come up late
    assert!(rig.finding(Kind::Silent).evidence.iter().any(|e| e.what == "VCC" && e.shows.starts_with('0')));
    rig.board.set("PS2", "volts", &json!(1.2)).unwrap();
    rig.wait("CDONE", Level::High, 10_000, 200_000_000).expect("it starts again from the flash");
}

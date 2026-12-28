//! Real gateware: the bitstreams and sources in `~/coding/icey/firmware` (or `$ICEY_FIRMWARE`), whose README records what
//! the real board did. The tests are skipped where that folder is missing.
#![allow(clippy::unwrap_used)]
mod common;
mod rig;
use board::{Clock, Level, Ns};
use common::{Random, build_file, run, scratch};
use rig::{Rig, flash};
use serde_json::json;
use std::fmt::Write;
use std::path::PathBuf;

fn firmware(file: &str) -> Option<PathBuf> {
    let folder = std::env::var_os("ICEY_FIRMWARE").map(PathBuf::from);
    let folder = folder.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join("coding/icey/firmware")))?;
    let path = folder.join(file);
    if !path.exists() {
        eprintln!("SKIPPED: there is no {}", path.display());
        return None;
    }
    Some(path)
}

/// Starts a design from a flash that is wired as it should be. Pins 14 to 17 are free afterwards: the flash sleeps.
fn boot(file: &std::path::Path, params: &serde_json::Value) -> Rig {
    let mut rig = Rig::new(vec![flash(file, "P14", "P17")], params);
    rig.drive("6", true);
    rig.drive("46", true);
    rig.wait("CDONE", Level::High, 10_000, 200_000_000).expect("it configures itself");
    rig
}

#[test]
fn uart_echo_and_button() {
    let (Some(source), Some(pins)) = (firmware("examples/uart_flash/top.v"), firmware("icey.pcf")) else { return };
    let Some(file) = build_file(&source, "icey_uart", &[], &std::fs::read_to_string(pins).unwrap()) else { return };
    let mut rig = boot(&file, &json!({}));
    rig.run(1_000_000);
    rig.record(&["47"]);
    let text = b"Hello, FPGA! \x00\xFF\x55\xAA";
    for byte in text {
        rig.send("46", &[*byte], 115_200);
        rig.run(200_000);
    }
    assert_eq!(rig.heard("47", 115_200), text);
    // 'b' tells the button: 1 while it is not pressed
    rig.record(&["47"]);
    rig.send("46", b"b", 115_200);
    rig.run(200_000);
    rig.drive("6", false);
    rig.send("46", b"b", 115_200);
    rig.run(200_000);
    assert_eq!(rig.heard("47", 115_200), b"10");
}

type Grid = Vec<[u8; 16]>;

/// One generation on a torus of 128 x 128 cells; bit x of a row is column x.
fn generation(grid: &Grid) -> Grid {
    let alive = |x: usize, y: usize| grid[y % 128][x % 128 / 8] >> (x % 8) & 1;
    let cell = |x: usize, y: usize| {
        let around = [(127, 127), (0, 127), (1, 127), (127, 0), (1, 0), (127, 1), (0, 1), (1, 1)];
        let neighbours: u8 = around.iter().map(|(dx, dy)| alive(x + dx, y + dy)).sum();
        u8::from(neighbours == 3 || neighbours == 2 && alive(x, y) == 1)
    };
    (0..128).map(|y| std::array::from_fn(|i| (0..8).fold(0, |byte, bit| byte | cell(i * 8 + bit, y) << bit))).collect()
}

/// `life.py --verify` in short: upload, single steps, then flat out, all compared cell for cell.
#[test]
fn life_is_bit_exact() {
    let Some(file) = firmware("build/life/life.bin") else { return };
    let mut rig = boot(&file, &json!({}));
    rig.run(1_000_000);
    let mut command = |bytes: &[u8], answer: usize| {
        rig.record(&["47"]);
        rig.send("46", bytes, 3_000_000);
        for _ in 0..200 {
            rig.run(50_000);
            let heard = rig.heard("47", 3_000_000);
            if heard.len() >= answer {
                rig.run(20_000);
                return rig.heard("47", 3_000_000);
            }
        }
        panic!("{:?} got no answer", bytes[0] as char);
    };
    let mut random = Random(7);
    let mut grid: Grid = (0..128).map(|_| std::array::from_fn(|_| (random.next() & random.next()) as u8)).collect();
    let snapshot = |raw: Vec<u8>| -> (u32, Grid) {
        assert_eq!(raw.len(), 4 + 2048);
        (u32::from_le_bytes(raw[..4].try_into().unwrap()), raw[4..].chunks(16).map(|row| row.try_into().unwrap()).collect())
    };
    assert_eq!(command(&[b'V', 255], 1), b"k");
    let upload: Vec<u8> = std::iter::once(b'L').chain(grid.iter().flatten().copied()).collect();
    assert_eq!(command(&upload, 1), b"k");
    let (start, got) = snapshot(command(b"S", 2052));
    assert!(got == grid, "upload");
    for step in 1..=5 {
        assert_eq!(command(b"N", 1), b"k");
        grid = generation(&grid);
        let (count, got) = snapshot(command(b"S", 2052));
        assert!(count == start + step && got == grid, "step {step}, generation {}", count - start);
    }
    assert_eq!(command(&[b'V', 0], 1), b"k");
    assert_eq!(command(&[b'V', 255], 1), b"k");
    let (count, got) = snapshot(command(b"S", 2052));
    let flat_out = count - start - 5;
    // 134 clocks per generation at 24 MHz; the two answers are at least 50 us apart
    assert!(flat_out > 5, "{flat_out}");
    for _ in 0..flat_out {
        grid = generation(&grid);
    }
    assert!(got == grid, "{flat_out} generations flat out");
}

/// Outputs of the VGA port: sync, then the DAC bits from the most significant red to the least significant blue.
const VGA: [&str; 10] = ["26", "28", "21", "13", "20", "19", "18", "25", "23", "27"];

/// What the source of a design does in Icarus Verilog, clock by clock: the ten outputs as in `VGA`.
fn verilog_pixels(source: &std::path::Path, name: &str, clocks: usize) -> Vec<u16> {
    let folder = scratch(name);
    std::fs::copy(source, folder.join("main.v")).unwrap();
    let bench = format!(
        "`timescale 1ns/1ps\nmodule SB_HFOSC(input CLKHFEN, CLKHFPU, output CLKHF); parameter CLKHF_DIV = \"\"; assign CLKHF = 0; \
         endmodule\nmodule SB_PLL40_CORE(input REFERENCECLK, RESETB, BYPASS, output PLLOUTGLOBAL, PLLOUTCORE, LOCK);\n\
         parameter FEEDBACK_PATH = \"\", DIVR = 0, DIVF = 0, DIVQ = 0, FILTER_RANGE = 0;\n\
         assign PLLOUTGLOBAL = bench.clk; assign PLLOUTCORE = bench.clk; assign LOCK = 1;\nendmodule\n\
         module bench;\nreg clk = 0; wire [2:0] r, g; wire [1:0] b; wire hs, vs; integer i;\n\
         main dut(.BTN(1'b1), .VGA_R(r), .VGA_G(g), .VGA_B(b), .HSYNC(hs), .VSYNC(vs));\n\
         initial begin for (i = 0; i < {clocks}; i = i + 1) begin #1 clk = 1; #1 clk = 0; \
         $display(\"%h\", {{hs, vs, r, g, b}}); end $finish(0); end\nendmodule\n"
    );
    std::fs::write(folder.join("bench.v"), bench).unwrap();
    run("iverilog", &folder, &["-g2012", "-o", "bench", "bench.v", "main.v"]);
    run("vvp", &folder, &["-n", "bench"]).lines().filter_map(|line| u16::from_str_radix(line.trim(), 16).ok()).collect()
}

/// The levels at the pins in the middle of each pixel clock, from the first falling edge of VSYNC on.
fn pixels(rig: &Rig, hertz: f64, count: usize) -> (Ns, Vec<u16>) {
    let start = rig.log.iter().find(|(_, pin, level)| *pin == 1 && *level == Level::Low).unwrap().0;
    let mut state = 0;
    let mut events = rig.log.iter().peekable();
    let samples = (0..count).map(|i| {
        let time = start as f64 + (i as f64 + 0.5) / hertz * 1e9;
        while let Some((_, pin, level)) = events.next_if(|e| e.0 as f64 <= time) {
            let bit = 9 - pin;
            state = state & !(1 << bit) | u16::from(*level == Level::High) << bit;
        }
        state
    });
    let samples = samples.collect();
    (start, samples)
}

/// The visible part of a frame that starts with VSYNC: 33 + 2 lines later, 144 clocks into the line.
fn save(name: &str, samples: &[u16], line: usize) {
    let mut picture = String::from("P3\n640 480\n255\n");
    let hsync = samples.windows(2).position(|w| w[0] >> 9 == 1 && w[1] >> 9 == 0).unwrap() + 1;
    for y in 0..480 {
        for x in 0..640 {
            let at = hsync + (y + 34) * line + 144 + x;
            let pixel = samples[at];
            let (red, green, blue) = (pixel >> 5 & 7, pixel >> 2 & 7, pixel & 3);
            writeln!(picture, "{} {} {}", red * 255 / 7, green * 255 / 7, blue * 85).unwrap();
        }
    }
    std::fs::write(scratch("icey_vga").join(name), picture).unwrap();
}

/// Every pixel clock of a frame at the pins equals the source, and line and frame rate are those of the real board:
/// 31.32 kHz and 59.65 Hz, with an oscillator as slow as that board has.
#[test]
fn vga_from_the_internal_oscillator() {
    let (Some(file), Some(source)) = (firmware("build/vga_demo/vga.bin"), firmware("build/vga_demo/main.v")) else { return };
    let oscillator: f64 = 48e6 * 25.055 / 25.125;
    let mut rig = boot(&file, &json!({ "hfosc_hz": oscillator }));
    rig.record(&VGA);
    let frame = 800 * 525;
    rig.run(36_000_000);
    let hertz = oscillator.floor() * 67.0 / 4.0 / 32.0;
    let (_, ours) = pixels(&rig, hertz, frame);
    let expected = verilog_pixels(&source, "icey_vga_reference", 2 * frame);
    let start = expected.windows(2).position(|w| w[0] >> 8 & 1 == 1 && w[1] >> 8 & 1 == 0).unwrap() + 1;
    let differ = ours.iter().zip(&expected[start..]).filter(|(a, b)| a != b).count();
    assert_eq!(differ, 0, "pixel clocks of {frame} that differ");
    let colours = ours.iter().collect::<std::collections::BTreeSet<_>>().len();
    assert!(colours > 20, "{colours} colours are no picture");
    save("plasma.ppm", &pixels(&rig, hertz, frame + 800).1, 800);
    let rate = |pin: usize| {
        let falls: Vec<Ns> = rig.log.iter().filter(|(_, p, l)| *p == pin && *l == Level::Low).map(|e| e.0).collect();
        (falls.len() - 1) as f64 * 1e9 / (falls[falls.len() - 1] - falls[0]) as f64
    };
    assert!((rate(0) - 31_320.0).abs() < 5.0, "{} lines per second", rate(0));
    assert!((rate(1) - 59.65).abs() < 0.02, "{} frames per second", rate(1));
}

/// The build that an HDMI adapter needs: the PLL runs from the 15 MHz that the USB chip sends on the flash clock.
/// "sync rates stay on spec (31.48 kHz, 59.97 Hz)", 804 clocks per line.
#[test]
fn vga_from_the_clock_of_the_usb_chip() {
    let Some(file) = firmware("build/vga_demo_hdmi/life.bin") else { return };
    let mut rig = boot(&file, &json!({}));
    rig.run(1_000_000);
    rig.clock("15", Clock { start: rig.now, rising: true, hertz: 15_000_000, divider: 1 });
    let hertz = 25.3125e6;
    // the other four effects take minutes with an evaluator that goes from event to event
    for name in ["plasma", "xor"] {
        rig.record(&VGA);
        rig.run(36_000_000);
        let (_, samples) = pixels(&rig, hertz, 804 * 526);
        save(&format!("hdmi_{name}.ppm"), &samples, 804);
        if name == "plasma" {
            let falls =
                |pin: usize| rig.log.iter().filter(|(_, p, l)| *p == pin && *l == Level::Low).map(|e| e.0).collect::<Vec<_>>();
            let lines = falls(0);
            let rate = (lines.len() - 1) as f64 * 1e9 / (lines[lines.len() - 1] - lines[0]) as f64;
            assert!((rate - 25.3125e6 / 804.0).abs() < 0.5, "{rate}");
            let frames = falls(1);
            assert!((1e9 / (frames[1] - frames[0]) as f64 - 59.97).abs() < 0.01);
        }
        // the button shows the next effect
        rig.record(&[]);
        rig.drive("6", false);
        rig.run(60_000_000);
        rig.drive("6", true);
        rig.run(60_000_000);
    }
}

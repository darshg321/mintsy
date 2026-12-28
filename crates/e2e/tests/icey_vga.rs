//! The VGA port of Icey with the project's own design and tool: what the monitor shows is, pixel by pixel, what Verilator computes
//! from the Verilog. Skipped where the project, its build or Verilator is missing.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, icey, missing, scratch};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Frames of the source that are looked at: more than the design has drawn when the last picture is taken.
const FRAMES: usize = 120;

/// The design in Verilator, with a finger that presses the button `+presses` times right after the start. For each frame it
/// prints how many pixels differ from `+shot`. The picture comes out four clocks after the counters.
///
/// The monitor finds the pixel clock by itself, but where the picture begins it only knows from the standard: 48 pixels after the
/// sync pulse. This design has 52 clocks there, so that it is seen four pixels to the right.
const BENCH: &str = r#"
module SB_HFOSC(input CLKHFEN, CLKHFPU, output CLKHF); parameter CLKHF_DIV = ""; assign CLKHF = 0; endmodule
module SB_PLL40_CORE(input REFERENCECLK, RESETB, BYPASS, output PLLOUTGLOBAL);
  parameter FEEDBACK_PATH = "", DIVR = 0, DIVF = 0, DIVQ = 0, FILTER_RANGE = 0; assign PLLOUTGLOBAL = bench.clk;
endmodule
module bench;
  localparam LINE = 804, HOLD = 600000; // clocks: the button is looked at every 262144
  reg clk = 0, btn = 1; wire [2:0] r, g; wire [1:0] b; wire hs, vs;
  reg [7:0] shot [0:307199]; reg [7:0] line [0:803]; reg [1023:0] name;
  integer presses, i, f, y, x, from, wrong, clocks = 0;
  main dut(.FLASH_SCK(1'b0), .BTN(btn), .VGA_R(r), .VGA_G(g), .VGA_B(b), .HSYNC(hs), .VSYNC(vs));
  task tick; begin
    #1 clk = 1; #1 clk = 0; clocks = clocks + 1;
    btn = !(clocks / HOLD < 2 * presses && clocks / HOLD % 2 == 0);
  end endtask
  initial begin
    if (!$value$plusargs("shot=%s", name) || !$value$plusargs("presses=%d", presses)) $finish(1);
    $readmemh(name, shot);
    for (i = 0; i < 3; i = i + 1) tick;
    for (f = 0; f < `FRAMES; f = f + 1) begin
      wrong = 0;
      for (y = 0; y < 525; y = y + 1) begin
        for (x = 0; x < LINE; x = x + 1) begin tick; line[x] = {r, g, b}; end
        if (y < 480) for (x = 0; x < 640; x = x + 1) begin
          from = x - 4;
          if ((from < 0 ? 8'd0 : line[from]) != shot[y * 640 + x]) wrong = wrong + 1;
        end
      end
      $display("%0d", wrong);
    end
    $finish(0);
  end
endmodule
"#;

/// The source calls a signal `edge`, which Yosys takes and Verilator does not: that is a word of the language.
fn renamed(source: &str) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut words: Vec<&str> = Vec::new();
    let mut rest = source;
    while let Some(first) = rest.chars().next() {
        let end = rest.find(|c| is_word(c) != is_word(first)).unwrap_or(rest.len());
        words.push(&rest[..end]);
        rest = &rest[end..];
    }
    words.into_iter().map(|word| if word == "edge" { "edge_" } else { word }).collect()
}

fn verilator(source: &Path) -> Option<PathBuf> {
    let folder = scratch().join("icey-vga");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("bench.v"), BENCH.replace("`FRAMES", &FRAMES.to_string())).unwrap();
    std::fs::write(folder.join("main.v"), renamed(&std::fs::read_to_string(source).unwrap())).unwrap();
    let options = ["--binary", "-Wno-fatal", "-Wno-lint", "--timescale", "1ns/1ns", "--top-module", "bench", "-o", "bench"];
    let Ok(built) = Command::new("verilator").current_dir(&folder).args(options).args(["bench.v", "main.v"]).output() else {
        missing("verilator");
        return None;
    };
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    Some(folder.join("obj_dir/bench"))
}

/// "Current 6-effect version seen through the VGA-to-HDMI adapter", with the pixel clock made from the crystal of the USB chip:
/// "31.48 kHz / 59.97 Hz". The button goes from one effect to the next.
#[test]
fn six_effects_from_the_crystal_of_the_usb_chip() {
    let Some(project) = icey::project() else { return };
    let build = project.firmware.join("build/vga_demo_hdmi");
    let (design, source) = (build.join("life.bin"), build.join("main.v"));
    if !design.is_file() {
        return missing(design.display());
    }
    let Some(bench) = verilator(&source) else { return };

    let session = Session::load(&board("icey"), &[]);
    session.start(&project.tool(&["tools/extclk.py", "load", design.to_str().unwrap()]));
    session.ends();
    session.run(0.06);
    let monitor = session.ask("part", &serde_json::json!({ "part": "MON1" }));
    let figure = |key: &str| monitor["state"][key].as_f64().unwrap_or_else(|| panic!("{key}: {monitor}"));
    assert!((figure("line_khz") - 31.48).abs() < 0.01 && (figure("frame_hz") - 59.97).abs() < 0.01, "{monitor}");

    let mut last = 0;
    for presses in 0..6 {
        let screen = session.screen("MON1");
        assert_eq!((screen.width, screen.height), (640, 480));
        // 3, 3 and 2 bits of colour; the brightest level of the screen is 248
        let level = |value: u8, steps: f64| (f64::from(value) / 248.0 * steps).round() as u8;
        let colour = |c: &[u8]| format!("{:02x}\n", level(c[0], 7.0) << 5 | level(c[1], 7.0) << 2 | level(c[2], 3.0));
        let shot = scratch().join(format!("icey-vga/shot{presses}.hex"));
        std::fs::write(&shot, screen.rgb.chunks(3).map(colour).collect::<String>()).unwrap();
        // it stops at a frame that is the same
        let run =
            Command::new(&bench).arg(format!("+shot={}", shot.display())).arg(format!("+presses={presses}")).output().unwrap();
        let text = String::from_utf8_lossy(&run.stdout).into_owned();
        let wrong: Vec<usize> = text.lines().filter_map(|line| line.trim().parse().ok()).collect();
        assert_eq!(wrong.len(), FRAMES, "{text}");
        let same = wrong.iter().position(|wrong| *wrong == 0);
        let best = wrong.iter().min();
        println!("effect {}: frame {same:?}", presses + 1);
        let frame = same.unwrap_or_else(|| panic!("effect {}: {best:?} pixels differ from the nearest frame", presses + 1));
        assert!(frame >= last, "time goes on: {frame} after {last}");
        last = frame;
        session.ask("press", &serde_json::json!({ "part": "SW2", "ms": 30, "react": 70 }));
    }
}

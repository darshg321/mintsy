//! The unmodified Icey board from its `KiCad` project with its real gateware (`~/coding/icey`). What the real board did is in
//! `firmware/README.md` there. Skipped where the project or a tool is missing.
#![allow(clippy::unwrap_used)]
use board::{Kind, Program, SerialPort};
use machine::Machine;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What is plugged in: a computer at the programming port and a monitor. The oscillator of an iCE40 may be ten percent off;
/// the one on the real board makes 25.055 MHz where 25.125 MHz are meant.
const PLUGS: &str = r#"
[parts.U2]
params = { hfosc_hz = 47866269 }
[plugs.PC1]
model = "UsbHost"
wires = { VBUS = ["USB2.A4B9", "USB2.B4A9"], GND = ["USB2.A1B12", "USB2.B1A12"], DP = "USB2.A6", DM = "USB2.A7", CC = "USB2.A5" }
[plugs.MON1]
model = "VgaMonitor"
wires = { RED = "DSub1.1", GREEN = "DSub1.2", BLUE = "DSub1.3", HSYNC = "DSub1.13", VSYNC = "DSub1.14", GND = "DSub1.5" }
"#;
const MS: u64 = 1_000_000;

fn icey(file: &str) -> Option<PathBuf> {
    let path = std::env::home_dir()?.join("coding/icey").join(file);
    if !path.exists() {
        eprintln!("SKIPPED: there is no {}", path.display());
        return None;
    }
    Some(path)
}

fn switch_on(program: Program, faults: &[&str]) -> Option<Machine> {
    let schematic = icey("PCB/Icey.kicad_sch")?;
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("icey-{:?}", std::thread::current().id()));
    std::fs::create_dir_all(&folder).unwrap();
    let harness = format!("[board]\nname = \"icey\"\nschematic = \"{}\"\n{PLUGS}", schematic.display());
    std::fs::write(folder.join("board.toml"), harness).unwrap();
    let faults: Vec<String> = faults.iter().map(ToString::to_string).collect();
    linked::register();
    let loaded = match kicad::load_board(&folder, kicad::Source::Schematic, &faults) {
        Ok(loaded) => loaded,
        Err(error) if format!("{error:#}").contains("kicad-cli not found") => return None,
        Err(error) => panic!("{error:#}"),
    };
    Some(Machine::new(&loaded.spec, linked::model, &[program]).unwrap())
}

/// Loaded into the FPGA through the USB chip, at the pins that the tool of the board uses.
fn over_usb(file: PathBuf) -> Program {
    let pins = [("cs", "ADBUS3"), ("creset", "ADBUS4"), ("cdone", "ADBUS5")];
    let pins = pins.into_iter().map(|(line, pin)| (line.into(), pin.into())).collect();
    Program { processor: "U2".into(), file, over: Some("U6".into()), pins, ..Program::default() }
}
fn is_configured(machine: &Machine) -> bool {
    machine.status()["U2"]["cdone"] == Value::Bool(true)
}
fn unconfigured_findings(machine: &mut Machine) -> usize {
    machine.board().findings().iter().filter(|finding| finding.kind == Kind::Silent && finding.is_about("U2")).count()
}

/// "FPGA boots from flash at power-up: never configures". The board says so by itself, and with the two data lines the other
/// way round the same flash starts it.
#[test]
fn does_not_start_from_its_flash_as_on_the_bench() {
    let Some(file) = icey("firmware/build/vga_demo/vga.bin") else { return };
    let program = Program { processor: "U2".into(), file, into: Some("U4".into()), ..Program::default() };
    let Some(mut machine) = switch_on(program.clone(), &[]) else { return };
    machine.run_for(200 * MS).unwrap();
    assert!(!is_configured(&machine));
    assert_eq!(unconfigured_findings(&mut machine), 1, "{:#?}", machine.board().findings());
    assert!(machine.status()["U2"]["attempts"].as_u64() > Some(5), "it goes on trying");

    let mut machine = switch_on(program, &["swap U4.2 U4.5"]).unwrap();
    machine.run_for(200 * MS).unwrap();
    assert!(is_configured(&machine));
    assert_eq!(unconfigured_findings(&mut machine), 0, "{:#?}", machine.board().findings());
}

/// `flashtest`: the gateware reads the flash on one and on four data lines, and the computer gets it over the serial port at 3
/// Mbaud. After programming, the USB chip drives the data line of the flash too, as on the real board; it works all the same.
#[test]
fn gateware_reads_the_flash_on_one_and_four_lines() {
    let Some(file) = icey("firmware/examples/flashtest/top.bin") else { return };
    let Some(mut machine) = switch_on(over_usb(file), &[]) else { return };
    // contents that no broken line looks like
    let contents: Vec<u8> = (0..0x3000_u32).map(|i| (i.wrapping_mul(0x9E37_79B9) >> 13) as u8).collect();
    machine.board().contents("U4").unwrap()[..contents.len()].copy_from_slice(&contents);
    machine.run_for(300 * MS).unwrap();
    usb::load_programs(&mut machine);
    assert!(is_configured(&machine), "{:#?}", machine.board().findings());

    let mut computer = usb::Computer::new(&mut machine, ["U6"]);
    let wait = |machine: &mut Machine, computer: &mut usb::Computer, ms: u64| {
        for _ in 0..ms * 8 {
            machine.run_for(usb::FRAME).unwrap();
            computer.poll(machine);
        }
    };
    wait(&mut machine, &mut computer, 300);
    computer.port(1).unwrap().settings = usb::Settings { baud: 3_000_000, ..usb::Settings::default() };
    // the command for the flash, clocks before the answer, bytes of the answer, four lines
    let mut ask = |command: &[u8], dummy: u8, count: u16, quad: bool| {
        let [low, high] = count.to_le_bytes();
        let request = [&[0x54, command.len() as u8], command, &[dummy, low, high, u8::from(quad)]].concat();
        computer.port(1).unwrap().send(&request);
        wait(&mut machine, &mut computer, 40);
        let answer = computer.port(1).unwrap().take();
        assert_eq!(answer.len(), usize::from(count) + 4, "bytes and a count of clocks");
        answer[..usize::from(count)].to_vec()
    };
    assert_eq!(ask(&[0x9F], 0, 3, false), [0xEF, 0x40, 0x18]);
    let start = 0x1234;
    let expected = &contents[start..start + 4096];
    assert!(ask(&[0x0B, 0x00, 0x12, 0x34], 8, 4096, false) == expected, "one line");
    assert!(ask(&[0x6B, 0x00, 0x12, 0x34], 8, 4096, true) == expected, "four lines");
}

/// The first frames of the design as Verilator computes them from its source, as 3, 3 and 2 bits of colour.
fn verilog_frames(source: &Path, count: usize) -> Option<Vec<Vec<u8>>> {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("icey-verilog");
    std::fs::create_dir_all(&folder).unwrap();
    let bench = format!(
        "module SB_HFOSC(input CLKHFEN, CLKHFPU, output CLKHF); parameter CLKHF_DIV = \"\"; assign CLKHF = 0; endmodule\n\
         module SB_PLL40_CORE(input REFERENCECLK, RESETB, BYPASS, output PLLOUTGLOBAL);\n\
         parameter FEEDBACK_PATH = \"\", DIVR = 0, DIVF = 0, DIVQ = 0, FILTER_RANGE = 0; assign PLLOUTGLOBAL = bench.clk;\n\
         endmodule\nmodule bench;\nreg clk = 0; wire [2:0] r, g; wire [1:0] b; wire hs, vs; integer i;\n\
         main dut(.BTN(1'b1), .VGA_R(r), .VGA_G(g), .VGA_B(b), .HSYNC(hs), .VSYNC(vs));\n\
         initial begin for (i = 0; i < {}; i = i + 1) begin #1 clk = 1; #1 clk = 0; $display(\"%h\", {{r, g, b}}); end \
         $finish(0); end\nendmodule\n",
        count * 800 * 525 + 10
    );
    std::fs::write(folder.join("bench.v"), bench).unwrap();
    let run = |program: &str, arguments: &[&str]| Command::new(program).current_dir(&folder).args(arguments).output().ok();
    let options = ["--binary", "-Wno-fatal", "-Wno-lint", "--top-module", "bench", "-o", "bench", "bench.v"];
    let built = run("verilator", &[&options[..], &[source.to_str()?]].concat())?;
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let text = String::from_utf8(run(folder.join("obj_dir/bench").to_str()?, &[])?.stdout).unwrap();
    let clocks: Vec<u8> = text.lines().filter_map(|line| u8::from_str_radix(line.trim(), 16).ok()).collect();
    // the picture comes out four clocks after the counters, which start at the top left
    let frame = |number: usize| {
        let lines = (0..480).map(|y| (number * 525 + y) * 800 + 3);
        lines.flat_map(|start| clocks[start..start + 640].iter().copied()).collect()
    };
    Some((0..count).map(frame).collect())
}

/// `vga_demo` on a monitor behind the resistors of the board, pixel by pixel what the source says, at the line and
/// frame rate measured on the real one: 31.32 kHz and 59.65 Hz.
#[test]
fn the_monitor_shows_what_the_gateware_draws() {
    let (Some(file), Some(source)) = (icey("firmware/build/vga_demo/vga.bin"), icey("firmware/build/vga_demo/main.v")) else {
        return;
    };
    let Some(mut machine) = switch_on(over_usb(file), &[]) else { return };
    machine.run_for(300 * MS).unwrap();
    usb::load_programs(&mut machine);
    assert!(is_configured(&machine), "{:#?}", machine.board().findings());
    machine.run_for(75 * MS).unwrap();

    let state = machine.board().describe()["parts"]["MON1"]["state"].clone();
    let figure = |key: &str| state[key].as_f64().unwrap_or_else(|| panic!("{key} in {state}"));
    assert!((figure("line_khz") - 31.32).abs() < 0.01 && (figure("frame_hz") - 59.65).abs() < 0.02, "{state}");
    let screen = machine.board().screen("MON1").unwrap().clone();
    assert_eq!((screen.width, screen.height), (640, 480));

    // every colour of the source is one colour on the screen, and brighter there means brighter here
    let Some(frames) = verilog_frames(&source, 6) else {
        eprintln!("SKIPPED: needs verilator");
        return;
    };
    let level = |value: u8, steps: f64| (f64::from(value) / 248.0 * steps).round() as u8;
    let seen: Vec<u8> = screen.rgb.chunks(3).map(|c| level(c[0], 7.0) << 5 | level(c[1], 7.0) << 2 | level(c[2], 3.0)).collect();
    let differ: Vec<usize> = frames.iter().map(|frame| frame.iter().zip(&seen).filter(|(a, b)| a != b).count()).collect();
    assert!(differ.contains(&0), "pixels that differ from the first frames of the source: {differ:?}; {state}");
}

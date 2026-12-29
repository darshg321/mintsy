//! Runs a design next to an independent simulation of it in Icarus Verilog and compares every output after every step.
#![allow(dead_code, clippy::unwrap_used, clippy::too_many_arguments)]
use ice40::bitstream::Bitstream;
use ice40::chipdb::Pio;
use ice40::design::Design;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn is_installed(program: &str) -> bool {
    Command::new(program).arg("-V").output().is_ok()
}

/// Folder for generated files, one per test.
pub fn scratch(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

pub fn run(program: &str, folder: &Path, arguments: &[&str]) -> String {
    let output = Command::new(program).current_dir(folder).args(arguments).output().unwrap_or_else(|e| panic!("{program}: {e}"));
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{program} {arguments:?}\n{errors}");
    String::from_utf8(output.stdout).unwrap()
}

pub struct Random(pub u64);

impl Random {
    /// `SplitMix64`.
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

/// A pad of the design, its pin and what the Verilog calls it.
pub struct Pin {
    pub pad: usize,
    pub name: String,
}

pub fn pins(design: &Design, package: &str, wanted: impl Fn(&ice40::design::Pad) -> bool) -> Vec<Pin> {
    let names = design.device.package(package).unwrap();
    let name = |pio: Pio| names.iter().find(|n| n.1 == pio).map(|n| format!("pin_{}", n.0));
    let pads = design.pads.iter().enumerate().filter(|(_, p)| wanted(p));
    pads.filter_map(|(pad, p)| name(p.pio).map(|name| Pin { pad, name })).collect()
}

/// One step of the stimulus: flip an input, or move an internal clock.
#[derive(Clone, Copy)]
pub enum Step {
    Flip(usize),
    Clock(usize, bool),
}

/// Random steps for `clocks` internal clocks, the first one twice as often as the second and so on.
pub fn steps(random: &mut Random, count: usize, inputs: usize, clocks: usize, inputs_per_clock: f64) -> Vec<Step> {
    let mut steps = Vec::new();
    while steps.len() < count {
        let flip = inputs > 0 && (clocks == 0 || (random.next() as f64 / u64::MAX as f64) < inputs_per_clock);
        if flip {
            steps.push(Step::Flip(random.below(inputs)));
        }
        if clocks > 0 {
            let clock = (random.next().trailing_zeros() as usize).min(clocks - 1);
            steps.extend([Step::Clock(clock, true), Step::Clock(clock, false)]);
        }
    }
    steps
}

/// The test bench: reads the steps from a file, prints all outputs after each. `module` is the design with its
/// parameters. `inner` are more wires inside it to print, `clocks` and `high` wires inside it that are driven from here.
#[derive(Default)]
pub struct Bench<'a> {
    pub module: String,
    pub inputs: &'a [Pin],
    pub outputs: &'a [Pin],
    pub inner: &'a [String],
    pub clocks: &'a [String],
    pub high: &'a [String],
}

/// `d[3]` as an identifier.
fn flat(name: &str) -> String {
    name.replace('[', "_").replace(']', "")
}

/// Ports connected to these wires; bits of a bus come together again, given from bit 0 up.
fn ports(pins: &[&Pin]) -> String {
    let mut buses: Vec<(&str, Vec<String>)> = Vec::new();
    for pin in pins {
        let bus = pin.name.split('[').next().unwrap();
        match buses.iter_mut().find(|b| b.0 == bus) {
            Some(bus) => bus.1.insert(0, flat(&pin.name)),
            None => buses.push((bus, vec![flat(&pin.name)])),
        }
    }
    let ports: Vec<String> = buses.iter().map(|(name, wires)| format!(".{name}({{{}}})", wires.join(", "))).collect();
    ports.join(", ")
}

impl Bench<'_> {
    pub fn write(&self, folder: &Path, steps: &[Step]) {
        let mut text = String::new();
        for step in steps {
            let code = match step {
                Step::Flip(i) => *i,
                Step::Clock(clock, up) => 240 + 2 * clock + usize::from(*up),
            };
            writeln!(text, "{code:02x}").unwrap();
        }
        std::fs::write(folder.join("steps.hex"), text).unwrap();
        let mut v = String::from("`timescale 1ns/1ps\nmodule bench;\n");
        for pin in self.inputs {
            writeln!(v, "  reg {0}_r = 0; wire {0} = {0}_r;", flat(&pin.name)).unwrap();
        }
        for index in 0..self.clocks.len() {
            writeln!(v, "  reg clk{index} = 0;").unwrap();
        }
        for pin in self.outputs {
            writeln!(v, "  wire {};", flat(&pin.name)).unwrap();
        }
        let pins: Vec<&Pin> = self.inputs.iter().chain(self.outputs).collect();
        writeln!(v, "  {} dut({});", self.module, ports(&pins)).unwrap();
        writeln!(v, "  reg [7:0] steps [0:{}];\n  integer i;\n  initial begin", steps.len() - 1).unwrap();
        writeln!(v, "    $readmemh(\"steps.hex\", steps);").unwrap();
        // whole registers: Icarus Verilog evaluates a forced bit of one only once
        for (index, clock) in self.clocks.iter().enumerate() {
            writeln!(v, "    force dut.{clock} = clk{index};").unwrap();
        }
        for wire in self.high {
            writeln!(v, "    force dut.{wire} = 1'b1;").unwrap();
        }
        let outputs = self.outputs.iter().map(|p| flat(&p.name));
        let show: Vec<String> = outputs.chain(self.inner.iter().map(|n| format!("dut.{n}"))).collect();
        let show = format!("#5 $display(\"%b\", {{{}}});", show.join(", "));
        writeln!(v, "    {show}\n    for (i = 0; i < {}; i = i + 1) begin\n      case (steps[i])", steps.len()).unwrap();
        for index in 0..self.clocks.len() {
            let code = 240 + 2 * index;
            writeln!(v, "        8'd{code}: clk{index} = 0;\n        8'd{}: clk{index} = 1;", code + 1).unwrap();
        }
        for (index, pin) in self.inputs.iter().enumerate() {
            writeln!(v, "        8'd{index}: {0}_r = !{0}_r;", flat(&pin.name)).unwrap();
        }
        writeln!(v, "      endcase\n      {show}\n    end\n    $finish(0);\n  end\nendmodule").unwrap();
        std::fs::write(folder.join("bench.v"), v).unwrap();
    }
}

/// Levels of the outputs as Verilog prints them.
pub fn levels(design: &Design, outputs: &[Pin]) -> String {
    let level = |pin: &Pin| {
        let pad = &design.pads[pin.pad];
        match (design.engine.watched(pad.enable), design.engine.watched(pad.output)) {
            (false, _) => 'z',
            (true, false) => '0',
            (true, true) => '1',
        }
    };
    let probe = |watched: usize| if design.engine.watched(watched) { '1' } else { '0' };
    outputs.iter().map(level).chain(design.probes.iter().map(|p| probe(p.1))).collect()
}

/// Plays the steps to our side and compares with the lines that the reference printed. Returns how many lines differed
/// from the one before, to judge how much the test saw.
pub fn follow(design: &mut Design, inputs: &[Pin], outputs: &[Pin], clocks: &[usize], steps: &[Step], reference: &str) -> usize {
    let lines: Vec<&str> = reference.lines().filter(|l| !l.is_empty() && l.chars().all(|c| "01xz".contains(c))).collect();
    assert_eq!(lines.len(), steps.len() + 1, "the reference stopped early: {:?}", reference.lines().last());
    let mut changes = 0;
    let width = outputs.len() + design.probes.len();
    let check = |design: &Design, at: usize| {
        let ours = levels(design, outputs);
        let equal = ours.chars().zip(lines[at].chars()).all(|(a, b)| a == b || b == 'x');
        if !equal {
            let names = outputs.iter().map(|p| p.name.clone()).chain(design.probes.iter().map(|p| format!("cell {:?}", p.0)));
            let differ = names.zip(ours.chars().zip(lines[at].chars())).filter(|(_, (a, b))| a != b);
            let list: Vec<String> = differ.take(12).map(|(n, (a, b))| format!("{n}: ours {a}, reference {b}")).collect();
            panic!("step {at} of {}: {}", steps.len(), list.join("; "));
        }
    };
    check(design, 0);
    for (at, step) in steps.iter().enumerate() {
        match step {
            Step::Flip(input) => {
                let input = design.pads[inputs[*input].pad].input;
                let level = design.engine.level(input);
                design.engine.set(input, !level);
            }
            Step::Clock(clock, up) => design.engine.set(clocks[*clock], *up),
        }
        check(design, at + 1);
        changes += usize::from(lines[at][..width] != lines[at + 1][..width]);
    }
    assert!(!design.engine.oscillates());
    changes
}

pub fn load(path: &Path) -> Design {
    Design::new(&image(path)).unwrap()
}

pub fn image(path: &Path) -> Bitstream {
    Bitstream::parse(&std::fs::read(path).unwrap()).unwrap()
}

/// Builds Verilog for the UP5K in the SG48 package, or `None` when the tools are missing. `pins` is a `.pcf` file.
pub fn build_file(source: &Path, name: &str, parameters: &[(&str, u32)], pins: &str) -> Option<PathBuf> {
    if ["yosys", "nextpnr-ice40", "icepack"].iter().any(|p| !is_installed(p)) {
        eprintln!("SKIPPED {name}: needs yosys, nextpnr-ice40 and icepack");
        return None;
    }
    let folder = scratch(name);
    std::fs::copy(source, folder.join("top.v")).unwrap();
    std::fs::write(folder.join("top.pcf"), pins).unwrap();
    let parameters: Vec<String> = parameters.iter().map(|(name, value)| format!("chparam -set {name} {value} top; ")).collect();
    let script = format!("read_verilog top.v; {}synth_ice40 -top top -json top.json", parameters.concat());
    run("yosys", &folder, &["-q", "-p", &script]);
    let options = ["--up5k", "--package", "sg48", "--json", "top.json", "--pcf", "top.pcf", "--asc", "top.asc", "-q"];
    run("nextpnr-ice40", &folder, &options);
    run("icepack", &folder, &["top.asc", "top.bin"]);
    Some(folder.join("top.bin"))
}

/// A small but complete image for an LP384: 182 x 80 bits in four banks.
pub fn image_of_384(speed: u8, flags: u8) -> Vec<u8> {
    let mut body = vec![0x51, speed, 0x01, 0x05];
    let from = body.len();
    body.extend([0x92, 0, flags, 0x62, 0, 181, 0x72, 0, 80, 0x82, 0, 0]);
    for bank in 0..4 {
        body.extend([0x11, bank, 0x01, 0x01]);
        body.extend((0..182 * 80 / 8).map(|i| (i % 251) as u8 ^ bank));
        body.extend([0, 0]);
    }
    body.push(0x22);
    // bit by bit, unlike the table-free loop in the crate
    let mut crc: u32 = 0xFFFF;
    for bit in body[from..].iter().flat_map(|b| (0..8).rev().map(move |i| u32::from(b >> i & 1))) {
        crc = crc << 1 ^ if (crc >> 15 & 1) == bit { 0 } else { 0x1021 };
        crc &= 0xFFFF;
    }
    body.extend([(crc >> 8) as u8, crc as u8, 0x01, 0x06, 0x00]);
    [&[0xFF, 0x00][..], b"made by hand\0", &[0x00, 0xFF, 0x7E, 0xAA, 0x99, 0x7E], &body].concat()
}

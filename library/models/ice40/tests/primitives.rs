//! Every primitive of the UP5K: a small design is synthesised, placed and packed by the open tools, its bitstream runs
//! here, and the original Verilog runs in Icarus Verilog with the cell models of Yosys.
#![allow(clippy::unwrap_used)]
mod common;
use common::{Bench, Pin, Random, Step, follow, is_installed, load, run, scratch};
use ice40::design::Design;
use std::fmt::Write;
use std::path::{Path, PathBuf};

const CELLS: &str = "/usr/share/yosys/ice40/cells_sim.v";
/// User pins of the SG48 package without the three LED outputs, global inputs first.
const PINS: [u8; 36] = [
    35, 44, 37, 20, 2, 3, 4, 6, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 21, 23, 25, 26, 27, 28, 31, 32, 34, 36, 38, 42, 43,
    45, 46, 47, 48,
];

/// A port of the design under test; how often it moves, and whether it is low most of the time.
struct Input {
    name: String,
    weight: usize,
    rare: bool,
}

fn input(name: &str, weight: usize) -> Input {
    Input { name: name.to_string(), weight, rare: false }
}
fn rare(name: &str, weight: usize) -> Input {
    Input { name: name.to_string(), weight, rare: true }
}
fn bus(name: &str, width: usize) -> Vec<String> {
    (0..width).map(|i| format!("{name}[{i}]")).collect()
}

struct Test<'a> {
    design: &'a str,
    parameters: &'a [(&'a str, u32)],
    inputs: Vec<Input>,
    outputs: Vec<String>,
    steps: usize,
}

/// Builds the bitstream. Several IO blocks of a tile share wires, so the pins may have to be chosen by the test.
fn build(folder: &Path, test: &Test, pins: &[u8]) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/designs").join(format!("{}.v", test.design));
    std::fs::copy(source, folder.join("top.v")).unwrap();
    let mut constraints = String::new();
    let names = test.inputs.iter().map(|i| &i.name).chain(&test.outputs);
    for (name, pin) in names.zip(pins) {
        writeln!(constraints, "set_io {name} {pin}").unwrap();
    }
    std::fs::write(folder.join("top.pcf"), constraints).unwrap();
    let parameters: Vec<String> =
        test.parameters.iter().map(|(name, value)| format!("chparam -set {name} {value} top; ")).collect();
    let parameters = parameters.concat();
    let script = format!("read_verilog top.v; {parameters}synth_ice40 -top top -json top.json");
    run("yosys", folder, &["-q", "-p", &script]);
    let options = ["--up5k", "--package", "sg48", "--json", "top.json", "--pcf", "top.pcf", "--asc", "top.asc", "-q"];
    run("nextpnr-ice40", folder, &[&options[..], &["--timing-allow-fail", "--ignore-loops"]].concat());
    run("icepack", folder, &["top.asc", "top.bin"]);
    folder.join("top.bin")
}

fn random_steps(random: &mut Random, inputs: &[Input], count: usize) -> Vec<Step> {
    let total: usize = inputs.iter().map(|i| i.weight).sum();
    let mut levels = vec![false; inputs.len()];
    let mut steps = Vec::new();
    while steps.len() < count {
        let mut at = random.below(total);
        let chosen = inputs
            .iter()
            .position(|i| {
                at < i.weight || {
                    at -= i.weight;
                    false
                }
            })
            .unwrap();
        if inputs[chosen].rare && !levels[chosen] && random.below(8) != 0 {
            continue;
        }
        levels[chosen] ^= true;
        steps.push(Step::Flip(chosen));
    }
    steps
}

fn check(test: &Test) {
    if ["yosys", "nextpnr-ice40", "icepack", "iverilog"].iter().any(|p| !is_installed(p)) {
        eprintln!("SKIPPED {}: needs yosys, nextpnr-ice40, icepack and iverilog", test.design);
        return;
    }
    let suffix: Vec<String> = test.parameters.iter().map(|(name, value)| format!("_{name}{value}")).collect();
    let suffix = suffix.concat();
    let folder = scratch(&format!("{}{suffix}", test.design));
    let bin = build(&folder, test, &PINS);
    let mut design = load(&bin);
    assert!(design.troubles.is_empty(), "{:?}", design.troubles);

    let package = design.device.package("sg48").unwrap();
    let pad = |design: &Design, pin: u8| {
        let pio = package.iter().find(|p| p.0 == pin.to_string()).unwrap().1;
        design.pads.iter().position(|p| p.pio == pio)
    };
    let names: Vec<&String> = test.inputs.iter().map(|i| &i.name).chain(&test.outputs).collect();
    let used: Vec<Pin> = names
        .iter()
        .zip(PINS)
        .map(|(name, pin)| Pin { pad: pad(&design, pin).unwrap_or_else(|| panic!("no pad for {name}")), name: (*name).clone() })
        .collect();
    let (inputs, outputs) = used.split_at(test.inputs.len());
    let steps = random_steps(&mut Random(7), &test.inputs, test.steps);
    // the reference is the Verilog before synthesis
    let parameters: Vec<String> = test.parameters.iter().map(|(name, value)| format!(".{name}({value})")).collect();
    let module = if parameters.is_empty() { "top".to_string() } else { format!("top #({})", parameters.join(", ")) };
    Bench { module, inputs, outputs, ..Bench::default() }.write(&folder, &steps);
    run("iverilog", &folder, &["-g2012", "-o", "reference", "-s", "bench", "bench.v", "top.v", CELLS]);
    let reference = run("vvp", &folder, &["-n", "reference"]);
    let changes = follow(&mut design, inputs, outputs, &[], &steps, &reference);
    let size = design.size;
    eprintln!("{}{suffix}: {} steps equal, outputs moved in {changes}; runs as {size:?}", test.design, steps.len());
    assert!(changes > test.steps / 20, "the outputs hardly moved, this proves nothing");
}

#[test]
fn flip_flops_carries_latches_and_derived_clocks() {
    let mut inputs = vec![input("clk", 40), input("clk2", 12), rare("rst", 8), input("en", 8)];
    inputs.extend(bus("d", 4).iter().map(|n| input(n, 6)));
    check(&Test { design: "logic", parameters: &[], inputs, outputs: bus("o", 16), steps: 60_000 });
}

#[test]
fn pads_as_inputs() {
    for negative in 0..2 {
        let mut inputs = vec![input("iclk", 20), input("ce", 6), input("hold", 6)];
        inputs.extend(bus("pad", 4).iter().map(|n| input(n, 8)));
        let outputs = [bus("first", 4), bus("second", 4)].concat();
        check(&Test { design: "io_in", parameters: &[("NEG", negative)], inputs, outputs, steps: 20_000 });
    }
}

#[test]
fn pads_as_outputs() {
    for negative in 0..2 {
        let inputs = [("oclk", 20), ("ce", 6), ("oe", 8), ("d0", 8), ("d1", 8)].map(|(name, weight)| input(name, weight)).into();
        check(&Test { design: "io_out", parameters: &[("NEG", negative)], inputs, outputs: bus("pad", 12), steps: 20_000 });
    }
}

#[test]
fn block_ram_in_all_widths() {
    let mut inputs = vec![input("rclk", 20), input("wclk", 20)];
    inputs.extend(bus("ctl", 3).iter().map(|n| input(n, 1)));
    check(&Test { design: "ram", parameters: &[], inputs, outputs: bus("o", 16), steps: 60_000 });
}

#[test]
fn multipliers() {
    for seed in 1..=4 {
        let mut inputs = vec![input("clk", 40)];
        inputs.extend(bus("ctl", 5).iter().map(|n| input(n, 1)));
        check(&Test { design: "dsp", parameters: &[("SEED", seed)], inputs, outputs: bus("o", 16), steps: 20_000 });
    }
}

#[test]
fn single_port_ram() {
    let mut inputs = vec![input("clk", 40)];
    inputs.extend(bus("ctl", 2).iter().map(|n| input(n, 1)));
    check(&Test { design: "spram", parameters: &[], inputs, outputs: bus("o", 16), steps: 30_000 });
}

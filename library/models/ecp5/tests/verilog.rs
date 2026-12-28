//! Designs in Verilog, built with Yosys, nextpnr and ecppack, against Icarus Verilog running the same source: the same random
//! inputs must give the same outputs. Skips without the tools; takes about a minute.
#![allow(clippy::unwrap_used)]
mod common;
use common::Random;
use ecp5::bitstream::Image;
use ecp5::database::database;
use ecp5::design::Design;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const PACKAGE: &str = "CABGA381";

struct Tools {
    yosys: PathBuf,
    nextpnr: PathBuf,
    pack: PathBuf,
    iverilog: PathBuf,
    vvp: PathBuf,
}

fn tools() -> Option<Tools> {
    Some(Tools {
        yosys: common::tool("yosys")?,
        nextpnr: common::tool("nextpnr-ecp5")?,
        pack: common::tool("ecppack")?,
        iverilog: common::tool("iverilog")?,
        vvp: common::tool("vvp")?,
    })
}

/// One pin for each input and output of a design, in an order that spreads them over the banks.
fn pins(count: usize) -> Vec<&'static str> {
    let device = database().by_name("LFE5U-25F").unwrap();
    let all: Vec<&str> = device.package(PACKAGE).unwrap().keys().copied().collect();
    (0..count).map(|i| all[i * 37 % all.len()]).collect()
}

struct Built {
    folder: PathBuf,
    image: Image,
    inputs: usize,
    outputs: usize,
}

/// Builds `tests/designs/<name>.v` unless that has been done already.
fn build(tools: &Tools, name: &str, inputs: usize, outputs: usize) -> Built {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/designs/{name}.v"));
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ecp5-{name}"));
    std::fs::create_dir_all(&folder).unwrap();
    let file = |name: &str| folder.join(name).to_str().unwrap().to_string();
    let verilog = std::fs::read_to_string(&source).unwrap();
    let pins = pins(inputs + outputs);
    let mut places = String::new();
    for (index, pin) in pins.iter().enumerate() {
        let port = if index < inputs { format!("in[{index}]") } else { format!("out[{}]", index - inputs) };
        writeln!(places, "LOCATE COMP \"{port}\" SITE \"{pin}\";\nIOBUF PORT \"{port}\" IO_TYPE=LVCMOS33;").unwrap();
    }
    let before = std::fs::read_to_string(file("top.v")).unwrap_or_default();
    if before != verilog || !Path::new(&file("top.bit")).exists() {
        std::fs::write(file("top.lpf"), places).unwrap();
        let script = format!("read_verilog -sv {}; synth_ecp5 -top top -json {}", source.to_str().unwrap(), file("top.json"));
        common::run(&tools.yosys, &["-q", "-p", &script]);
        let arguments = ["-q", "--25k", "--package", PACKAGE, "--timing-allow-fail", "--seed", "3"];
        let files = [file("top.json"), file("top.lpf"), file("top.config")];
        let more = ["--json", &files[0], "--lpf", &files[1], "--textcfg", &files[2]];
        common::run(&tools.nextpnr, &[&arguments[..], &more[..]].concat());
        // compressed as a rule, plain once
        let compress: &[&str] = if name == "logic" { &[] } else { &["--compress"] };
        common::run(&tools.pack, &[compress, &[files[2].as_str(), &file("top.bit")]].concat());
        std::fs::write(file("top.v"), verilog).unwrap();
    }
    let image = Image::read(&std::fs::read(file("top.bit")).unwrap()).unwrap();
    Built { folder, image, inputs, outputs }
}

/// What Icarus Verilog makes of these inputs: one line of digits for each step.
fn simulate(tools: &Tools, built: &Built, steps: &[Vec<bool>]) -> Vec<String> {
    let file = |name: &str| built.folder.join(name).to_str().unwrap().to_string();
    let digits = |step: &Vec<bool>| step.iter().rev().map(|level| if *level { '1' } else { '0' }).collect::<String>();
    std::fs::write(file("steps.txt"), steps.iter().map(digits).collect::<Vec<_>>().join("\n")).unwrap();
    let bench = format!(
        "`timescale 1ns/1ps\nmodule bench; reg [{i}:0] in; wire [{o}:0] out; reg [{i}:0] steps [0:{n}]; integer k; top t(in, out);\n\
         initial begin $readmemb(\"{path}\", steps); for (k = 0; k <= {n}; k = k + 1) begin in = steps[k]; #10 $displayb(out); end end\n\
         endmodule\n",
        i = built.inputs - 1,
        o = built.outputs - 1,
        n = steps.len() - 1,
        path = file("steps.txt"),
    );
    std::fs::write(file("bench.v"), bench).unwrap();
    common::run(&tools.iverilog, &["-g2012", "-s", "bench", "-o", &file("bench.vvp"), &file("bench.v"), &file("top.v")]);
    common::run(&tools.vvp, &["-n", &file("bench.vvp")]).lines().map(String::from).collect()
}

/// Random inputs. `clocks` are the first inputs, of which one moves in every other step and nothing else with it. `rare` ones
/// are high in one step of eight only.
fn steps(random: &mut Random, inputs: usize, clocks: usize, rare: &[usize], count: usize) -> Vec<Vec<bool>> {
    let mut now = vec![false; inputs];
    let mut steps = vec![now.clone()];
    for step in 1..count {
        if step % 2 == 1 {
            let clock = random.below(clocks);
            now[clock] = !now[clock];
        } else {
            // sometimes few change, sometimes all
            let most = random.below(3);
            for (index, level) in now.iter_mut().enumerate().skip(clocks) {
                if random.below(1 + 3 * most) == 0 {
                    *level = if rare.contains(&index) { random.below(8) == 0 } else { random.below(2) == 0 };
                }
            }
        }
        steps.push(now.clone());
    }
    steps
}

fn compare(name: &str, inputs: usize, outputs: usize, clocks: usize, rare: &[usize]) {
    let Some(tools) = tools() else { return };
    let built = build(&tools, name, inputs, outputs);
    let mut random = Random(1);
    let steps = steps(&mut random, inputs, clocks, rare, 6_000);
    let expected = simulate(&tools, &built, &steps);
    assert_eq!(expected.len(), steps.len());
    let table = database().by_name(built.image.device).unwrap().package(PACKAGE).unwrap();
    let pins = pins(inputs + outputs);
    for waves in [true, false] {
        let mut design = Design::with_probes(&built.image, |_| false, waves).unwrap();
        assert!(design.troubles.is_empty(), "{:?}", design.troubles);
        let pads: Vec<usize> = pins.iter().map(|pin| design.pads.iter().position(|pad| pad.pio == table[pin]).unwrap()).collect();
        let mut wrong: Vec<(usize, usize)> = Vec::new();
        let (mut known, mut seen_high, mut seen_low) = (0, vec![false; outputs], vec![false; outputs]);
        for (number, (step, line)) in steps.iter().zip(&expected).enumerate() {
            for (index, level) in step.iter().enumerate() {
                let input = design.pads[pads[index]].input;
                if design.engine.level(input) != *level {
                    design.engine.set(input, *level);
                }
            }
            for (bit, digit) in line.bytes().rev().enumerate() {
                let pad = &design.pads[pads[inputs + bit]];
                assert!(design.engine.watched(pad.enable), "output {bit} is off");
                let level = design.engine.watched(pad.output);
                if digit == b'x' {
                    continue;
                }
                known += 1;
                if level {
                    seen_high[bit] = true
                } else {
                    seen_low[bit] = true
                }
                if level != (digit == b'1') {
                    wrong.push((number, bit));
                }
            }
        }
        // for the search: how often each output is wrong, with the highest inputs that move, which often choose something
        let mut by_output = std::collections::BTreeMap::new();
        for (number, bit) in &wrong {
            let step: String = steps[*number].iter().rev().take(16).map(|level| if *level { '1' } else { '0' }).collect();
            by_output.entry(*bit).or_insert_with(|| (0, *number, step)).0 += 1;
        }
        assert!(wrong.is_empty(), "{name}, waves {waves}: output, how often wrong, first step, inputs: {by_output:?}");
        assert!(!design.engine.oscillates());
        let still = (0..outputs).filter(|bit| !seen_high[*bit] || !seen_low[*bit]).count();
        assert!(known > outputs * steps.len() / 2 && still <= outputs / 4, "{known} known, {still} outputs never moved");
        eprintln!("{name}: {:?} gates, flip-flops and blocks, {known} levels equal", design.size);
    }
}

#[test]
fn flip_flops_carries_and_wide_tables() {
    compare("logic", 16, 48, 2, &[2]);
}
#[test]
fn memory_in_lookup_tables() {
    compare("lutram", 32, 32, 2, &[]);
}
#[test]
fn block_ram_in_all_widths_and_modes() {
    compare("bram", 64, 72, 2, &[5]);
}
#[test]
fn multipliers() {
    compare("multiplier", 40, 72, 1, &[2]);
}

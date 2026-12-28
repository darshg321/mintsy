//! Real bitstreams against `icebox_vlog`, which turns the same bits into Verilog, run by Icarus Verilog.
//! `ICE40_BITSTREAMS` names a folder with `.bin` files.
#![allow(clippy::unwrap_used)]
mod common;
use common::{Bench, Random, follow, image, load, pins, run, scratch, steps};
use ice40::blocks::Cell;
use ice40::chipdb;
use ice40::circuit::Oscillator;
use ice40::design::Design;
use std::collections::HashMap;
use std::path::Path;

fn wire_named(verilog: &str, name: &str) -> Option<String> {
    wire_at(verilog, &format!("'{name}'"))
}

/// `icebox_vlog` names the wires in comments behind their declaration: `wire n5;` then `// (0, 0, 'glb_netwk_4')`.
fn wire_at(verilog: &str, place: &str) -> Option<String> {
    let mut wire = None;
    for line in verilog.lines() {
        if let Some(declared) = line.strip_prefix("wire ").or_else(|| line.strip_prefix("reg ")) {
            wire = declared.split([';', ' ']).next();
        } else if line.starts_with("// (") && line.contains(place) {
            return wire.map(ToString::to_string);
        }
    }
    None
}

/// `icebox_vlog` declares its ports a second time in the body, which Icarus Verilog refuses. Behaviour stays the same.
fn mend(verilog: &str) -> String {
    let header = verilog.lines().find(|l| l.starts_with("module chip")).unwrap().to_string();
    let mut new_header = header.clone();
    let ports: Vec<&str> = header.split(['(', ',', ')']).filter_map(|p| p.trim().split(' ').nth(1)).collect();
    let mut body = Vec::new();
    for line in verilog.lines().filter(|l| **l != header) {
        let words: Vec<&str> = line.split([' ', ';']).collect();
        match words[..] {
            ["wire", name, ""] if ports.contains(&name) => {}
            ["reg", name, "=", "0", ""] if ports.contains(&name) => {
                new_header = new_header.replace(&format!("output {name}"), &format!("output reg {name}"));
                body.push(format!("initial {name} = 0;"));
            }
            _ => body.push(line.to_string()),
        }
    }
    format!("{new_header}\n{}\n", body.join("\n"))
}

/// The wire behind the output of every logic cell, from `// (5, 7, 'lutff_3/out')`.
fn cell_wires(verilog: &str) -> HashMap<[u8; 3], String> {
    let mut wires = HashMap::new();
    let mut wire = "";
    for line in verilog.lines() {
        if let Some(declared) = line.strip_prefix("wire ").or_else(|| line.strip_prefix("reg ")) {
            wire = declared.split([';', ' ']).next().unwrap();
        } else if let Some(place) = line.strip_prefix("// (").and_then(|l| l.strip_suffix("/out')")) {
            let fields: Vec<&str> = place.split(", ").collect();
            if let [x, y, cell] = fields[..]
                && let Some(z) = cell.strip_prefix("'lutff_")
            {
                wires.insert([x, y, z].map(|n| n.parse().unwrap()), wire.to_string());
            }
        }
    }
    wires
}

/// Clears bits of a tile in an `.asc` file, given as (row, column).
fn clear(asc: &str, tile: &str, bits: &[(usize, usize)]) -> String {
    let mut lines: Vec<String> = asc.lines().map(ToString::to_string).collect();
    let start = lines.iter().position(|l| l == tile).unwrap() + 1;
    for (row, column) in bits {
        lines[start + row].replace_range(column..&(column + 1), "0");
    }
    lines.join("\n") + "\n"
}

/// `icebox_vlog` knows neither the oscillators nor all kinds of PLL. It takes a global net driven by one of them for the
/// pad that could drive it. Without the bits that connect them the net is open, and the test bench drives it.
fn without_clock_cells(asc: &str, globals: &[usize]) -> String {
    let device = chipdb::device("5k").unwrap();
    let bits = globals.iter().map(|g| {
        let bit = device.extra_bits.iter().find(|b| b.name == format!("padin_glb_netwk.{g}")).unwrap();
        format!(".extra_bit {} {} {}", bit.bank, bit.x, bit.y)
    });
    let bits: Vec<String> = bits.collect();
    let asc: Vec<&str> = asc.lines().filter(|l| !bits.iter().any(|b| b == l)).collect();
    // PLLTYPE_0 is PLLCONFIG_5 of tile 12 31, the other two are 1 and 3 of tile 14 31
    let asc = clear(&(asc.join("\n") + "\n"), ".io_tile 12 31", &[(2, 3)]);
    clear(&asc, ".io_tile 14 31", &[(0, 2), (3, 3)])
}

/// The internal clocks of a design: number for the evaluator, global net.
fn clocks(design: &Design) -> Vec<(usize, usize)> {
    let global = |net| (0..8).find(|g| design.device.net(5, 5, &format!("glb_netwk_{g}")) == Some(net));
    let oscillators = design.clocks.iter().map(|c| (c.input, if c.oscillator == Oscillator::Low { 5 } else { 4 }));
    let plls = design.specials.iter().filter(|s| s.cell.kind == "PLL").flat_map(|pll| {
        let outputs = pll.cell.outputs.iter().filter(|o| o.0.starts_with("GLOBAL"));
        outputs.map(|(name, net)| (pll.output(name).unwrap(), global(*net).unwrap()))
    });
    oscillators.chain(plls).collect()
}

fn compare(path: &Path) {
    let mut design = load(path);
    let name = path.file_stem().unwrap().to_str().unwrap();
    // `icebox_vlog` leaves these out
    if let Some(other) = design.specials.iter().find(|s| !matches!(s.cell.kind, "RGBA_DRV" | "PLL")) {
        eprintln!("{name}: not compared, has a {}", other.cell.kind);
        return;
    }
    if design.engine.models().any(|model| !matches!(model, Cell::Ram(_))) {
        eprintln!("{name}: not compared, has multipliers or SPRAM");
        return;
    }
    let folder = scratch(&format!("icebox_{name}"));
    let asc = folder.join("chip.asc");
    run("iceunpack", &folder, &[path.to_str().unwrap(), asc.to_str().unwrap()]);
    let clocks = clocks(&design);
    let globals: Vec<usize> = clocks.iter().map(|c| c.1).collect();
    std::fs::write(&asc, without_clock_cells(&std::fs::read_to_string(&asc).unwrap(), &globals)).unwrap();
    let verilog = run("icebox_vlog", &folder, &["-l", "-d", "sg48", "chip.asc"]);
    std::fs::write(folder.join("chip.v"), mend(&verilog)).unwrap();

    let inputs = pins(&design, "sg48", |p| p.is_input && !p.is_output);
    let outputs = pins(&design, "sg48", |p| p.is_output);
    let wires: Vec<String> = globals.iter().map(|g| wire_named(&verilog, &format!("glb_netwk_{g}")).unwrap()).collect();
    let clocks: Vec<usize> = clocks.iter().map(|c| c.0).collect();
    // the lock signal of the PLL comes in under this name
    let lock = design.specials.iter().find_map(|s| s.output("LOCK"));
    let high: Vec<String> = lock.map(|_| wire_at(&verilog, "(1, 30, 'neigh_op_tnl_1')").unwrap()).into_iter().collect();
    let cells = cell_wires(&verilog);
    let mut probed = Design::with_probes(&image(path), |place| cells.contains_key(&place), true).unwrap();
    let inner: Vec<String> = probed.probes.iter().map(|p| cells[&p.0].clone()).collect();
    let mut random = Random(1);
    let steps = steps(&mut random, 40_000, inputs.len(), clocks.len(), 0.2);
    let module = "chip".to_string();
    let bench = Bench { module, inputs: &inputs, outputs: &outputs, inner: &inner, clocks: &wires, high: &high };
    bench.write(&folder, &steps);
    run("iverilog", &folder, &["-g2012", "-o", "bench", "bench.v", "chip.v", "/usr/share/yosys/ice40/cells_sim.v"]);
    let reference = run("vvp", &folder, &["-n", "bench"]);
    // every logic cell first, then the pads of the circuit as it normally runs
    for engine in [&mut probed.engine, &mut design.engine] {
        if let Some(lock) = lock {
            engine.set(lock, true);
        }
    }
    let inside = follow(&mut probed, &inputs, &outputs, &clocks, &steps, &reference);
    let changes = follow(&mut design, &inputs, &outputs, &clocks, &steps, &reference);
    let (all, size) = (probed.probes.len(), design.size);
    eprintln!("{name}: {} steps equal in {all} cells, moved in {inside}, pads in {changes}; runs as {size:?}", steps.len());
}

#[test]
fn real_bitstreams_equal_icebox_vlog() {
    let Some(folder) = std::env::var_os("ICE40_BITSTREAMS") else {
        eprintln!("SKIPPED: set ICE40_BITSTREAMS to a folder with .bin files to compare them with icebox_vlog");
        return;
    };
    let mut paths: Vec<_> = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()).collect();
    paths.retain(|p| p.extension().is_some_and(|e| e == "bin"));
    paths.sort();
    assert!(!paths.is_empty(), "no .bin files in ICE40_BITSTREAMS");
    for path in &paths {
        compare(path);
    }
}

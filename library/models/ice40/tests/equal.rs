//! The wave evaluator against the one that goes from event to event, which is itself checked against `icebox_vlog` and the
//! original Verilog: the bitstreams in `ICE40_BITSTREAMS`. `library/cores/fpga/tests/equal.rs` does it with random circuits.
#![allow(clippy::unwrap_used)]
mod common;
use board::Ns;
use common::{Random, image};
use fpga::edges::{Beat, Rate};
use ice40::design::Design;

/// Real designs, all logic cells: they run on their own clocks, and the pads move at random.
#[test]
fn real_bitstreams_run_the_same() {
    let Some(folder) = std::env::var_os("ICE40_BITSTREAMS") else {
        eprintln!("SKIPPED: set ICE40_BITSTREAMS to a folder with .bin files");
        return;
    };
    let mut paths: Vec<_> = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()).collect();
    paths.retain(|p| p.extension().is_some_and(|e| e == "bin"));
    paths.sort();
    for path in &paths {
        let image = image(path);
        let [mut ours, mut theirs] = [true, false].map(|waves| Design::with_probes(&image, |_| true, waves).unwrap());
        assert!(ours.engine.has_waves(), "{path:?} has a loop");
        let [mut clocks, mut reference] = [&ours, &theirs].map(|design| ice40::clockwork::of(design, [48_000_000, 10_000]));
        let mut random = Random(5);
        let mut now = 0;
        let mut changes = 0;
        clocks.update(&mut ours.engine, 0);
        reference.update(&mut theirs.engine, 0);
        // the clock from outside that some of them want
        for (design, clocks) in [(&mut ours, &mut clocks), (&mut theirs, &mut reference)] {
            let package = design.device.package("sg48").unwrap();
            let pio = package.iter().find(|p| p.0 == "15").unwrap().1;
            if let Some(input) = design.pad(pio).map(|pad| pad.input) {
                clocks.set_beat(
                    &mut design.engine,
                    input,
                    Some(Beat { start: 0, rising: true, rate: Rate::new(15_000_000, 1) }),
                    0,
                );
                clocks.update(&mut design.engine, 0);
            }
        }
        let inputs: Vec<usize> = ours.pads.iter().filter(|p| p.is_input && !p.is_output).map(|p| p.input).collect();
        while now < 1_200_000 {
            let end = now + 1 + random.below(30_000) as Ns;
            while now < end {
                let (a, b) = (clocks.run(&mut ours.engine, end), reference.run(&mut theirs.engine, end));
                assert_eq!(a, b, "{path:?}: next change after {now}");
                assert!(ours.engine.watched_words() == theirs.engine.watched_words(), "{path:?} at {a}");
                now = a;
                for (design, clocks) in [(&mut ours, &mut clocks), (&mut theirs, &mut reference)] {
                    if design.engine.take_changed() {
                        clocks.update(&mut design.engine, now);
                        design.engine.take_changed();
                    }
                }
                changes += 1;
            }
            if !inputs.is_empty() {
                let input = inputs[random.below(inputs.len())];
                let level = !ours.engine.level(input);
                if clocks.beat(input).is_none() {
                    ours.engine.set(input, level);
                    theirs.engine.set(input, level);
                }
            }
        }
        eprintln!("{path:?}: equal in {} cells at {changes} moments", ours.probes.len());
    }
}

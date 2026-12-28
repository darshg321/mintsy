//! The wave evaluator against the one that goes from event to event, which is itself checked against `icebox_vlog` and the
//! original Verilog: random circuits, and the bitstreams in `ICE40_BITSTREAMS`.
#![allow(clippy::unwrap_used)]
mod common;
use board::Ns;
use common::{Random, image};
use ice40::circuit::{Block, BlockKind, Circuit, Ff, Gate, HIGH, LOW, Signal};
use ice40::compile::compile;
use ice40::design::Design;
use ice40::edges::{Beat, Rate, Sources};
use ice40::optimise::optimise;
use ice40::runner::Runner;
use ice40::waves;

const INPUTS: usize = 6;
/// The first two inputs are clocks.
const CLOCKS: usize = 2;

/// Any mixture of gates, flip-flops with loops, memories and derived clocks. Gates have no loops among themselves.
fn random_circuit(random: &mut Random) -> (Circuit, Vec<Signal>) {
    let mut circuit = Circuit { signals: 2, ..Circuit::default() };
    let inputs: Vec<Signal> = (0..INPUTS).map(|_| circuit.new_signal()).collect();
    let ffs = 1 + random.below(40);
    let outputs: Vec<Signal> = (0..ffs).map(|_| circuit.new_signal()).collect();
    let ram = random.below(3) == 0;
    let spram = random.below(6) == 0;
    let ram_out: Vec<Signal> = (0..if ram { 16 } else { 0 }).map(|_| circuit.new_signal()).collect();
    let spram_out: Vec<Signal> = (0..if spram { 16 } else { 0 }).map(|_| circuit.new_signal()).collect();
    for _ in 0..random.below(80) {
        let signals = circuit.signals as usize;
        let near = random.below(3) == 0;
        let pick = |random: &mut Random| {
            (if near { signals.saturating_sub(1 + random.below(6)) } else { random.below(signals) }) as Signal
        };
        let count = 1 + random.below(4);
        let inputs = (0..count).map(|_| pick(random)).collect();
        // one half exclusive or, which passes on every change
        let table = if random.below(2) == 0 { 0x6996 } else { random.next() } & ((1 << (1 << count)) - 1);
        let out = circuit.new_signal();
        circuit.gates.push(Gate { inputs, table, out });
    }
    let signals = circuit.signals as usize;
    let any = |random: &mut Random| random.below(signals) as Signal;
    // clocks: mostly the inputs, sometimes a flip-flop or gate
    let clocks: Vec<Signal> =
        (0..3).map(|_| if random.below(4) == 0 { any(random) } else { inputs[random.below(CLOCKS)] }).collect();
    let enables: Vec<Signal> = (0..3).map(|i| if i == 0 { HIGH } else { any(random) }).collect();
    let resets: Vec<Signal> = (0..3).map(|i| if i == 0 { LOW } else { any(random) }).collect();
    let clock = |random: &mut Random| match random.below(10) {
        0 => clocks[2],
        1..4 => inputs[1],
        _ => inputs[0],
    };
    let clocks_inside = !inputs[..CLOCKS].contains(&clocks[2]);
    for q in outputs {
        // An asynchronous reset comes from a pin that is no clock, and not together with clocks that the circuit makes. If it
        // could change because of the edge itself, that would be a race, on a real chip too.
        let is_async = !clocks_inside && random.below(12) == 0;
        let reset = if is_async { inputs[CLOCKS + random.below(INPUTS - CLOCKS)] } else { resets[random.below(3)] };
        circuit.ffs.push(Ff {
            d: any(random),
            q,
            clock: clock(random),
            falling: random.below(8) == 0,
            enable: enables[random.below(3)],
            reset,
            set: random.below(3) == 0,
            is_async,
        });
    }
    if ram {
        // the addresses use few bits, so that reads and writes meet
        let mut inputs: Vec<Signal> = Vec::new();
        for _ in 0..2 {
            inputs.extend((0..11).map(|bit| if matches!(bit, 0..3 | 8..11) { any(random) } else { LOW }));
            inputs.extend([any(random), HIGH]);
        }
        inputs.extend((0..32).map(|_| any(random)));
        let words = Box::new(std::array::from_fn(|_| random.next() as u16));
        let kind = BlockKind::Ram { read_mode: random.below(4) as u8, write_mode: random.below(4) as u8, words };
        circuit.blocks.push(Block {
            kind,
            inputs,
            outputs: ram_out,
            clocks: vec![(clock(random), false), (clock(random), random.below(4) == 0)],
        });
    }
    if spram {
        let mut inputs: Vec<Signal> = (0..14).map(|bit| if bit < 3 { any(random) } else { LOW }).collect();
        inputs.extend((0..5).map(|_| any(random)));
        inputs.extend([HIGH, LOW, LOW, HIGH]);
        inputs.extend((0..16).map(|_| any(random)));
        circuit.blocks.push(Block { kind: BlockKind::Spram, inputs, outputs: spram_out, clocks: vec![(clock(random), false)] });
    }
    (circuit, inputs)
}

/// What a round saw, or what differed in it.
#[derive(Default)]
struct Round {
    has_loop: bool,
    changes: u64,
    long: bool,
}

fn compare(circuit: &Circuit, inputs: &[Signal], watched: &[Signal], random: &mut Random) -> Result<Round, String> {
    let Some(waves) = waves::compile(circuit, inputs, watched) else {
        return Ok(Round { has_loop: true, ..Round::default() });
    };
    let mut events = compile(circuit, inputs, watched);
    let mut waves = Runner::new(compile(circuit, inputs, watched), Some(waves));
    // in half of the rounds the two evaluators take turns
    let takes_turns = random.below(2) == 0;
    if events.oscillates {
        return Err("the wave evaluator should have seen a loop".into());
    }
    let check = |waves: &Runner, events: &ice40::engine::Engine, when: &dyn Fn() -> String| {
        let differ = (0..watched.len()).filter(|i| waves.watched(*i) != events.watched(*i));
        let list: Vec<String> =
            differ.map(|i| format!("signal {}: {} instead of {}", watched[i], waves.watched(i), events.watched(i))).collect();
        if list.is_empty() { Ok(()) } else { Err(format!("{}: {}", when(), list.join(", "))) }
    };
    check(&waves, &events, &|| "at the start".into())?;
    let hears: Vec<(usize, bool)> = (0..INPUTS).map(|input| (input, !waves.needs_falling(input))).collect();
    let mut ours = Sources::new(hears.into_iter());
    let hears: Vec<(usize, bool)> = (0..INPUTS).map(|input| (input, !events.needs_falling(input))).collect();
    let mut theirs = Sources::new(hears.into_iter());
    // two clocks whose edges sometimes fall together
    let rates = [Rate::new(100_000_000, 1), Rate::new([50_000_000, 33_333_333, 70_000_000][random.below(3)], 1)];
    for (input, rate) in rates.into_iter().enumerate() {
        let beat = Some(Beat { start: 10 + 5 * random.below(4) as Ns, rising: random.below(2) == 0, rate });
        ours.set(input, beat, 0, true);
        theirs.set(input, beat, 0, true);
    }
    let mut now = 0;
    let mut round = Round::default();
    for _ in 0..30 {
        let end = now + [3, 20, 400, 3_000][random.below(4)];
        // both stop at each change of a watched signal
        while now < end {
            // a derived clock may undo a change at once, and only one of them stops for that
            let before = waves.watched_words().to_vec();
            let (mut a, mut b) = (now, now);
            while a < end && waves.watched_words() == before {
                waves.take_changed();
                a = waves.run_on(&mut ours, end);
            }
            while b < end && events.watched_words() == before {
                events.take_changed();
                (b, _) = theirs.run_events(&mut events, end, u64::MAX);
            }
            check(&waves, &events, &|| format!("from {now} to {a} or {b} ns"))?;
            if a != b {
                return Err(format!("the next change after {now} ns is at {a} instead of {b} ns"));
            }
            waves.take_changed();
            events.take_changed();
            now = a;
            round.changes += 1;
        }
        if takes_turns && random.below(3) == 0 {
            waves.hand_over(&mut ours);
            check(&waves, &events, &|| format!("after handing over at {now} ns"))?;
        }
        let input = CLOCKS + random.below(INPUTS - CLOCKS);
        let level = random.below(2) == 0;
        waves.set(input, level);
        events.set(input, level);
        check(&waves, &events, &|| format!("input {input} to {level} at {now} ns"))?;
        waves.take_changed();
        events.take_changed();
        if random.below(8) == 0 {
            let beat = (random.below(3) > 0).then(|| Beat { start: now + random.below(20) as Ns, rising: true, rate: rates[1] });
            waves.halt(&mut ours);
            ours.set(1, beat, now, true);
            theirs.set(1, beat, now, true);
            if beat.is_none() {
                waves.set(1, false);
                events.set(1, false);
            }
            check(&waves, &events, &|| format!("clock 1 becomes {beat:?} at {now} ns"))?;
            waves.take_changed();
            events.take_changed();
        }
    }
    if waves.oscillates() || events.oscillates {
        return Err(format!("no end of ticks: {} {}", waves.oscillates(), events.oscillates));
    }
    round.long = waves.reach() == waves::STEPS;
    Ok(round)
}

fn size(circuit: &Circuit) -> usize {
    circuit.gates.len() + circuit.ffs.len() + circuit.blocks.len()
}

/// Leaves out gates, flip-flops and blocks as long as there is still a difference. What they drove is low then.
fn shrink(mut circuit: Circuit, differs: impl Fn(&Circuit) -> Option<String>) -> (Circuit, String) {
    let mut why = differs(&circuit).unwrap_or_default();
    loop {
        let before = size(&circuit);
        for index in (0..size(&circuit)).rev() {
            let mut less = circuit.clone();
            let (gates, ffs) = (circuit.gates.len(), circuit.ffs.len());
            if index < gates {
                less.gates.remove(index);
            } else if index < gates + ffs {
                less.ffs.remove(index - gates);
            } else {
                less.blocks.remove(index - gates - ffs);
            }
            if let Some(reason) = differs(&less) {
                (circuit, why) = (less, reason);
            }
        }
        if size(&circuit) == before {
            return (circuit, why);
        }
    }
}

#[test]
fn random_circuits_run_the_same_in_blocks_and_edge_by_edge() {
    let mut random = Random(11);
    let (mut loops, mut changes, mut long) = (0, 0, 0);
    let mut failures = 0;
    let mut smallest: Option<(Circuit, String)> = None;
    // `EQUAL_ROUNDS` for a longer run
    let rounds = std::env::var("EQUAL_ROUNDS").map_or(1_500, |rounds| rounds.parse().unwrap());
    for number in 0..rounds {
        let (mut circuit, inputs) = random_circuit(&mut random);
        // all signals, or so few that clocks can be left out of a block
        let watched: Vec<Signal> = if random.below(2) == 0 {
            (0..circuit.signals).collect()
        } else {
            (0..4).map(|_| (2 + INPUTS + random.below(circuit.signals as usize - 2 - INPUTS)) as Signal).collect()
        };
        // both evaluators expect what the optimiser leaves: no gate with a constant input
        let same = optimise(&mut circuit, &watched, 4);
        let watched: Vec<Signal> = watched.iter().map(|signal| same[*signal as usize]).collect();
        let seed = random.next();
        match compare(&circuit, &inputs, &watched, &mut Random(seed)) {
            Ok(round) => {
                loops += u32::from(round.has_loop);
                changes += round.changes;
                long += u32::from(round.long);
            }
            Err(_) if failures > 20 => failures += 1,
            Err(_) => {
                failures += 1;
                let (circuit, why) = shrink(circuit, |circuit| compare(circuit, &inputs, &watched, &mut Random(seed)).err());
                if smallest.as_ref().is_none_or(|(other, _)| size(&circuit) < size(other)) {
                    smallest = Some((circuit, format!("circuit {number}, {why}")));
                }
            }
        }
    }
    if let Some((circuit, why)) = smallest {
        let gates = circuit.gates.iter().map(|gate| format!("{gate:?}"));
        let ffs = circuit.ffs.iter().map(|ff| format!("{ff:?}"));
        let blocks = circuit.blocks.iter().map(|block| format!("{:?} {:?} {:?}", block.inputs, block.outputs, block.clocks));
        let parts: Vec<String> = gates.chain(ffs).chain(blocks).collect();
        panic!("{failures} circuits differ, the smallest is {why}\n{}", parts.join("\n"));
    }
    assert!(loops < rounds / 2 && changes > 40_000, "{loops} circuits with loops, {changes} changes");
    assert!(long > rounds / 8, "{long} circuits got to long blocks");
}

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
        let [mut clocks, mut reference] =
            [&ours, &theirs].map(|design| ice40::clockwork::Clockwork::new(design, [48_000_000, 10_000]));
        let mut random = Random(5);
        let mut now = 0;
        let mut changes = 0;
        clocks.update(&mut ours, 0);
        reference.update(&mut theirs, 0);
        // the clock from outside that some of them want
        for (design, clocks) in [(&mut ours, &mut clocks), (&mut theirs, &mut reference)] {
            let package = design.device.package("sg48").unwrap();
            let pio = package.iter().find(|p| p.0 == "15").unwrap().1;
            if let Some(input) = design.pad(pio).map(|pad| pad.input) {
                clocks.set_beat(design, input, Some(Beat { start: 0, rising: true, rate: Rate::new(15_000_000, 1) }), 0);
                clocks.update(design, 0);
            }
        }
        let inputs: Vec<usize> = ours.pads.iter().filter(|p| p.is_input && !p.is_output).map(|p| p.input).collect();
        while now < 1_200_000 {
            let end = now + 1 + random.below(30_000) as Ns;
            while now < end {
                let (a, b) = (clocks.run(&mut ours, end), reference.run(&mut theirs, end));
                assert_eq!(a, b, "{path:?}: next change after {now}");
                assert!(ours.engine.watched_words() == theirs.engine.watched_words(), "{path:?} at {a}");
                now = a;
                for (design, clocks) in [(&mut ours, &mut clocks), (&mut theirs, &mut reference)] {
                    if design.engine.take_changed() {
                        clocks.update(design, now);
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

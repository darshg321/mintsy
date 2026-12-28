//! Real boards with the copper of their layouts in the circuit. They work on the bench, so nothing may go wrong here that does not with ideal
//! wires; and what the copper does has to be there.
#![allow(clippy::unwrap_used)]
use board::{Finding, Kind};
use e2e::{board, is_here};
use kicad::{Physics, Source};
use machine::Machine;

/// What was found in a second, and the machine as it is then.
fn run(name: &str, physics: Physics, faults: &[&str]) -> (Vec<Finding>, Machine) {
    let faults: Vec<String> = faults.iter().map(ToString::to_string).collect();
    let mut loaded = kicad::load_board(&board(name), Source::Schematic, &faults).unwrap();
    loaded.physics = physics;
    let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs).unwrap();
    circuit::lay(&loaded, machine.board());
    machine.run_for(1_000_000_000).unwrap();
    (machine.board().findings().to_vec(), machine)
}

#[test]
fn boards_that_work_on_the_bench_work_with_their_copper() {
    for name in ["mini-air", "ultisense", "icey"] {
        if !is_here(name) {
            continue;
        }
        let (ideal, _) = run(name, Physics::Ideal, &[]);
        let (real, mut machine) = run(name, Physics::Real, &[]);
        assert!(machine.board().is_laid());
        let new: Vec<String> =
            real.iter().filter(|finding| !ideal.iter().any(|old| old.brief() == finding.brief())).map(Finding::text).collect();
        assert!(new.is_empty(), "{name}: {new:#?}");
        // the edges were counted, and each wire radiates something
        let spectrum = machine.board().spectrum().unwrap();
        assert!(!spectrum.wires.is_empty(), "{name}");
        // edges of a wire that was in use, with a delay that fits a small board
        let net = spectrum.wires[0].traffic.net;
        let edge = machine.board().edge(net, true).unwrap();
        for at in edge.pins.iter().filter(|at| at.pin != edge.from) {
            let changes = at.changes.iter().filter(|(ns, _)| (-3.0..200.0).contains(ns)).count();
            assert_eq!(changes, 1, "{name} {}: {:?}", machine.board().net_name(net), at.changes);
        }
    }
}

#[test]
fn findings_of_the_copper_say_so() {
    // nothing of this kind may come from a board whose wires are ideal
    if is_here("icey") {
        let (ideal, mut machine) = run("icey", Physics::Ideal, &[]);
        assert!(!machine.board().is_laid() && machine.board().spectrum().is_none());
        assert!(!ideal.iter().any(|f| f.kind == Kind::Signal && f.evidence.iter().any(|e| e.curve.is_some())));
    }
}

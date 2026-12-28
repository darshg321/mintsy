//! Real boards with the copper of their layouts in the circuit. They work on the bench, so nothing may go wrong here that does not with ideal
//! wires; and what the copper does has to be there.
#![allow(clippy::unwrap_used)]
use board::{Finding, Kind};
use e2e::{Session, board, is_here, missing};
use kicad::{Physics, Source};
use machine::Machine;
use serde_json::json;
use std::path::Path;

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
        // an edge of a wire that was in use arrives once
        let net = spectrum.wires[0].traffic.net;
        let edge = machine.board().edge(net, true).unwrap();
        for at in edge.pins.iter().filter(|at| at.pin != edge.from) {
            assert_eq!(at.changes.len(), 1, "{name} {}: {:?}", machine.board().net_name(net), at.changes);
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

/// A sketch that looks for a network, so that the transmitter takes its 355 mA now and then; `faults` take the capacitors away.
fn on_the_air(faults: &[&str]) -> Option<(Vec<Finding>, String)> {
    let sketch = "ultisense_radio";
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../.tools/sketches/{sketch}/{sketch}.ino.merged.bin"));
    if !program.is_file() {
        missing(program.display());
        return None;
    }
    if !is_here("ultisense") {
        return None;
    }
    let faults: Vec<String> = faults.iter().map(ToString::to_string).collect();
    let mut loaded = kicad::load_board(&board("ultisense"), Source::Schematic, &faults).unwrap();
    loaded.programs.iter_mut().filter(|own| own.processor == "U1").for_each(|own| own.file.clone_from(&program));
    let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs).unwrap();
    circuit::lay(&loaded, machine.board());
    machine.run_for(1_500_000_000).unwrap();
    Some((machine.board().findings().to_vec(), machine.status()["U1"].to_string()))
}

#[test]
fn a_radio_needs_the_capacitors_at_its_supply() {
    let is_sag = |finding: &Finding| finding.kind == Kind::Power && finding.is_about("U1") && finding.is_about("+3V3");
    let Some((findings, _)) = on_the_air(&[]) else { return };
    assert!(!findings.iter().any(is_sag), "{:#?}", findings.iter().map(Finding::text).collect::<Vec<_>>());
    // every capacitor of the 3.3 V supply
    let all = "C2 C6 C9 C10 C11 C12 C13 C15 C16 C24 C25 C26 C27 C28 C29 C30 C31 C32 C33 C36";
    let faults: Vec<String> = all.split(' ').map(|part| format!("remove {part}")).collect();
    let faults: Vec<&str> = faults.iter().map(String::as_str).collect();
    let (findings, status) = on_the_air(&faults).unwrap();
    let sag = findings.iter().find(|finding| is_sag(finding)).unwrap_or_else(|| panic!("no sag: {status}"));
    assert!(sag.evidence.iter().any(|evidence| evidence.curve.is_some()), "{}", sag.text());
}

/// The example `boards/long-clock`: what its serial port says, and whether the clock line is found.
fn long_clock(level: &str, faults: &[&str]) -> Option<(String, bool)> {
    if !is_here("long-clock") {
        return None;
    }
    let session = Session::load(&board("long-clock/board.toml"), faults);
    session.ask("physics", &json!({ "level": level }));
    session.run(1.5);
    let said = session.ask("serial read", &json!({}))["text"].as_str().unwrap().to_owned();
    Some((said, session.has_finding("signal", "CLK")))
}

#[test]
fn a_long_clock_line_works_ideally_and_fails_really() {
    let right = "flash: EF 40 18 as it should be";
    let Some((said, found)) = long_clock("ideal", &[]) else { return };
    assert!(said.contains(right) && !found, "{said}");
    let (said, found) = long_clock("real", &[]).unwrap();
    assert!(said.contains("WRONG") && !said.contains(right) && found, "{said}");
    // with the resistor that belongs there
    let (said, found) = long_clock("real", &["value R1 100"]).unwrap();
    assert!(said.contains(right) && !said.contains("WRONG") && !found, "{said}");
}

//! Two runs of the same board are the same to the last bit, and only the wiring decides.
use crate::boards;
use e2e::{Bench, Outcome, Setup, mini_air_is_here, status};
use serde_json::Value;

fn assert_same(a: &Outcome, b: &Outcome) {
    let findings = |o: &Outcome| format!("{:#?}", o.findings);
    assert_eq!(findings(a), findings(b));
    assert_eq!(a.registers, b.registers);
    assert_eq!((a.instructions, a.simulated), (b.instructions, b.simulated));
    assert_eq!((a.traffic.events, a.traffic.fingerprint), (b.traffic.events, b.traffic.fingerprint), "traces differ");
    assert!(a.traffic.events > 1000);
    assert_eq!(a.board_after.to_string(), b.board_after.to_string());
    assert_eq!(a.mcu.to_string(), b.mcu.to_string());
    assert_eq!(a.cli, b.cli);
}

#[test]
fn two_runs_are_identical() {
    let (Some(first), Some(second)) = (boards::healthy(), boards::healthy_again()) else { return };
    assert_same(first, second);
}

/// If anything reacted to the text of a fault rather than to the wiring, this board would behave differently.
#[test]
fn a_fault_that_is_undone_leaves_no_trace() {
    let (Some(healthy), Some(board)) = (boards::healthy(), boards::swapped_twice()) else { return };
    assert_eq!(board.setup.faults.len(), 2);
    assert_same(healthy, board);
}

/// Every place in which two states of a board differ, with both values.
fn differences(place: &str, a: &Value, b: &Value, found: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) if a.len() == b.len() => {
            a.iter().for_each(|(key, value)| differences(&format!("{place}/{key}"), value, &b[key], found));
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            a.iter().zip(b).enumerate().for_each(|(at, (a, b))| differences(&format!("{place}/{at}"), a, b, found));
        }
        _ if a != b => found.push(format!("{place}: {a} and {b}")),
        _ => {}
    }
}

/// How often somebody looks at the board must not matter. The first start saves the settings, and the core stands still
/// for longer than any of these slices while the flash is erased.
#[test]
fn slices_do_not_matter() {
    if !mini_air_is_here() {
        return;
    }
    let after = |slice: u64| {
        let mut bench = Bench::new(&Setup::untouched()).unwrap();
        while bench.machine.now() < 1_000_000_000 {
            let left = 1_000_000_000 - bench.machine.now();
            bench.run_for(slice.min(left)).unwrap();
        }
        (bench.machine.now(), status(&bench.machine), bench.machine.board().describe())
    };
    let whole = after(1_000_000_000);
    assert_eq!(whole.0, 1_000_000_000);
    for slice in [20_000_000, 97_003] {
        let sliced = after(slice);
        let mut found = Vec::new();
        differences("chip", &whole.1, &sliced.1, &mut found);
        differences("board", &whole.2, &sliced.2, &mut found);
        assert!(sliced.0 == whole.0 && found.is_empty(), "slices of {slice} ns give another result:\n{}", found.join("\n"));
    }
}

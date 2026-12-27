//! Two runs of the same board are the same to the last bit, and only the wiring decides.
use crate::boards;
use e2e::Outcome;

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

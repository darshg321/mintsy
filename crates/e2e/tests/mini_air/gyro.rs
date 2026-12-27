//! Faults around the gyro U2.
//!
//! What Betaflight 2026.12.2 does without a gyro: `fc/init.c` blinks an error for six seconds; `fc/tasks.c` leaves the
//! gyro, filter and PID tasks off, so no motor output is ever written; and `scheduler.c` calls `rxFrameCheck` only
//! `if (gyroEnabled)`, so the stick positions are never parsed although they arrive. The rest runs.
use crate::boards;
use crate::facts::{assert_blamed, assert_lost};
use e2e::Outcome;

const WITHOUT_GYRO: [&str; 5] = ["gyro", "gyro interrupt", "attitude", "receiver", "motors"];

fn assert_gyro_is_missing(board: &Outcome) {
    let firmware = board.firmware.as_ref().unwrap();
    assert_eq!((firmware.gyro(), firmware.sensors.acc_name()), ("NONE", "NONE"));
    assert!(firmware.blockers().contains(&"NOGYRO"), "{:?}", firmware.blockers());
    assert_eq!(board.part("U2")["samples"], 0, "nobody switched the sensor on");
    // the receiver's characters do arrive on the wire
    assert!(board.traffic.serial_bytes["/RECEIVER_TX"] > 100, "{:?}", board.traffic.serial_bytes);
    assert_eq!(board.traffic.waves.len(), 0, "no motor signal: {:?}", board.traffic.waves);
}

/// The headline test.
#[test]
fn swapped_clock_and_data_make_the_gyro_disappear() {
    let Some(board) = boards::gyro_clock_and_data_swapped() else { return };
    assert_lost(board, &WITHOUT_GYRO);
    assert_gyro_is_missing(board);
}

#[test]
fn swapped_clock_and_data_are_explained() {
    let Some(board) = boards::gyro_clock_and_data_swapped() else { return };
    assert_blamed(board, &["U2"], &["never saw a clock", "SCLK", "/ICM_SDI", "/ICM_SCK"]);
}

#[test]
fn a_cut_interrupt_only_costs_the_lock() {
    let Some(board) = boards::gyro_interrupt_cut() else { return };
    assert_lost(board, &["gyro interrupt"]);
    assert_blamed(board, &["/ICM_INT1"], &["goes nowhere"]);
}

#[test]
fn a_cut_chip_select_makes_the_gyro_disappear() {
    let Some(board) = boards::gyro_select_cut() else { return };
    assert_lost(board, &WITHOUT_GYRO);
    assert_gyro_is_missing(board);
}

#[test]
fn a_cut_chip_select_is_explained() {
    let Some(board) = boards::gyro_select_cut() else { return };
    assert_blamed(board, &["U2", "/ICM_CS"], &["CS", "floats"]);
}

#[test]
fn a_gyro_without_supply_does_not_answer() {
    let Some(board) = boards::gyro_supply_cut() else { return };
    assert!(!board.powered("U2") && boards::healthy().unwrap().powered("U2"));
    assert_lost(board, &WITHOUT_GYRO);
    assert_gyro_is_missing(board);
}

#[test]
fn a_gyro_without_supply_is_explained() {
    let Some(board) = boards::gyro_supply_cut() else { return };
    assert_blamed(board, &["U2"], &["not connected to a supply"]);
}

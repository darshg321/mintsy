//! The wrong battery, or none.
use crate::boards;
use crate::facts::{assert_blamed, assert_lost, within};
use e2e::Outcome;

fn assert_dead(board: &Outcome) {
    assert_eq!((board.state(), board.instructions), ("no power", 0));
    for net in ["+5V", "+3.3V", "/ICM_3V3"] {
        assert!(board.volts(net).is_none_or(|v| v.abs() < 0.1), "{net} is at {:?}", board.volts(net));
    }
}

/// Q1 blocks, so only what hangs directly on the pack is hit.
#[test]
fn a_reversed_battery_is_blocked_from_the_board_but_kills_the_esc() {
    let Some(board) = boards::reversed_battery() else { return };
    assert_dead(board);
    assert!(board.volts("+BATT").is_none_or(|v| v > -0.3), "{:?}", board.volts("+BATT"));
    assert_eq!(board.part("Q1")["on"], false);
    assert_eq!(boards::battery_only().unwrap().part("Q1")["on"], true);
    // the divider R12/R21 passes a little of it on to the MCU
    assert_blamed(board, &["ESC1", "U4"], &["below ground", "destroyed"]);
}

#[test]
fn one_cell_does_not_start_the_buck_converter() {
    let Some(board) = boards::one_cell() else { return };
    assert_dead(board);
    assert!(within(board.volts("+BATT"), 3.6, 3.7), "{:?}", board.volts("+BATT"));
    assert_eq!(
        (&board.part("U5")["mode"], &boards::battery_only().unwrap().part("U5")["mode"]),
        (&"off".into(), &"holding".into())
    );
    assert_blamed(board, &["U5"], &["stays off", "+BATT", "battery is too small or too empty"]);
}

/// Issue D1. The TPSM84209 is specified from 1.3 times its output, 6.4 V here. With the little current this simulation
/// draws it holds 5 V a bit longer (datasheet figure 27), so what counts is the warning.
#[test]
fn an_empty_pack_is_announced_before_the_5_v_rail_sags() {
    let Some(board) = boards::empty_pack() else { return };
    assert_lost(board, &[]);
    assert!(within(board.volts("+5V"), 4.9, 5.0), "{:?}", board.volts("+5V"));
    assert_blamed(board, &["U5"], &["needs 6.4 V", "+BATT is 6.00 V", "sag"]);
}

/// Below 5.4 V in it sags at any load. The microcontroller behind the 3.3 V regulator does not notice.
#[test]
fn a_ruined_pack_drags_the_5_v_rail_down_but_not_the_mcu() {
    let Some(board) = boards::ruined_pack() else { return };
    assert_lost(board, &[]);
    assert!(within(board.volts("+5V"), 4.6, 4.9), "{:?}", board.volts("+5V"));
    assert!(within(boards::healthy().unwrap().volts("+5V"), 4.9, 5.1));
    assert!(within(board.volts("+3.3V"), 3.25, 3.35), "{:?}", board.volts("+3.3V"));
    assert_blamed(board, &["U5"], &["from 5.20 V in", "+5V only gets 4.81 V"]);
}

/// Issue D2: everything runs through D4, so 5 V is a diode drop lower. The ESC is off.
#[test]
fn usb_alone_powers_everything_but_the_motors() {
    let Some(board) = boards::usb_only() else { return };
    assert_lost(board, &["battery voltage", "motors"]);
    assert!(within(board.volts("+5V"), 4.5, 4.75), "{:?}", board.volts("+5V"));
    assert_eq!(board.part("D4")["conducting"], true);
    assert_eq!(boards::healthy().unwrap().part("D4")["conducting"], false, "the battery takes over from USB");
    assert!(f64::from(board.firmware.as_ref().unwrap().analog.volts) < 0.2);
    assert!(!board.powered("ESC1"));
}

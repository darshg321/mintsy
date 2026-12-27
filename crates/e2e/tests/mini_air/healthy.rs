//! The board as designed, on battery and USB.
use crate::boards;
use crate::facts::{assert_lost, line, osd_text, within};
use board::Severity;
use e2e::Outcome;

#[test]
fn everything_works() {
    let Some(board) = boards::healthy() else { return };
    assert_lost(board, &[]);
}

#[test]
fn supplies_are_at_their_nominal_voltage() {
    let Some(board) = boards::healthy() else { return };
    assert!(within(board.volts("+BATT"), 7.95, 8.0), "{:?}", board.volts("+BATT"));
    assert!(within(board.volts("+5V"), 4.9, 5.1), "{:?}", board.volts("+5V"));
    assert!(within(board.volts("+3.3V"), 3.25, 3.35), "{:?}", board.volts("+3.3V"));
    assert!(within(board.volts("/ICM_3V3"), 3.25, 3.35), "{:?}", board.volts("/ICM_3V3"));
}

/// C11 is a real mistake of this board, issue A1. Nothing else may be called one.
#[test]
fn the_only_error_is_the_capacitor_that_is_really_wrong() {
    let Some(board) = boards::healthy() else { return };
    let bad: Vec<_> = board.checks.iter().chain(&board.findings).filter(|f| f.severity > Severity::Info).collect();
    assert!(!bad.is_empty() && bad.iter().all(|f| f.code == "capacitor-voltage" && f.refs[0] == "C11"), "{bad:#?}");
}

#[test]
fn nothing_keeps_the_craft_from_arming() {
    let Some(board) = boards::healthy() else { return };
    assert_eq!(board.firmware.as_ref().unwrap().blockers(), Vec::<&str>::new());
}

/// Camera, OSD chip and transmitter in one line, and battery to OSD through divider, ADC, firmware and SPI.
#[test]
fn the_battery_voltage_can_be_read_off_the_transmitted_picture() {
    let Some(board) = boards::healthy() else { return };
    let path: Vec<&str> =
        board.part("VTX1")["transmitting"]["path"].as_array().unwrap().iter().filter_map(|p| p.as_str()).collect();
    let position = |hop: &str| path.iter().position(|p| *p == hop).unwrap_or_else(|| panic!("{hop} is not on {path:?}"));
    let hops = ["CAM1.VIDEO", "U6.VIN", "U6.VOUT", "VTX1.VIDEO"].map(position);
    assert!(hops.is_sorted(), "{path:?}");

    let text = osd_text(board);
    let number = |word: &str| word.trim_matches(|c: char| !c.is_ascii_digit()).parse::<f64>().ok();
    let shown = text.lines().nth(1).and_then(|row| row.split_whitespace().find_map(number));
    let real = board.part("BAT1")["terminal_volts"].as_f64().unwrap();
    assert!(within(shown, real * 0.98, real * 1.02), "{real} V, but the picture says {text:?}");
}

/// A different upper resistor must change the reading by just that much, or the firmware got its number elsewhere.
#[test]
fn the_battery_is_measured_through_r12_and_r21() {
    let Some(board) = boards::wrong_divider() else { return };
    assert_lost(board, &["battery voltage"]);
    let real = board.part("BAT1")["terminal_volts"].as_f64().unwrap();
    let expected = real * 10.0 / 210.0 * 11.0;
    let read = f64::from(board.firmware.as_ref().unwrap().analog.volts);
    assert!((read - expected).abs() <= 0.02 * expected, "{read} V instead of {expected} V");
}

#[test]
fn it_flies_itself_without_usb() {
    let Some(board) = boards::battery_only() else { return };
    assert_eq!((board.state(), board.usb_at), ("running", None));
    let telemetry = &board.part("RX1")["telemetry"];
    assert!(within(telemetry["battery"]["volts"].as_f64(), 7.8, 8.2), "{telemetry}");
    assert_eq!(telemetry["gps"]["satellites"], 14, "{telemetry}");
    for motor in board.part("ESC1")["motors"].as_array().unwrap() {
        assert!(
            motor["frames"].as_u64() > Some(10_000) && motor["checksum_errors"] == 0 && motor["shape_errors"] == 0,
            "{motor}"
        );
    }
    assert_eq!(board.part("VTX1")["transmitting"]["source"], "CAM1");
}

/// Betaflight 2026.12 defaults to the digital OSD, and neither the target's `config.h` nor `miniair_setup.txt` changes
/// that. Until one of them does, the board's OSD chip draws nothing.
fn assert_only_the_osd_may_be_off(board: &Outcome) {
    let chosen = line(board, "OSD:").unwrap();
    if chosen.contains("MAX7456") {
        println!("no longer an issue: {chosen}");
        assert_lost(board, &[]);
    } else {
        assert!(chosen.contains("MSP"), "{chosen}");
        assert_lost(board, &["OSD chip", "OSD text in the video"]);
        assert_eq!(board.part("VTX1")["transmitting"]["source"], "CAM1", "the camera picture still gets through");
    }
}

#[test]
fn factory_settings_decide_whether_the_osd_chip_is_used() {
    let Some(board) = boards::untouched() else { return };
    assert_only_the_osd_may_be_off(board);
}

/// The ESC answers every bidirectional `DShot` frame on the same wire, 30 us after it.
#[test]
fn the_setup_file_of_the_project_turns_on_rpm_telemetry_and_tunes_the_vtx() {
    let Some(board) = boards::project_settings() else { return };
    assert!(board.typed.len() > 10 && !board.typed.iter().any(|a| a.contains("ERROR")), "{:#?}", board.typed);
    assert_only_the_osd_may_be_off(board);
    let telemetry = &board.driven.as_ref().unwrap().telemetry.0;
    for (n, (motor, told)) in board.esc_driven["motors"].as_array().unwrap().iter().zip(telemetry).enumerate() {
        assert_eq!(motor["signal"], "DShot300 bidirectional");
        let real = motor["rpm"].as_f64().unwrap();
        assert!(
            real > 1000.0 && within(Some(f64::from(told.rpm)), real * 0.98, real * 1.02),
            "M{}: {told:?}, ESC {motor}",
            n + 1
        );
        assert!(told.invalid_percent < 1.0, "M{}: {told:?}", n + 1);
    }
    // band 5 (Raceband) channel 1 at 25 mW
    let vtx = board.part("VTX1");
    assert_eq!((&vtx["frequency_mhz"], &vtx["power_mw"]), (&5658.into(), &25.into()));
    assert_ne!(boards::healthy().unwrap().part("VTX1")["frequency_mhz"], 5658);
}

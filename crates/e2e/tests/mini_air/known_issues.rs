//! Mistakes that are in the Mini-Air today, numbered as in its ISSUES.md. The simulator has to find them.
use crate::boards;
use crate::facts::assert_blamed;
use board::Severity;

/// A1: C11 is a 6.3 V part on the battery. The proposed fix is to leave it out.
#[test]
fn a1_leaving_c11_out_clears_the_last_error() {
    let (Some(board), Some(healthy)) = (boards::without_c11(), boards::healthy()) else { return };
    assert!(healthy.finding("capacitor-voltage").is_some_and(|f| f.refs[0] == "C11" && f.message.contains("6.3 V")));
    crate::facts::assert_lost(board, &[]);
    let bad: Vec<_> = board.checks.iter().chain(&board.findings).filter(|f| f.severity > Severity::Info).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A2: PB2 is BOOT1 and R14 pulls it up, so BOOT starts from RAM.
#[test]
fn a2_the_boot_button_does_not_reach_the_usb_bootloader() {
    let Some(board) = boards::boot_button_held() else { return };
    assert_eq!((&board.mcu["boot"], board.state()), (&"sram".into(), "not booted from flash"));
    assert_eq!((board.usb_at, board.instructions), (None, 0));
    assert_eq!(boards::healthy().unwrap().mcu["boot"], "flash");
    assert_blamed(board, &["U4"], &["BOOT0", "PB2 (BOOT1)", "high at reset"]);
}

/// The fix ISSUES.md proposes for A2 starts with leaving R14 out.
#[test]
fn a2_without_r14_the_button_starts_the_bootloader() {
    let Some(board) = boards::boot_button_held_without_r14() else { return };
    assert_eq!(board.mcu["boot"], "system", "{}", board.page());
    assert_blamed(board, &["U4"], &["BOOT0", "bootloader"]);
}

/// B1: the ESC's cable plugged in as it comes. USB is not connected, as on the day this would happen.
#[test]
fn b1_the_straight_esc_cable_shorts_the_battery() {
    let Some(board) = boards::straight_esc_cable() else { return };
    assert_eq!((board.state(), board.instructions), ("no power", 0));
    assert_eq!(board.part("BAT1")["terminal_volts"], 0.0);
    assert!(board.part("BAT1")["amps"].as_f64() > Some(100.0), "{}", board.part("BAT1"));
    assert_blamed(board, &["BAT1", "ESC1"], &["shorted", "GND"]);
    assert!(boards::healthy().unwrap().part("BAT1")["amps"].as_f64() < Some(1.0));
}

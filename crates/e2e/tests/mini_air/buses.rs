//! Faults on the I2C bus, the flash, the OSD chip and the microcontroller's crystal.
use crate::boards;
use crate::facts::{assert_blamed, assert_lost};

#[test]
fn without_pull_ups_the_i2c_bus_is_dead() {
    let Some(board) = boards::no_i2c_pull_ups() else { return };
    assert_lost(board, &["barometer", "compass"]);
    assert_blamed(board, &["/SDA", "/SCL"], &["does not idle high", "pull-up"]);
}

#[test]
fn a_grounded_sda_stops_both_chips_on_the_bus() {
    let Some(board) = boards::sda_grounded() else { return };
    assert_lost(board, &["barometer", "compass"]);
    // /SDA is called GND now, and the MCU pin on it fights the short
    assert_blamed(board, &["/SCL", "U4"], &["does not idle high", "0.00 V", "shorted"]);
}

#[test]
fn a_flash_without_chip_select_is_not_found() {
    let Some(board) = boards::flash_select_cut() else { return };
    assert_lost(board, &["blackbox flash"]);
}

#[test]
fn a_flash_without_chip_select_is_explained() {
    let Some(board) = boards::flash_select_cut() else { return };
    assert_blamed(board, &["U7", "/MEM_CS"], &["CS", "floats"]);
}

/// The AT7456E does everything with its 27 MHz clock, also passing the video on.
#[test]
fn without_its_crystal_the_osd_chip_swallows_the_picture() {
    let Some(board) = boards::no_osd_crystal() else { return };
    assert_lost(board, &["OSD chip", "OSD text in the video"]);
    assert!(board.part("VTX1")["transmitting"].is_null(), "{}", board.part("VTX1"));
    assert_eq!(boards::healthy().unwrap().part("VTX1")["transmitting"]["source"], "CAM1");
    assert_blamed(board, &["U6"], &["27 MHz", "crystal"]);
}

/// Betaflight runs on the internal 16 MHz, sees that this is not 168 MHz and restarts to fix it, for ever
/// (`OverclockRebootIfNecessary`).
#[test]
fn without_its_crystal_the_firmware_restarts_for_ever() {
    let Some(board) = boards::no_mcu_crystal() else { return };
    assert_eq!((board.usb_at, &board.mcu["clock"]["hse_hz"]), (None, &serde_json::Value::Null));
    let resets = |o: &e2e::Outcome| o.mcu["resets"]["Software"].as_u64().unwrap_or(0);
    assert!(resets(board) > 50, "{}", board.mcu["resets"]);
    assert!(resets(boards::healthy().unwrap()) <= 2, "one for the settings, one for the first start");
    assert_eq!(board.part("U2")["samples"], 0, "it never gets to the gyro");
    assert_blamed(board, &["U4"], &["no crystal", "PH0", "PH1"]);
}

/// The PLL multiplies by what fits an 8 MHz crystal, so everything runs 25/8 times too fast. A real chip would not
/// survive 525 MHz for long enough to run anything; the simulated one shows what the baud rates would be.
#[test]
fn a_25_mhz_crystal_makes_every_clock_wrong() {
    let Some(board) = boards::wrong_mcu_crystal() else { return };
    assert_eq!(board.usb_at, None, "USB needs exactly 48 MHz");
    assert_eq!(board.mcu["hclk_hz"], 525_000_000);
    assert_eq!(board.part("ESC1")["motors"][0]["signal"], serde_json::Value::Null, "the ESC understands nothing");
    assert_eq!(boards::healthy().unwrap().part("ESC1")["motors"][0]["signal"], "DShot600");
    let blamed = board.findings.iter().any(|f| f.refs == ["U4"] && f.message.contains("525") && f.message.contains("crystal"));
    assert!(blamed, "{:#?}", board.findings);
}

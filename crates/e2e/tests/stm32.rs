//! Release binaries of other people's projects on STM32 chips of the library, unmodified. Skipped where they have not been fetched:
//!
//!     .ref/firmware/lumenpnp/v4-lumenpnp-firmware-00.bin   https://github.com/opulo-inc/lumenpnp/releases/tag/v4.1.0
#![allow(clippy::unwrap_used)]
use e2e::chip::{Desk, board};
use std::path::{Path, PathBuf};

fn firmware(name: &str) -> Option<PathBuf> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.ref/firmware").join(name);
    if !file.is_file() {
        e2e::missing(file.display());
        return None;
    }
    Some(file)
}

/// Marlin 2.1 built with ST's Arduino core, on an STM32F407: 168 MHz from an 8 MHz crystal, USB serial port, `SysTick`, settings in the
/// backup SRAM, `NeoPixels` by counting cycles, motor drivers over a serial line that a timer makes.
#[test]
fn marlin_answers_over_usb() {
    let Some(file) = firmware("lumenpnp/v4-lumenpnp-firmware-00.bin") else { return };
    let mut desk = Desk::with(&board("stm32f40x", 8.0, false, &["PB6", "PB7"]).unwrap(), &file).unwrap();
    let greeting = desk.wait("PlannerBufferBytes", 1000).unwrap();
    assert!(greeting.contains("External Reset") && greeting.contains("Marlin bugfix-2.1.x"), "{greeting}");
    desk.wait("Hardcoded Default Settings Loaded", 8000).unwrap();
    let about = desk.ask("M115", "ok\n", 4000).unwrap();
    assert!(about.contains("MACHINE_TYPE:LumenPnP") && about.contains("AXIS_COUNT:5"), "{about}");
    let place = desk.ask("M114", "ok\n", 1000).unwrap();
    assert!(place.contains("X:0.00 Y:0.00 Z:0.00"), "{place}");

    let status = desk.status();
    assert_eq!((&status["hclk_hz"], &status["clock"]["usb_hz"]), (&168_000_000.into(), &48_000_000.into()));
    assert_eq!(status["resets"], serde_json::json!({ "PowerOn": 1 }));
    let findings: Vec<&str> = desk.machine.board().findings().iter().map(|finding| finding.message.as_str()).collect();
    assert_eq!(findings, Vec::<&str>::new());

    // the backup SRAM keeps the settings over a reset, as it would with a battery
    desk.ask("M500", "ok\n", 1000).unwrap();
}

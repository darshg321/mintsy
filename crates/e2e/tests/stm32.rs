//! Release binaries of other people's projects on STM32 chips of the library, unmodified. Skipped where they have not been fetched:
//!
//!     .ref/firmware/lumenpnp/v4-lumenpnp-firmware-00.bin   https://github.com/opulo-inc/lumenpnp/releases/tag/v4.1.0
//!     .ref/firmware/skr-mini-e3/v2.0.bin                   github.com/bigtreetech/BIGTREETECH-SKR-mini-E3, firmware/V2.0/firmware.bin
//!     .ref/firmware/bluepill/generic_boot20_pc13.bin       github.com/rogerclarkmelbourne/STM32duino-bootloader, binaries/
#![allow(clippy::unwrap_used)]
use e2e::chip::{Desk, board, warm};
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

/// Marlin 2.0 for a common printer board, on an STM32F103 at 72 MHz: linked behind a bootloader, USB by the controller with packet
/// memory, temperatures by the converter and DMA. 100 kOhm is what the usual thermistor has at 25 °C, against 4.7 kOhm to the supply.
#[test]
fn marlin_on_an_f103_reads_its_thermistors() {
    let Some(file) = firmware("skr-mini-e3/v2.0.bin") else { return };
    let mut spec = board("stm32f103xe", 8.0, false, &["PB6", "PB7"]).unwrap();
    warm(&mut spec, &["PA0", "PC3"]);
    let mut desk = Desk::with(&spec, &file).unwrap();
    let greeting = desk.wait("PlannerBufferBytes", 3000).unwrap();
    assert!(greeting.contains("PowerUp") && greeting.contains("Marlin bugfix-2.0.x"), "{greeting}");
    let about = desk.ask("M115", "FIRMWARE_NAME:", 12_000).unwrap();
    assert!(about.contains("Hardcoded Default Settings Loaded"), "{about}");
    let warm = desk.ask("M105", " @:", 3000).unwrap();
    let degrees = |label: &str| -> f64 {
        let text = warm.rsplit(label).next().unwrap();
        text.split_whitespace().next().unwrap().parse().unwrap_or_else(|_| panic!("{warm}"))
    };
    assert!((degrees("T:") - 25.0).abs() < 1.0 && (degrees("B:") - 25.0).abs() < 1.0, "{warm}");
    assert_eq!(desk.status()["hclk_hz"], 72_000_000);
}

/// The bootloader of the Blue Pill (libmaple, no HAL) shows itself as a DFU device, then starts the sketch that comes with it.
#[test]
fn a_blue_pill_starts_its_sketch_through_the_bootloader() {
    let Some(file) = firmware("bluepill/generic_boot20_pc13.bin") else { return };
    let mut desk = Desk::with(&board("stm32f103x8", 8.0, false, &[]).unwrap(), &file).unwrap();
    let mut names = Vec::new();
    let mut said = String::new();
    for _ in 0..300 {
        desk.run(10).unwrap();
        names.extend(desk.computer.devices().map(|(_, _, device)| (device.vendor, device.product)));
        said += &desk.heard();
        if said.contains("www.stm32duino.com") {
            break;
        }
    }
    names.dedup();
    assert_eq!(names, [(0x1EAF, 0x0003), (0x1EAF, 0x0004)], "the bootloader, then the serial port of the sketch");
    assert!(said.contains("Congratulations, you have installed the STM32duino bootloader"), "{said}");
}

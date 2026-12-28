//! Release binaries of other people's projects on STM32 chips of the library, unmodified. Skipped where they have not been fetched:
//!
//!     .ref/firmware/lumenpnp/v4-lumenpnp-firmware-00.bin   https://github.com/opulo-inc/lumenpnp/releases/tag/v4.1.0
//!     .ref/firmware/skr-mini-e3/v2.0.bin                   github.com/bigtreetech/BIGTREETECH-SKR-mini-E3, firmware/V2.0/firmware.bin
//!     .ref/firmware/bluepill/generic_boot20_pc13.bin       github.com/rogerclarkmelbourne/STM32duino-bootloader, binaries/
//!     .ref/firmware/micropython/BOARD.hex                  https://micropython.org/download/BOARD, v1.29.0
#![allow(clippy::unwrap_used)]
use board::TraceEvent;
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

/// What leaves the chip over a UART at this pad, until `wanted` is in it.
fn printed(desk: &mut Desk, pad: &str, wanted: &str, patience_ms: u64) -> String {
    let mut text = Vec::new();
    desk.machine.board().set_trace(true);
    for _ in 0..patience_ms / 50 {
        desk.run(50).unwrap();
        for event in desk.machine.board().take_trace() {
            if let TraceEvent::Serial { net, byte, .. } = event
                && desk.machine.board().net_name(net) == pad
            {
                text.push(byte.value);
            }
        }
        if String::from_utf8_lossy(&text).contains(wanted) {
            break;
        }
    }
    String::from_utf8_lossy(&text).into_owned()
}

/// `MicroPython` for ST's own boards says at its prompt which chip it was built for. Before that it has read the flash size, started
/// the clock tree of that chip and made a file system, which erases and programs its flash.
#[test]
fn micropython_starts_on_the_other_f4_chips() {
    for (entry, build, pad, says) in [
        ("stm32f401xe", "NUCLEO_F401RE", "PA2", "NUCLEO-F401RE with STM32F401xE"),
        ("stm32f411", "NUCLEO_F411RE", "PA2", "NUCLEO-F411RE with STM32F411xE"),
        ("stm32f446", "NUCLEO_F446RE", "PA2", "NUCLEO-F446RE with STM32F446xx"),
        ("stm32f42x", "NUCLEO_F429ZI", "PD8", "NUCLEO-F429ZI with STM32F429"),
    ] {
        let Some(file) = firmware(&format!("micropython/{build}.hex")) else { continue };
        let mut desk = Desk::with(&board(entry, 8.0, true, &[]).unwrap(), &file).unwrap();
        let text = printed(&mut desk, pad, ">>> ", 40_000);
        assert!(text.contains(says) && text.contains(">>> "), "{entry}: {text}");
        assert_eq!(desk.status()["resets"], serde_json::json!({ "PowerOn": 1 }), "{entry}");
        let errors = desk.machine.board().findings().iter().any(|finding| finding.severity == board::Severity::Error);
        assert!(!errors, "{entry}: {:?}", desk.machine.board().findings());
    }
}

/// The same over USB, with somebody typing.
#[test]
fn micropython_calculates_at_its_prompt() {
    let Some(file) = firmware("micropython/WEACT_F411_BLACKPILL.hex") else { return };
    let mut desk = Desk::with(&board("stm32f411", 25.0, true, &[]).unwrap(), &file).unwrap();
    let greeting = desk.wait(">>> ", 30_000).unwrap();
    assert!(greeting.contains("WEACT_F411_BLACKPILL with STM32F411CE"), "{greeting}");
    let answer = desk.ask("import machine; print(machine.freq(), sum(range(1000)))\r", ">>> ", 3000).unwrap();
    assert!(answer.contains("(96000000, 96000000, 24000000, 48000000) 499500"), "{answer}");
    let findings: Vec<&str> = desk.machine.board().findings().iter().map(|finding| finding.message.as_str()).collect();
    assert_eq!(findings, Vec::<&str>::new());
}

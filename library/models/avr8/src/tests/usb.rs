//! The USB controller with firmware of Arduino, if it is there (see `crates/e2e/tests/arduino.rs`): the questions of a computer.
use super::rig::Rig;
use board::{Control, Processor, UsbFunction};
use serde_json::json;
use std::path::PathBuf;
use testbench::part;

const MS: u64 = 1_000_000;

fn file(name: &str) -> Option<PathBuf> {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../.tools/avr/e2e").join(name);
    file.is_file().then_some(file)
}

fn with_cable(chip: &str, fuses: &str, program: &PathBuf) -> Rig {
    let host = [("VBUS", "V5"), ("GND", "GND"), ("DP", "D+"), ("DM", "D-")];
    Rig::load(chip, 16_000_000, fuses, program, vec![part("PC1", "UsbHost", "", json!({}), &host)])
}

/// Asks until there is an answer.
fn ask(rig: &mut Rig, setup: [u8; 8]) -> Result<Vec<u8>, String> {
    for _ in 0..2000 {
        let usb = rig.chip.usb().ok_or("no USB")?;
        match usb.control(setup, &[]) {
            Control::Done(data) => return Ok(data),
            Control::Stall => return Err("stall".into()),
            Control::Later => rig.run(MS / 10),
        }
    }
    Err(format!("no answer: {} {}", rig.status(), rig.chip.soc.usb.as_ref().map_or(String::new(), |usb| usb.describe())))
}

fn device_descriptor(chip: &str, fuses: &str, program: &str) -> Option<[u16; 2]> {
    let mut rig = with_cable(chip, fuses, &file(program)?);
    for _ in 0..200 {
        rig.run(10 * MS);
        if rig.chip.usb().is_some_and(|usb| usb.attached()) {
            break;
        }
    }
    let answer = ask(&mut rig, [0x80, 6, 0, 1, 0, 0, 18, 0]).unwrap();
    assert_eq!((answer.len(), answer[0], answer[1]), (18, 18, 1), "{answer:02X?}");
    // the configuration: longer than a packet of the smaller one, read in two steps as Linux does
    let head = ask(&mut rig, [0x80, 6, 0, 2, 0, 0, 9, 0]).unwrap();
    let length = head[2];
    let whole = ask(&mut rig, [0x80, 6, 0, 2, 0, 0, length, 0]).unwrap();
    assert_eq!((whole.len(), &whole[..9]), (usize::from(length), &head[..]));
    assert!(ask(&mut rig, [0, 9, 1, 0, 0, 0, 0, 0]).unwrap().is_empty(), "SET_CONFIGURATION");
    assert_eq!(ask(&mut rig, [0x80, 8, 0, 0, 0, 0, 1, 0]).unwrap(), [1], "GET_CONFIGURATION");
    Some([8, 10].map(|at| u16::from_le_bytes([answer[at], answer[at + 1]])))
}

#[test]
fn a_computer_gets_to_know_the_chips() {
    for (chip, fuses, program, id) in [
        ("ATmega32U4", "FF D8 CB", "Caterina-Leonardo.hex", [0x2341, 0x0036]),
        ("ATmega32U4", "FF D9 CB", "leonardo/avr_serial.ino.hex", [0x2341, 0x8036]),
        ("ATmega16U2", "EF D9 F4", "Arduino-COMBINED-dfu-usbserial-atmega16u2-Uno-Rev3.hex", [0x2341, 0x0043]),
    ] {
        if let Some(found) = device_descriptor(chip, fuses, program) {
            assert_eq!(found, id, "{chip} {program}");
        }
    }
}

//! The PicoROM-28 of Martin Donlon with the released firmware and the released tool of its maker, both unchanged. The board has the copper
//! of its layout: it works on the bench, so nothing may go wrong with it here.
#![allow(clippy::unwrap_used)]
use board::{Kind, Ns, Severity};
use e2e::Session;
use kicad::Source;
use machine::Machine;
use serde_json::json;
use std::path::{Path, PathBuf};
use usb::{Trouble, find, read, write};

const MS: Ns = 1_000_000;
const SECOND: Ns = 1_000 * MS;
/// The processor of the board.
const CHIP: &str = "U3";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}
fn board() -> PathBuf {
    root().join("boards/picorom")
}
fn machine(empty: bool) -> Machine {
    let loaded = kicad::load_board(&board(), Source::Schematic, &[]).unwrap();
    let programs = if empty { Vec::new() } else { loaded.programs.clone() };
    let mut machine = Machine::new(&loaded.spec, linked::model, &programs).unwrap();
    circuit::lay(&loaded, machine.board());
    machine
}
/// What the tool of the maker sends to ask for a setting (`pico_link.h`): type 21, the length, the name.
fn ask(machine: &mut Machine, name: &str) -> String {
    let packet = [&[21, name.len() as u8], name.as_bytes()].concat();
    write(machine, CHIP, 1, &packet, SECOND).unwrap();
    let answer = read(machine, CHIP, 0x81, 64, 38, SECOND).unwrap();
    assert_eq!((answer[0], usize::from(answer[1])), (22, answer.len() - 2), "{answer:?}");
    String::from_utf8_lossy(&answer[2..]).into_owned()
}
/// What is said about the wires, and whatever counts as an error.
fn troubles(machine: &mut Machine) -> Vec<String> {
    let findings = machine.board().findings().iter();
    findings.filter(|f| f.kind == Kind::Signal || f.severity == Severity::Error).map(board::Finding::text).collect()
}

/// The clock of its flash is 10 mm long. The ROM goes through the wake-up of the flash with pull-ups on the data lines first, and what holds
/// for those must not be held against the reads that follow.
#[test]
fn the_released_firmware_starts_on_the_real_copper() {
    if !e2e::is_here("picorom") {
        return;
    }
    let mut machine = machine(false);
    assert!(machine.board().is_laid(), "this test is about the copper");
    let device = find(&mut machine, CHIP).unwrap();
    assert_eq!((device.vendor, device.product, device.name.as_str()), (0x2E8A, 0x000A, "PicoROM"));
    assert_eq!(ask(&mut machine, "build_version"), "2.1");
    assert_eq!(troubles(&mut machine), Vec::<String>::new());
}

/// An empty board is a disk. When the UF2 is on it the chip restarts by its watchdog, and the program has to run at once: it resets the
/// second core and waits until that answers.
#[test]
fn it_runs_right_after_its_program_was_copied_onto_the_boot_disk() {
    if !e2e::is_here("picorom") {
        return;
    }
    let mut machine = machine(true);
    assert_eq!(find(&mut machine, CHIP).unwrap().name, "RP2 Boot");
    let image = std::fs::read(root().join(".ref/firmware/picorom/PicoROM-P28_27C512_100ns-2_1.uf2")).unwrap();
    for (index, block) in image.chunks(512).enumerate() {
        let mut command = [0_u8; 31];
        command[..4].copy_from_slice(b"USBC");
        command[4] = index as u8;
        command[8..12].copy_from_slice(&512_u32.to_le_bytes());
        command[14] = 10;
        // WRITE(10), one block, somewhere in the data of the disk
        command[15] = 0x2A;
        command[17..21].copy_from_slice(&(1_000 + index as u32).to_be_bytes());
        command[23] = 1;
        write(&mut machine, CHIP, 2, &command, SECOND).unwrap();
        write(&mut machine, CHIP, 2, block, 2 * SECOND).unwrap();
        match read(&mut machine, CHIP, 0x81, 64, 13, 2 * SECOND) {
            Ok(state) => assert_eq!((&state[..4], state[12]), (&b"USBS"[..], 0), "block {index}"),
            Err(why) => assert_eq!((why, index + 1), (Trouble::Gone, image.len() / 512)),
        }
    }
    machine.run_for(700 * MS).unwrap();
    assert_eq!(find(&mut machine, CHIP).unwrap().name, "PicoROM");
    assert_eq!(ask(&mut machine, "build_version"), "2.1");
    assert_eq!(troubles(&mut machine), Vec::<String>::new());
}

/// It finds the board by its USB device, waits for it with `epoll`, and gives up after a tenth of a second on the clock on the wall.
#[test]
fn the_makers_tool_works_with_it() {
    let tool = root().join(".ref/firmware/picorom/picorom-x86_64-unknown-linux-musl");
    if !e2e::is_here("picorom") {
        return;
    }
    if !tool.exists() {
        return e2e::missing(tool.display());
    }
    let session = Session::load(&board(), &[]);
    let run = |words: &[&str]| {
        let program: Vec<&str> = [tool.to_str().unwrap()].iter().chain(words).copied().collect();
        let done = session.ask("exec", &json!({ "program": program, "after": 0.3 }));
        (done["exit_code"].as_i64(), done["output"].as_str().unwrap_or_default().to_owned())
    };
    let (code, text) = run(&["list"]);
    assert_eq!(code, Some(0), "{text}");
    let name = text.lines().last().unwrap().split_whitespace().next().unwrap().to_owned();
    assert!(!text.contains("No PicoROMs"), "{text}");
    let (code, text) = run(&["get", &name, "build_version"]);
    assert!(code == Some(0) && text.contains("2.1"), "{code:?} {text}");
}

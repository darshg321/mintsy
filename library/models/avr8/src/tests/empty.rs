//! A chip with a boot loader and nothing behind it, as a new Arduino is.
use super::asm::*;
use super::rig::Rig;
use board::Severity;

const MS: u64 = 1_000_000;
/// Starts in the boot section, which is the last 256 words.
const BOOT: &str = "FF DE FF";

/// What Optiboot does after power-on: a call that never returns, and a jump to address 0.
fn loader() -> Vec<u16> {
    vec![0xD000, 0x27EE, 0x27FF, 0x9409] // RCALL to the next word, CLR R30, CLR R31, IJMP
}

fn chip(program: &[u16]) -> Rig {
    let mut words = vec![0xFFFF; 0x4000];
    words[..program.len()].copy_from_slice(program);
    words[0x3F00..0x3F04].copy_from_slice(&loader());
    Rig::new("ATmega328P", 16_000_000, BOOT, &words, vec![])
}

#[test]
fn a_boot_loader_without_a_sketch_is_no_fault() {
    let mut rig = chip(&[]);
    // a round is a millisecond and costs two bytes: after 1.2 s the stack has run through memory, registers and beyond
    rig.run(2500 * MS);
    let status = rig.status();
    assert!(status["cycles"].as_u64().unwrap() > 30_000_000, "it goes on: {status}");
    let said: Vec<_> = rig.board.findings().iter().filter(|finding| finding.message.contains("no sketch yet")).collect();
    assert_eq!(said.len(), 1);
    let worst = rig.board.findings().iter().map(|finding| finding.severity).max();
    assert_eq!(worst, Some(Severity::Info), "{:?}", rig.board.findings());
}

/// The same loader starts a program that goes wrong: that is still said.
#[test]
fn a_program_that_goes_wrong_is_one() {
    for (wrong, text) in [(vec![0x0001], "no instruction"), (sts(0x0F00, 16).to_vec(), "reaches for data")] {
        let mut rig = chip(&[wrong, vec![back(1)]].concat());
        rig.run(100 * MS);
        assert!(rig.found(text) && !rig.found("no sketch"), "{text}: {:?}", rig.board.findings());
    }
}

//! Data watchpoints (Xtensa ISA, debug option: DBREAKA, DBREAKC). FreeRTOS has one for stores at the end of every stack, so the
//! core takes a fast path unless a store comes near; watchpoints for loads look at every access.

use crate::pie::encode;
use crate::replay::{CODE, DATA, EXIT, NoBus, VECTORS, jump, memory};
use crate::runs::need;
use crate::{Core, Cpu, Memory, sr};

const STORE: u32 = 1 << 31;
const LOAD: u32 = 1 << 30;
const WATCHED: u32 = DATA + 64;

/// Instruction with an 8-bit offset, which is zero: `name a3, a5, 0`.
fn simple(op0: u8, r: u8) -> Vec<u8> {
    vec![0x30 | op0, r << 4 | 5, 0]
}

fn run(code: &[u8], address: u32, setup: impl FnOnce(&mut Cpu)) -> (Cpu, Memory) {
    let mut mem = memory();
    mem.write(CODE, code).unwrap();
    let end = CODE + code.len() as u32;
    mem.write(end, &jump(end, EXIT)).unwrap();
    let mut cpu = Cpu::new(0);
    cpu.write_special(sr::PS, 0x4_0020, 0);
    cpu.write_special(sr::VECBASE, VECTORS, 0);
    cpu.write_special(sr::CPENABLE, 9, 0);
    cpu.vector.q[0] = u128::MAX;
    cpu.f[3] = u32::MAX;
    cpu.set_reg(3, u32::MAX);
    cpu.set_reg(5, address);
    setup(&mut cpu);
    cpu.set_pc(CODE);
    cpu.run(&mut mem, &mut NoBus, 40);
    (cpu, mem)
}

/// Whether the watchpoint `index` was hit. Then nothing may have been stored.
fn hits(code: &[u8], address: u32, setup: impl FnOnce(&mut Cpu)) -> Option<u32> {
    let (cpu, mem) = run(code, address, setup);
    if cpu.pc() == EXIT {
        return None;
    }
    // the debug exception is the interrupt of level 6: vector 0x280, EPC6
    assert_eq!((cpu.pc(), cpu.special(sr::EPC1 + 5)), (VECTORS + 0x280, CODE));
    let mut bytes = [0; 256];
    mem.read(DATA, &mut bytes).unwrap();
    assert_eq!((bytes, cpu.reg(5)), ([0; 256], address));
    let why = cpu.special(sr::DEBUGCAUSE);
    assert_eq!(why & 0x3F, 1 << 2, "{why:#x}"); // DB
    Some(why >> 8)
}

fn watch(index: u8, address: u32, control: u32) -> impl Fn(&mut Cpu) {
    move |cpu| {
        cpu.write_special(sr::DBREAKA0 + index, address, 0);
        cpu.write_special(sr::DBREAKC0 + index, control, 0);
    }
}

/// Every kind of store, with the number of bytes. The last three round their address down.
fn stores() -> Vec<(&'static str, Vec<u8>, u32)> {
    vec![
        ("s8i", simple(2, 4), 1),
        ("s16i", simple(2, 5), 2),
        ("s32i", simple(2, 6), 4),
        ("ssi", simple(3, 4), 4),
        ("s32ri", simple(2, 15), 4),
        ("s32c1i", simple(2, 14), 4),
        ("ee.vst.128.ip", encode("ee.vst.128.ip", &[("as", 5), ("imm16", 1)]), 16),
    ]
}

#[test]
fn stores_at_the_watched_place_and_nowhere_else() {
    for (name, code, bytes) in stores() {
        // a word is watched
        let control = STORE | 0x3C;
        for address in WATCHED - 20..WATCHED + 24 {
            let first = match name {
                "s32ri" | "s32c1i" | "ee.vst.128.ip" => address & !(bytes - 1),
                _ => address,
            };
            let touches = first < WATCHED + 4 && first + bytes > WATCHED;
            let expected = touches.then_some(1);
            assert_eq!(hits(&code, address, watch(1, WATCHED, control)), expected, "{name} {address:#x}");
            // the same with a watchpoint for loads far away, for which every access is looked at beforehand
            let both = |cpu: &mut Cpu| {
                watch(1, WATCHED, control)(cpu);
                watch(0, DATA + 0x1000, LOAD | 0x3F)(cpu);
            };
            assert_eq!(hits(&code, address, both), expected, "{name} {address:#x} the slow way");
        }
    }
}

#[test]
fn two_watchpoints_and_what_lies_between() {
    let both = |cpu: &mut Cpu| {
        watch(0, WATCHED + 0x80, STORE | 0x30)(cpu);
        watch(1, WATCHED, STORE | 0x3F)(cpu);
    };
    let at = |address: u32| hits(&simple(2, 4), address, both);
    assert_eq!([at(WATCHED), at(WATCHED + 1), at(WATCHED + 0x40)], [Some(1), None, None]);
    assert_eq!([at(WATCHED + 0x7F), at(WATCHED + 0x80), at(WATCHED + 0x8F)], [None, Some(0), Some(0)]);
}

#[test]
fn loads_have_watchpoints_of_their_own() {
    let load = simple(2, 2); // l32i
    assert_eq!(hits(&load, WATCHED, watch(0, WATCHED, STORE | 0x3F)), None);
    assert_eq!(hits(&load, WATCHED, watch(0, WATCHED, LOAD | 0x3F)), Some(0));
    assert_eq!(hits(&simple(2, 6), WATCHED, watch(0, WATCHED, LOAD | 0x3F)), None);
}

#[test]
fn nothing_is_hit_when_switched_off_or_inside_the_handler() {
    let store = simple(2, 6);
    let off = |cpu: &mut Cpu| {
        watch(0, WATCHED, STORE | 0x3F)(cpu);
        cpu.write_special(sr::DBREAKC0, 0x3F, 0);
    };
    assert_eq!(hits(&store, WATCHED, off), None);
    // at level 6, that of debug exceptions
    let masked = |cpu: &mut Cpu| {
        watch(0, WATCHED, STORE | 0x3F)(cpu);
        cpu.write_special(sr::PS, 0x4_0026, 0);
    };
    let (cpu, mem) = run(&store, WATCHED, masked);
    assert_eq!((cpu.pc(), mem.read_u32(WATCHED)), (EXIT, Ok(u32::MAX)));
}

/// Two things once made the core six times slower without any test noticing: with a watchpoint for stores every load and store
/// was looked at one by one, and every call of `run` started with an empty table of decoded code.
#[test]
fn neither_a_stack_guard_nor_a_new_turn_makes_the_core_slow() {
    let (mut cpu, mut mem) = run(&simple(2, 6), WATCHED + 0x40, watch(0, WATCHED, STORE | 0x3F));
    assert_eq!(cpu.denied & need::MEMORY, 0);
    let decoded = cpu.decoded();
    assert!(decoded > 0);
    for _ in 0..3 {
        cpu.set_pc(CODE);
        cpu.run(&mut mem, &mut NoBus, cpu.cycles() + 40);
    }
    assert_eq!(cpu.decoded(), decoded);

    // the slow way is for watchpoints that need it
    let (cpu, _) = run(&simple(2, 6), WATCHED, watch(0, WATCHED + 0x40, LOAD | 0x3F));
    assert_ne!(cpu.denied & need::MEMORY, 0);
}

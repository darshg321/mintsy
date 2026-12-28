//! Replays vectors made with an independent implementation, QEMU by way of Unicorn. `CORTEXM_VECTORS=file`
//! replays another file instead. The generator is a development tool outside the crate, `.spike/cortexm`.
//!
//! A line is `seed count code [change ...]`: the seed gives the registers (`Random::start`), `code` runs for
//! `count` instructions, and the changes are what is different afterwards: `rN=` and `sN=` registers, `f=` APSR,
//! `p=` FPSCR, `mADDRESS=` bytes in memory. `fault` means that the instruction, the only one, faults and changes nothing.
//! `golden_v6m.txt` is the same from QEMU's Cortex-M0 (`.spike/rp2040/gen_m0.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::cpu::Cpu;
use crate::decode::decode_for;
use crate::exec::Flow;
use crate::op::Kind;
use crate::{Arch, Bus, BusError, Cycles, Memory, Region, V6m, V7em, Width};

const FLASH: u32 = 0x0800_0000;
const RAM: u32 = 0x2000_0000;
const SIZE: usize = 0x4000;
const CODE: u32 = FLASH + 0x2000;
const WINDOW: u32 = RAM + 0x1000;

struct NoBus;

impl Bus for NoBus {
    fn read(&mut self, _: &mut Memory, _: u32, _: Width, _: Cycles) -> Result<u32, BusError> {
        Err(BusError)
    }
    fn write(&mut self, _: &mut Memory, _: u32, _: Width, _: u32, _: Cycles) -> Result<(), BusError> {
        Err(BusError)
    }
    fn deadline(&self) -> Cycles {
        Cycles::MAX
    }
    fn tick(&mut self, _: &mut Memory, _: Cycles) {}
    fn irq_lines(&self) -> [u32; 3] {
        [0; 3]
    }
}

fn pattern(base: u32) -> Vec<u8> {
    let word = |index: u32| {
        let x = (index + base / 0x100_0000).wrapping_mul(0x9E37_79B1);
        let x = x ^ (x >> 15);
        // every fourth word can be loaded into PC
        (if index % 4 == 3 { (FLASH + (x & 0x3FFE)) | 1 } else { x }).to_le_bytes()
    };
    (0..SIZE as u32 / 4).flat_map(word).collect()
}

/// The generator's `Start`.
struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(0x915F_77F5).wrapping_add(0x6C07_8965);
        self.0 ^ (self.0 >> 15)
    }

    fn core(&mut self) -> u32 {
        let (kind, v) = (self.next() & 15, self.next());
        match kind {
            0..=4 => v,
            5 => v & 31,
            6 => [0, 1, 0x7FFF_FFFF, 0x8000_0000, u32::MAX, 0xFFFF, 0x8000, 0xFF][v as usize & 7],
            7..=11 => WINDOW + (v & 0xFC),
            12 => WINDOW + (v & 0xFF),
            13 => v & 0xFF,
            14 => (v & 0xFFFF) * 0x10001,
            _ => (v & 0xFFFF).wrapping_neg(),
        }
    }

    fn single(&mut self, previous: Option<u32>) -> u32 {
        let (kind, v) = (self.next() & 15, self.next());
        match (kind, previous) {
            (0, _) => v & 0x8000_0000,
            (1, _) => v & 0x807F_FFFF,
            (2, _) => v & 0x8000_0000 | 0x7F80_0000,
            (3, _) => v | 0x7F80_0000,
            (4..=10, _) => v & 0x807F_FFFF | ((120 + ((v >> 23) & 15)) << 23),
            (11, _) => v & 0x8000_0003 | 0x0080_0000,
            (12, Some(previous)) => previous,
            (13, _) => v & 0x807F_FFFF | ((150 + ((v >> 23) & 15)) << 23),
            _ => v,
        }
    }

    fn start<A: Arch>(mut self) -> Cpu<A> {
        let mut cpu: Cpu<A> = Cpu::new();
        for register in &mut cpu.r[..13] {
            *register = self.core();
        }
        cpu.r[13] = WINDOW + 0x80 + (self.next() & 0x1C);
        cpu.r[14] = self.next();
        cpu.write_special(0xC00, self.next() & 0xF80F_0000);
        let mut previous = None;
        for register in &mut cpu.s {
            *register = self.single(previous);
            previous = Some(*register);
        }
        let (mode, any) = (self.next(), 0xF7C0_009F);
        cpu.set_fpscr(match mode & 3 {
            0 => self.next() & any,
            1 => 0,
            _ => 0x10,
        });
        cpu.scs.cpacr = 0xF0_0000;
        cpu.fp_context = true;
        cpu.pc = CODE;
        cpu
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect()
}

/// Everything a vector can mention, by name.
fn state<A: Arch>(cpu: &Cpu<A>) -> BTreeMap<String, u32> {
    let core = (0..16).map(|index| (format!("r{index}"), cpu.reg(index)));
    let single = cpu.s.iter().enumerate().map(|(index, &value)| (format!("s{index}"), value));
    core.chain(single).chain([("f".to_owned(), cpu.apsr()), ("p".to_owned(), cpu.fpscr | cpu.fp_flags)]).collect()
}

/// Returns a description of what went wrong, empty if nothing did.
fn replay<A: Arch>(line: &str, mem: &mut Memory, flash: &[u8], ram: &[u8]) -> String {
    let mut fields = line.split(' ');
    let mut field = || fields.next().unwrap();
    let seed = u32::from_str_radix(field(), 16).unwrap();
    let count: u64 = field().parse().unwrap();
    let code = hex(field());
    let mut cpu = Random(seed).start::<A>();
    let mut expected = state(&cpu);
    expected.insert("r15".to_owned(), CODE + code.len() as u32);
    let mut expected_ram = ram.to_vec();
    let mut faults = false;
    for change in fields {
        if change == "fault" {
            faults = true;
            expected.insert("r15".to_owned(), CODE);
            continue;
        }
        let (name, value) = change.split_once('=').unwrap();
        if let Some(address) = name.strip_prefix('m') {
            let offset = (u32::from_str_radix(address, 16).unwrap() - RAM) as usize;
            let bytes = hex(value);
            expected_ram[offset..offset + bytes.len()].copy_from_slice(&bytes);
        } else {
            expected.insert(name.to_owned(), u32::from_str_radix(value, 16).unwrap());
        }
    }

    mem.write(CODE, &code).unwrap();
    let mut problem = String::new();
    while cpu.instructions < count {
        cpu.limit = cpu.cycles + 1;
        let flow = cpu.run_instructions::<_, false>(mem, &mut NoBus);
        if faults {
            if flow != Flow::Fault {
                write!(problem, " {flow:?} and no fault").unwrap();
            }
            break;
        }
        if flow != Flow::Next && cpu.instructions < count {
            write!(problem, " {flow:?} {:?}", cpu.fault).unwrap();
            break;
        }
        if flow == Flow::Fault {
            write!(problem, " {:?}", cpu.fault).unwrap();
        }
    }
    for (name, value) in state(&cpu) {
        if expected[&name] != value {
            write!(problem, " {name}={value:x} not {:x}", expected[&name]).unwrap();
        }
    }
    let mut actual_ram = vec![0; SIZE];
    mem.read(RAM, &mut actual_ram).unwrap();
    if actual_ram != expected_ram {
        let at = (0..SIZE).find(|&at| actual_ram[at] != expected_ram[at]).unwrap();
        write!(problem, " RAM+{at:x}={:x} not {:x}", actual_ram[at], expected_ram[at]).unwrap();
    }
    if actual_ram != ram {
        mem.write(RAM, ram).unwrap();
    }
    let offset = (CODE - FLASH) as usize;
    mem.write(CODE, &flash[offset..offset + code.len()]).unwrap();
    problem
}

/// Every instruction in `code`, as the kind it decodes to.
fn kinds<A: Arch>(code: &[u8]) -> Vec<Kind> {
    let half = |at: usize| Some(u16::from_le_bytes([*code.get(at)?, *code.get(at + 1)?]));
    let mut at = 0;
    let mut kinds = Vec::new();
    while let Some(first) = half(at) {
        let op = decode_for::<A>(first, half(at + 2));
        kinds.push(op.kind);
        at += op.len() as usize;
    }
    kinds
}

/// Returns the number of cases and the names of the instruction kinds they used.
fn replay_all<A: Arch>(text: &str) -> (usize, BTreeSet<String>) {
    let (flash, ram) = (pattern(FLASH), pattern(RAM));
    let mut mem = Memory::new(vec![
        Region { base: FLASH, data: flash.clone(), writable: false },
        Region { base: RAM, data: ram.clone(), writable: true },
    ]);
    let (mut cases, mut failures) = (0, 0);
    let mut used = BTreeSet::new();
    for line in text.lines() {
        cases += 1;
        let code = hex(line.split(' ').nth(2).unwrap());
        used.extend(kinds::<A>(&code).into_iter().map(|kind| format!("{kind:?}")));
        let problem = replay::<A>(line, &mut mem, &flash, &ram);
        if !problem.is_empty() {
            failures += 1;
            if failures <= 40 {
                println!("{line}\n   {problem}");
            }
        }
    }
    assert_eq!(failures, 0, "of {cases} cases");
    println!("{cases} cases, {} kinds of instruction", used.len());
    (cases, used)
}

/// Names of all kinds, read from the source because Rust cannot list an enum.
fn all_kinds() -> BTreeSet<String> {
    let source = include_str!("op.rs");
    let body = source.split_once("pub(crate) enum Kind {").unwrap().1.split_once("\n}").unwrap().0;
    let code = body.lines().filter(|line| !line.trim_start().starts_with("//"));
    code.flat_map(|line| line.split(',')).map(|name| name.trim().to_owned()).filter(|name| !name.is_empty()).collect()
}

#[test]
fn golden_vectors() {
    // Not in the vectors: control and system instructions, which `tests` covers, and faults.
    const ELSEWHERE: &[&str] =
        &["Undecoded", "Undefined", "NoCoprocessor", "Svc", "Bkpt", "Wfi", "Wfe", "Sev", "Cps", "Mrs", "Msr"];
    let (cases, used) = replay_all::<V7em>(include_str!("../testdata/golden.txt"));
    assert!(cases >= 10_000, "only {cases} vectors");
    let missing: Vec<_> =
        all_kinds().into_iter().filter(|kind| !used.contains(kind) && !ELSEWHERE.contains(&kind.as_str())).collect();
    assert!(missing.is_empty(), "no vector uses {missing:?}");
}

#[test]
fn vectors_from_a_file() {
    if let Ok(path) = std::env::var("CORTEXM_VECTORS") {
        let (cases, _) = replay_all::<V7em>(&std::fs::read_to_string(path).unwrap());
        assert!(cases > 0, "no vectors");
    }
    if let Ok(path) = std::env::var("CORTEXM_V6M_VECTORS") {
        let (cases, _) = replay_all::<V6m>(&std::fs::read_to_string(path).unwrap());
        assert!(cases > 0, "no vectors");
    }
}

#[test]
fn golden_vectors_of_the_small_core() {
    let (cases, used) = replay_all::<V6m>(include_str!("../testdata/golden_v6m.txt"));
    assert!(cases >= 5_000 && used.len() > 50, "only {cases} vectors, {} kinds", used.len());
}

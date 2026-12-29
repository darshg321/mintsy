//! Replays test vectors made with an independent implementation, Espressif's QEMU for the ESP32-S3.
//! `XTENSA_VECTORS=file cargo test -p xtensa vectors_from -- --nocapture` replays another file instead, and with `XTENSA_SHOW` one
//! can ask for more than the first 40 differences. The generator is a
//! development tool outside the crate, `.spike/xtensa/q/gen.py`.
//!
//! A line is `seed code [change ...]`: the seed gives the state (`Random::start`), the code runs, and the changes are what
//! is different afterwards. `rN` are physical registers, `fN`, `mN`, `qN` and `uN` the others with a number (`u` for user
//! registers), `wN` words in memory, and `vector` says which exception vector the code ended at, if any.

use std::collections::BTreeMap;
use std::fmt::Write;

use crate::cpu::Cpu;
use crate::{Access, Bus, BusError, Core, Cycles, Memory, Stop, Width, sr};

pub(crate) const VECTORS: u32 = 0x4037_8000;
pub(crate) const EXIT: u32 = 0x4037_8800;
pub(crate) const CODE: u32 = 0x4038_0000;
pub(crate) const DATA: u32 = 0x3FC9_4000;
/// Offsets of the vectors, in the order of their numbers in the test vectors, which start at 1.
const OFFSETS: [u32; 15] = [0, 0x40, 0x80, 0xC0, 0x100, 0x140, 0x180, 0x1C0, 0x200, 0x240, 0x280, 0x2C0, 0x300, 0x340, 0x3C0];

pub(crate) struct NoBus;

impl Bus for NoBus {
    fn read(&mut self, _: &mut Memory, _: usize, _: u32, _: Width, _: Cycles) -> Result<u32, BusError> {
        Err(BusError)
    }
    fn write(&mut self, _: &mut Memory, _: usize, _: u32, _: Width, _: u32, _: Cycles) -> Result<(), BusError> {
        Err(BusError)
    }
    fn deadline(&self, _: usize) -> Cycles {
        Cycles::MAX
    }
    fn tick(&mut self, _: &mut Memory, _: usize, _: Cycles) {}
    fn irq_lines(&self, _: usize) -> u32 {
        0
    }
}

fn pattern(index: u32) -> u32 {
    let x = (index + 7).wrapping_mul(0x9E37_79B1);
    x ^ (x >> 15)
}

/// The generator's `Random`.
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
            7..=11 => DATA + 64 + (v & 0x7C),
            12 => DATA + 64 + (v & 0x7F),
            13 => v & 0xFF,
            14 => (v & 0xFFFF).wrapping_mul(0x10001),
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

    fn start(mut self) -> Cpu {
        let mut cpu = Cpu::new(0);
        for register in &mut cpu.ar {
            *register = self.core();
        }
        let mut previous = None;
        for register in &mut cpu.f {
            *register = self.single(previous);
            previous = Some(*register);
        }
        let mut write = |number: u8, value: u32| cpu.write_special(number, value, 0);
        write(sr::SAR, self.next() & 63);
        write(sr::BR, self.next() & 0xFFFF);
        write(sr::ACCLO, self.next());
        write(sr::ACCHI, self.next() & 0xFF);
        for index in 0..4 {
            write(sr::M0 + index, self.next());
        }
        let k = self.next();
        write(sr::SCOMPARE1, if k & 1 != 0 { pattern(16 + (k >> 4) % 32) } else { k });
        let k = self.next();
        let fcr = [0, 0, 0, 0, (k >> 8) & 3, (k >> 8) & 0x7F, 0, 0][k as usize & 7];
        let fsr = if k & 8 != 0 { 0 } else { ((k >> 16) & 31) << 7 };
        let threadptr = self.next();
        let k = self.next();
        write(sr::WINDOWSTART, if (k >> 4) & 7 == 0 { (k >> 8) & 0xFFFF | 1 } else { 1 });
        write(sr::PS, 0x4_0020 | ((k & 3) << 16));
        write(sr::CPENABLE, 9);
        write(sr::VECBASE, VECTORS);
        cpu.threadptr = threadptr;
        cpu.set_fcr(fcr);
        cpu.set_fsr(fsr);
        for q in &mut cpu.vector.q {
            *q = (0..4).fold(0, |q, index| q | (u128::from(self.next()) << (32 * index)));
        }
        for number in 0..19 {
            let mask = [u32::MAX, 0xFF, 0, 15][match number {
                1 => 1,
                12 => 2,
                13 | 14 => 3,
                _ => 0,
            }];
            cpu.vector.write(number, self.next() & mask);
        }
        cpu.set_pc(CODE);
        cpu
    }
}

pub(crate) fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect()
}

/// Everything a line can mention, by name.
fn state(cpu: &Cpu, mem: &Memory) -> BTreeMap<String, u128> {
    let mut all = BTreeMap::new();
    let mut numbered = |name: &str, values: &[u32]| {
        for (index, value) in values.iter().enumerate() {
            all.insert(format!("{name}{index}"), u128::from(*value));
        }
    };
    numbered("r", &cpu.ar);
    numbered("f", &cpu.f);
    numbered("m", &cpu.m);
    // the generator does not look at GPIO_OUT; its vectors read it with RUR
    let user: Vec<u32> = (0..19).map(|number| if number == sr::GPIO_OUT { 0 } else { cpu.vector.read(number) }).collect();
    numbered("u", &user);
    for (index, q) in cpu.vector.q.iter().enumerate() {
        all.insert(format!("q{index}"), *q);
    }
    for index in 0..64 {
        all.insert(format!("w{:x}", index * 4), mem.read_u32(DATA + index * 4).unwrap().into());
    }
    let special = [
        sr::SAR,
        sr::BR,
        sr::ACCLO,
        sr::ACCHI,
        sr::LBEG,
        sr::LEND,
        sr::LCOUNT,
        sr::SCOMPARE1,
        sr::PS,
        sr::WINDOWSTART,
        sr::CPENABLE,
        sr::WINDOWBASE,
        sr::EPC1,
        sr::EXCCAUSE,
        sr::EXCVADDR,
        sr::EPC1 + 5,
        sr::EPS2 + 4,
        sr::DEPC,
        sr::DEBUGCAUSE,
    ];
    for number in special {
        all.insert(sr::name(number).unwrap().to_owned(), cpu.special(number).into());
    }
    all.insert("fcr".to_owned(), cpu.fcr.into());
    all.insert("fsr".to_owned(), cpu.fsr.into());
    all.insert("threadptr".to_owned(), cpu.threadptr.into());
    let vector = OFFSETS.iter().position(|offset| cpu.pc() == VECTORS + offset).map_or(0, |index| index + 1);
    all.insert("vector".to_owned(), vector as u128);
    all
}

/// `j` from one address to another.
pub(crate) fn jump(from: u32, to: u32) -> [u8; 3] {
    let [a, b, c, _] = ((to.wrapping_sub(from + 4) << 6) | 6).to_le_bytes();
    [a, b, c]
}

pub(crate) fn memory() -> Memory {
    let mut mem = Memory::new();
    let ram = mem.add_block(&vec![0; 0x2_0000]);
    mem.map(VECTORS, 0x2_0000, ram, 0, Access::CODE_WRITE).unwrap();
    mem.map(0x3FC8_8000, 0x2_0000, ram, 0, Access::READ_WRITE).unwrap();
    for at in OFFSETS.iter().map(|offset| VECTORS + offset).chain([EXIT]) {
        mem.write(at, &jump(at, at)).unwrap();
    }
    mem
}

/// Returns a description of what went wrong, empty if nothing did. `step` runs one instruction at a time.
fn replay(line: &str, mem: &mut Memory, step: bool) -> String {
    let mut fields = line.split(' ');
    let seed = u32::from_str_radix(fields.next().unwrap(), 16).unwrap();
    let mut code = hex(fields.next().unwrap());
    for index in 0..64 {
        mem.write_u32(DATA + index * 4, pattern(index)).unwrap();
    }
    code.extend(jump(CODE + code.len() as u32, EXIT));
    mem.write(CODE, &code).unwrap();
    let mut cpu = Random(seed).start();
    let mut expected = state(&cpu, mem);
    for change in fields {
        let (name, value) = change.split_once('=').unwrap();
        expected.insert(name.to_owned(), u128::from_str_radix(value, 16).unwrap()).unwrap();
    }

    let mut problem = String::new();
    loop {
        // the vectors and the exit are endless loops
        let until = if step { cpu.cycles() + 1 } else { 1000 };
        let stop = cpu.run(mem, &mut NoBus, until);
        if stop != Stop::Deadline {
            write!(problem, " {stop:?}").unwrap();
            break;
        }
        if !step || cpu.pc() < VECTORS + 0x1000 || cpu.cycles() >= 1000 {
            break;
        }
    }
    let actual = state(&cpu, mem);
    if actual["vector"] == 0 && cpu.pc() != EXIT && problem.is_empty() {
        write!(problem, " ends at {:#x}", cpu.pc()).unwrap();
    }
    for (name, value) in actual {
        if expected[&name] != value {
            write!(problem, " {name}={value:x} not {:x}", expected[&name]).unwrap();
        }
    }
    problem
}

/// Returns the number of lines.
fn replay_all(text: &str) -> usize {
    let mut mem = memory();
    let shown = std::env::var("XTENSA_SHOW").map_or(40, |count| count.parse().unwrap());
    let (mut cases, mut failures) = (0, 0);
    for line in text.lines() {
        cases += 1;
        for step in [false, true] {
            let problem = replay(line, &mut mem, step);
            if !problem.is_empty() {
                failures += 1;
                if failures <= shown {
                    let code = hex(line.split(' ').nth(1).unwrap());
                    println!("{line}\n   step {step}:{problem}\n   {}", listing(&code));
                }
                break;
            }
        }
    }
    assert_eq!(failures, 0, "of {cases} cases");
    cases
}

/// Names of the instructions in a piece of code.
fn listing(code: &[u8]) -> String {
    let mut at = 0;
    let mut text = Vec::new();
    while at < code.len() {
        let word = (0..4).fold(0, |word, index| word | u32::from(code.get(at + index).copied().unwrap_or(0)) << (8 * index));
        text.push(crate::disasm::disassemble(word, CODE + at as u32));
        at += crate::decode::length(word as u8) as usize;
    }
    text.join("; ")
}

#[test]
fn vectors_from_a_file() {
    if let Ok(path) = std::env::var("XTENSA_VECTORS") {
        let cases = replay_all(&std::fs::read_to_string(path).unwrap());
        println!("{cases} cases agree");
        assert!(cases > 0, "no vectors");
    }
}

#[test]
fn integer_vectors() {
    let cases = replay_all(include_str!("../testdata/integer.txt"));
    assert!(cases >= 2500, "only {cases} vectors");
}

/// Among the first 2520 lines that the generator made, two are missing: UTRUNC.S of a negative number, where QEMU overwrites
/// FSR instead of adding the invalid flag. The flags are sticky, and QEMU itself treats them so everywhere else.
#[test]
fn float_vectors() {
    let cases = replay_all(include_str!("../testdata/float.txt"));
    assert!(cases >= 2500, "only {cases} vectors");
}

/// Five of every instruction of the vector extension but GET_GPIO_IN, SLCXXP, SRCXXP, BITREV, LDXQ and STXQ, for which QEMU is no
/// reference. Those and everything else it does differently from the manual are in `vector_tests` and `fft_test`.
#[test]
fn vector_vectors() {
    let cases = replay_all(include_str!("../testdata/vector.txt"));
    assert!(cases >= 1100, "only {cases} vectors");
}

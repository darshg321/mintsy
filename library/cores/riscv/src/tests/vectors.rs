//! Single instructions and short pieces of code on random states, compared with what QEMU 9.2 made of them (`qemu-system-riscv32`,
//! run by `.spike/esp32c3/q/gen.py`; its output is data, no code of QEMU is here).
//!
//! `RISCV_VECTORS=file cargo test -p riscv vectors` compares with a larger file.

use super::{Device, RAM, machine};
use crate::{Config, Core, Cpu, Memory};

const CODE: u32 = 0x8001_0000;
const ENTRY: u32 = CODE + 0x800;
const DATA: u32 = 0x8002_0000;
const HANDLER: u32 = 0x8000_1000;
/// x0 to x31, 64 words of memory, mcause, mtval, mepc, mstatus.
const STATE: usize = 100;

struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(0x915F_77F5).wrapping_add(0x6C07_8965);
        self.0 ^ self.0 >> 15
    }
}

/// The same as in the generator.
fn start(seed: u32) -> [u32; STATE] {
    let mut random = Random(seed);
    let mut state = [0; STATE];
    for register in &mut state[1..32] {
        let (kind, value) = (random.next() & 15, random.next());
        *register = match kind {
            0..=3 => value,
            4 => value & 31,
            5 => [0, 1, 0x7FFF_FFFF, 0x8000_0000, u32::MAX, 0xFFFF, 0x8000, 0xFF][value as usize & 7],
            6..=9 => DATA + 64 + (value & 0x7C),
            10 => DATA + 64 + (value & 0x7F),
            11 => value & 0xFF,
            12 => (value & 0xFFFF).wrapping_mul(0x10001),
            13 => (value & 0xFFFF).wrapping_neg(),
            _ => ENTRY + 2 + (value & 0x7C),
        };
    }
    for word in &mut state[32..96] {
        *word = random.next();
    }
    state
}

fn prepare() -> (Cpu, Memory) {
    let (mut cpu, mut mem, _) = machine(Config::GENERIC, &[]);
    mem.write_u32(HANDLER, 0x0000_006F).unwrap(); // j .
    // the regions of the generator's harness
    cpu.mtvec = HANDLER;
    for (entry, address) in [(1, CODE >> 2 | 0x1FF), (2, DATA >> 2 | 0x1F), (3, RAM >> 2), (4, CODE >> 2), (5, u32::MAX)] {
        cpu.pmp.set_address(entry, address);
    }
    cpu.pmp.set_config(0, 0x009B_9F00);
    cpu.pmp.set_config(1, 0x0000_988F);
    (cpu, mem)
}

fn check(text: &str) -> usize {
    let (fresh, mut mem) = prepare();
    let (mut checked, mut wrong) = (0, Vec::new());
    for line in text.lines() {
        let mut fields = line.split(' ');
        let seed = u32::from_str_radix(fields.next().unwrap(), 16).unwrap();
        let code: Vec<u8> =
            fields.next().unwrap().split('.').flat_map(|half| u16::from_str_radix(half, 16).unwrap().to_le_bytes()).collect();
        let before = start(seed);
        let mut expected = before;
        for change in fields {
            let (index, value) = change.split_once(':').unwrap();
            expected[index.parse::<usize>().unwrap()] = u32::from_str_radix(value, 16).unwrap();
        }
        mem.write(CODE, &[0x02, 0x90].repeat(0x800)).unwrap(); // c.ebreak
        mem.write(ENTRY, &code).unwrap();
        for (address, word) in (DATA..).step_by(4).zip(&before[32..96]) {
            mem.write_u32(address, *word).unwrap();
        }
        let mut cpu = fresh.clone();
        cpu.x[..32].copy_from_slice(&before[..32]);
        cpu.set_pc(ENTRY);
        cpu.run(&mut mem, &mut Device::default(), 2000);
        assert_eq!(cpu.pc(), HANDLER, "{line}");
        let mut after = [0; STATE];
        after[..32].copy_from_slice(&cpu.x[..32]);
        for (address, word) in (DATA..).step_by(4).zip(&mut after[32..96]) {
            *word = mem.read_u32(address).unwrap();
        }
        after[96..].copy_from_slice(&[cpu.mcause, cpu.mtval, cpu.mepc, cpu.mstatus]);
        checked += 1;
        if after != expected {
            let differences: Vec<_> = (0..STATE)
                .filter(|&n| after[n] != expected[n])
                .map(|n| format!("{n}: {:x} instead of {:x}", after[n], expected[n]))
                .collect();
            wrong.push(format!("{line}\n    {}", differences.join(", ")));
        }
    }
    assert!(wrong.is_empty(), "{} of {checked}:\n{}", wrong.len(), wrong[..wrong.len().min(20)].join("\n"));
    checked
}

#[test]
fn vectors_from_qemu() {
    assert!(check(include_str!("../../testdata/vectors.txt")) > 1000);
    if let Ok(path) = std::env::var("RISCV_VECTORS") {
        println!("{} vectors from {path}", check(&std::fs::read_to_string(&path).unwrap()));
    }
}

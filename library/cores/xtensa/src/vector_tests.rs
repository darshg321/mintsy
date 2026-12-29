//! What the comparison with QEMU (`replay`) does not reach: failing accesses, the GPIO port, and what Espressif's QEMU does
//! differently from the manual, which was followed (TRM version 1.8, chapter 1). QEMU
//! - ignores the coprocessor bit, and crashes on SLCXXP and SRCXXP;
//! - lets VADDS, VSUBS and the signed VMULAS.QACC saturate at -(2^n - 1) instead of -2^n;
//! - lets shift amounts of 32 and more wrap around, though SAR and `ay` count with six bits;
//! - does not saturate SRS.ACCX, and takes ACCX for a positive number after WUR and EE.LD.ACCX;
//! - takes parts of QACC with the top bit set for negative numbers also when it multiplies unsigned ones;
//! - multiplies with more bits of `ax` than VRELU.S8 and S16 have, and shifts logically in FFT.VST.R32;
//! - uses an address that is 4 too low in LDXQ and STXQ, and reverses nothing in BITREV (see `fft_test`);
//! - writes one result before it has read all operands where the same register is both. Table 1.7-2 says that
//!   operands are read in stage 1, before any result is written.

use crate::cpu::cause;
use crate::pie::{encode, transfer};
use crate::pie_table::TABLE;
use crate::replay::{CODE, DATA, EXIT, NoBus, VECTORS, jump, memory};
use crate::{Bus, BusError, Core, Cpu, Cycles, Memory, Width, sr};

/// Room for a load or store at every place a test uses.
const ADDRESS: u32 = DATA + 64;

fn machine(code: &[u8]) -> (Cpu, Memory) {
    let mut mem = memory();
    mem.write(CODE, code).unwrap();
    mem.write(CODE + code.len() as u32, &jump(CODE + code.len() as u32, EXIT)).unwrap();
    let mut cpu = Cpu::new(0);
    cpu.write_special(sr::PS, 0x4_0020, 0);
    cpu.write_special(sr::VECBASE, VECTORS, 0);
    cpu.write_special(sr::CPENABLE, 9, 0);
    for (index, q) in cpu.vector.q.iter_mut().enumerate() {
        *q = (index as u128 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835);
    }
    cpu.set_pc(CODE);
    (cpu, mem)
}

fn state(cpu: &Cpu) -> ([u128; 8], [u32; 19], [u32; 64], [u32; 16]) {
    (cpu.vector.q, cpu.vector.user, cpu.ar, cpu.f)
}

#[test]
fn without_the_coprocessor_nothing_happens() {
    for row in TABLE {
        let code = encode(row.name, &[("as", 5)]);
        let (mut cpu, mut mem) = machine(&code);
        cpu.set_reg(5, ADDRESS);
        cpu.vector.q[0] = 0; // the index of LDXQ and STXQ
        cpu.write_special(sr::CPENABLE, 1, 0);
        let before = state(&cpu);
        cpu.run(&mut mem, &mut NoBus, 30);
        // the vector extension is coprocessor 3 (XCHAL_CP3_NAME "cop_ai"): cause 32 + 3, and the user exception vector
        assert_eq!(cpu.special(sr::EXCCAUSE), cause::COPROCESSOR_DISABLED + 3, "{}", row.name);
        assert_eq!((cpu.pc(), cpu.special(sr::EPC1)), (VECTORS + 0x340, CODE), "{}", row.name);
        assert!(state(&cpu) == before, "{}", row.name);

        // the handler switches it on and returns, as FreeRTOS does
        cpu.write_special(sr::CPENABLE, 9, 0);
        cpu.write_special(sr::PS, 0x4_0020, 0);
        cpu.set_pc(CODE);
        cpu.run(&mut mem, &mut NoBus, cpu.cycles() + 30);
        assert_eq!(cpu.pc(), EXIT, "{}", row.name);
    }
}

#[test]
fn a_failing_access_changes_nothing() {
    let mut transfers = 0;
    for row in TABLE {
        let code = encode(row.name, &[("as", 5), ("ad", 6)]);
        let (mut cpu, mut mem) = machine(&code);
        cpu.set_reg(5, 0x1000_0000);
        cpu.set_reg(6, 4);
        cpu.vector.q[0] = 0; // the index of LDXQ and STXQ
        let before = state(&cpu);
        let word = code.iter().rev().fold(0, |word, byte| word << 8 | u32::from(*byte));
        let moves = transfer(crate::pie::decode(word, code.len() as u32).unwrap()).is_some();
        cpu.run(&mut mem, &mut NoBus, 30);
        assert_eq!(cpu.last_exception().map(|exception| exception.address), moves.then_some(0x1000_0000), "{}", row.name);
        if moves {
            transfers += 1;
            assert!(state(&cpu) == before, "{}", row.name);
        }
    }
    assert!(transfers > 130, "{transfers}");
}

#[test]
fn shifting_by_a_register_is_shifting_by_an_immediate() {
    for (by_register, immediate) in [("ee.slcxxp.2q", "ee.slci.2q"), ("ee.srcxxp.2q", "ee.srci.2q")] {
        for amount in 0..16 {
            let run = |name: &str, operands: &[(&str, u32)]| {
                let (mut cpu, mut mem) = machine(&encode(name, operands));
                cpu.set_reg(5, 0xFFFF_FF10 + amount); // only the low four bits count
                cpu.set_reg(6, 0x123);
                cpu.run(&mut mem, &mut NoBus, 30);
                assert_eq!(cpu.pc(), EXIT);
                (cpu.vector.q, cpu.reg(5))
            };
            let (shifted, next) = run(by_register, &[("qs0", 2), ("qs1", 3), ("as", 5), ("ad", 6)]);
            assert_eq!(shifted, run(immediate, &[("qs0", 2), ("qs1", 3), ("sar16", amount)]).0, "{by_register} {amount}");
            assert_eq!(next, 0x33 + amount);
        }
    }
}

/// Eight inputs, and a record of what the outputs became.
struct Port(u8, Vec<u8>);

impl Bus for Port {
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
    fn gpio_in(&mut self, _: usize, _: Cycles) -> u8 {
        self.0
    }
    fn gpio_out(&mut self, _: usize, value: u8, _: Cycles) {
        self.1.push(value);
    }
}

#[test]
fn the_gpio_port() {
    let code = [
        encode("ee.set_bit_gpio_out", &[("imm256", 0b1100_0101)]),
        encode("ee.clr_bit_gpio_out", &[("imm256", 0b0100_0001)]),
        encode("ee.wr_mask_gpio_out", &[("as", 5), ("ax", 6)]),
        encode("ee.get_gpio_in", &[("au", 7)]),
    ]
    .concat();
    let (mut cpu, mut mem) = machine(&code);
    cpu.set_reg(5, 0xFF0A);
    cpu.set_reg(6, 0xFF0F);
    let mut port = Port(0xA7, Vec::new());
    cpu.run(&mut mem, &mut port, 30);
    assert_eq!((port.1.as_slice(), cpu.reg(7)), (&[0b1100_0101, 0b1000_0100, 0b1000_1010][..], 0xA7));
}

/// Run one instruction with some registers set, and return the core.
fn one(name: &str, operands: &[(&str, u32)], prepare: impl FnOnce(&mut Cpu)) -> Cpu {
    let (mut cpu, mut mem) = machine(&encode(name, operands));
    prepare(&mut cpu);
    cpu.run(&mut mem, &mut NoBus, 30);
    assert_eq!(cpu.pc(), EXIT, "{name}");
    cpu
}

const XY: [(&str, u32); 4] = [("qx", 1), ("qy", 2), ("qa", 3), ("qz", 3)];

#[test]
fn saturation_reaches_the_lowest_number() {
    let sum = |name: &str, x: u128, y: u128| one(name, &XY, |cpu| cpu.vector.q[1..3].copy_from_slice(&[x, y])).vector.q[3];
    assert_eq!(sum("ee.vadds.s8", 0x80_9C_7F_01, 0xFF_9C_01_FF), 0x80_80_7F_00);
    assert_eq!(sum("ee.vadds.s16", 0x8000_7FFF, 0x8000_0001), 0x8000_7FFF);
    assert_eq!(sum("ee.vsubs.s32", 0x8000_0000_0000_0005, 0x0000_0001_0000_0007), 0x8000_0000_FFFF_FFFE);

    // QACC: the parts have 20 bits for bytes and 40 bits for halves
    let qacc = |name: &str, x: u128, y: u128, low: [u32; 2]| {
        let cpu = one(name, &XY, |cpu| {
            cpu.vector.q[1..3].copy_from_slice(&[x, y]);
            cpu.vector.user[7..9].copy_from_slice(&low);
        });
        (cpu.vector.user[7], cpu.vector.user[8])
    };
    // -524288 + -128 * 127, and 524287 + 1
    assert_eq!(qacc("ee.vmulas.s8.qacc", 0x01_80, 0x01_7F, [0xFFF8_0000, 0x7F]), (0xFFF8_0000, 0x7F));
    assert_eq!(qacc("ee.vmulas.s16.qacc", 0x8000, 0x7FFF, [5, 0x80]), (0, 0x80));
    // unsigned: 0x80000 + 0xFF * 0xFF stays, and 2^40 - 2 + 3 does not fit
    assert_eq!(qacc("ee.vmulas.u8.qacc", 0xFF, 0xFF, [0x8_0000, 0]), (0x8_FE01, 0));
    assert_eq!(qacc("ee.vmulas.u8.qacc", 0xFF, 0xFF, [0xF_FFF0, 0]), (0xF_FFFF, 0));
    assert_eq!(qacc("ee.vmulas.u16.qacc", 3, 1, [0xFFFF_FFFE, 0xFF]), (0xFFFF_FFFF, 0xFF));
}

#[test]
fn accx_is_a_signed_number_of_40_bits() {
    let accx = |name: &str, value: [u32; 2], x: u128, y: u128| {
        let cpu = one(name, &XY, |cpu| {
            cpu.vector.q[1..3].copy_from_slice(&[x, y]);
            cpu.vector.user[..2].copy_from_slice(&value);
        });
        (cpu.vector.user[0], cpu.vector.user[1])
    };
    assert_eq!(accx("ee.vmulas.s8.accx", [0xFFFF_FFFE, 0xFF], 1, 1), (0xFFFF_FFFF, 0xFF));
    assert_eq!(accx("ee.vmulas.s16.accx", [1, 0x80], 0x8000, 0x7FFF), (0, 0x80));
    assert_eq!(accx("ee.vmulas.s16.accx", [0xFFFF_FFFF, 0x7F], 1, 1), (0xFFFF_FFFF, 0x7F));
    assert_eq!(accx("ee.vmulas.u16.accx", [0xFFFF_FFFF, 0xFF], 1, 1), (0xFFFF_FFFF, 0xFF));

    let shifted = |value: [u32; 2], amount: u32| {
        let cpu = one("ee.srs.accx", &[("as", 5), ("au", 7)], |cpu| {
            cpu.vector.user[..2].copy_from_slice(&value);
            cpu.set_reg(5, amount);
        });
        (cpu.reg(7), cpu.vector.user[0], cpu.vector.user[1])
    };
    assert_eq!(shifted([0xFFFF_FF00, 0xFF], 4), (0xFFFF_FFF0, 0xFFFF_FFF0, 0xFF));
    assert_eq!(shifted([0, 0x40], 2), (0x7FFF_FFFF, 0, 0x10));
    assert_eq!(shifted([0, 0x80], 1), (0x8000_0000, 0, 0xC0));
    assert_eq!(shifted([0, 0x80], 40), (0xFFFF_FFFF, 0xFFFF_FFFF, 0xFF));
}

#[test]
fn shifts_count_with_six_bits() {
    let product = |name: &str, sar: u32| {
        let run = |cpu: &mut Cpu| {
            cpu.vector.q[1..3].copy_from_slice(&[0xFFFE_0003, 0x4000_4000]);
            cpu.write_special(sr::SAR, sar, 0);
        };
        one(name, &XY, run).vector.q[3]
    };
    assert_eq!((product("ee.vmul.s16", 14), product("ee.vmul.s16", 46)), (0xFFFE_0003, 0xFFFF_0000));
    assert_eq!((product("ee.vmul.u16", 14), product("ee.vmul.u16", 46)), (0xFFFE_0003 & 0x3_FFFF_FFFF, 0));
    let words = |name: &str, sar: u32| {
        let run = |cpu: &mut Cpu| {
            cpu.vector.q[1] = 0x8000_0001;
            cpu.write_special(sr::SAR, sar, 0);
        };
        one(name, &[("qs", 1), ("qa", 3)], run).vector.q[3]
    };
    assert_eq!((words("ee.vsl.32", 4), words("ee.vsl.32", 36)), (0x10, 0));
    assert_eq!((words("ee.vsr.32", 4), words("ee.vsr.32", 36)), (0xF800_0000, 0xFFFF_FFFF));
}

#[test]
fn relu_multiplies_with_the_low_bits() {
    let relu = |name: &str, factor: u32, shift: u32| {
        let run = |cpu: &mut Cpu| {
            cpu.vector.q[1] = 0xFFF8_0010;
            cpu.set_reg(5, factor);
            cpu.set_reg(6, shift);
        };
        one(name, &[("qs", 1), ("ax", 5), ("ay", 6)], run).vector.q[1]
    };
    assert_eq!(relu("ee.vrelu.s16", 0x1234_0003, 1), 0xFFF4_0010);
    // bytes: ff is -1, f8 is -8
    assert_eq!(relu("ee.vrelu.s8", 0x1234_5604, 2), 0xFFF8_0010);
}

#[test]
fn operands_are_read_before_results_are_written() {
    let (a, b) = (0x0011_2233_4455_6677_8899_AABB_CCDD_EEFF_u128, 0x1010_2020_3030_4040_5050_6060_7070_8080_u128);
    let mut pattern = [0; 16];
    for (index, byte) in pattern.iter_mut().enumerate() {
        *byte = index as u8 * 3;
    }
    let run = |name: &str, operands: &[(&str, u32)]| {
        let (mut cpu, mut mem) = machine(&encode(name, operands));
        cpu.vector.q[1..3].copy_from_slice(&[a, b]);
        cpu.vector.user[13] = 3;
        cpu.set_reg(5, ADDRESS);
        mem.write(ADDRESS, &pattern).unwrap();
        cpu.run(&mut mem, &mut NoBus, 30);
        assert_eq!(cpu.pc(), EXIT, "{name}");
        let mut stored = [0; 16];
        mem.read(ADDRESS, &mut stored).unwrap();
        (cpu.vector.q, u128::from_le_bytes(stored))
    };
    let shifted = b << 104 | a >> 24;
    // qu and qs1 are the same: the old one is shifted in
    let (q, _) = run("ee.vmulas.s16.accx.ld.ip.qup", &[("qu", 2), ("as", 5), ("qx", 3), ("qy", 4), ("qs0", 1), ("qs1", 2)]);
    assert_eq!((q[1], q[2]), (shifted, u128::from_le_bytes(pattern)));
    let (q, _) = run("ee.src.q.qup", &[("qa", 2), ("qs0", 1), ("qs1", 2)]);
    assert_eq!((q[1], q[2]), (b, shifted));
    // the sum is stored, the difference replaces one of the operands
    let (q, stored) = run("ee.fft.r2bf.s16.st.incp", &[("qa0", 1), ("qx", 1), ("qy", 1), ("as", 5), ("sar4", 1)]);
    assert_eq!((q[1], stored), (0, a));
    // (1 + 2i)^2, in place
    let (mut cpu, mut mem) = machine(&encode("ee.cmul.s16", &[("qz", 1), ("qx", 1), ("qy", 1), ("sel4", 0)]));
    cpu.vector.q[1] = 0x0002_0001;
    cpu.run(&mut mem, &mut NoBus, 30);
    assert_eq!(cpu.vector.q[1], 0x0004_FFFD);
}

#[test]
fn halving_before_a_store_keeps_the_sign() {
    let (mut cpu, mut mem) = machine(&encode("ee.fft.vst.r32.decp", &[("qv", 1), ("as", 5), ("sar2", 1)]));
    cpu.vector.q[1] = 0x0008_0006_8000_FFFE;
    cpu.set_reg(5, ADDRESS);
    cpu.run(&mut mem, &mut NoBus, 30);
    assert_eq!((mem.read_u32(ADDRESS + 12), mem.read_u32(ADDRESS + 8)), (Ok(0xC000_FFFF), Ok(0x0004_0003)));
    assert_eq!(cpu.reg(5), ADDRESS - 16);
}

//! 16-bit Thumb instructions, and the entry point for all decoding.
//!
//! References are to the ARMv7-M Architecture Reference Manual (DDI 0403E), chapter A5.
//!
//! PC-relative operands are stored relative to the instruction, never as addresses, because the same flash is
//! visible at two addresses.

#![allow(clippy::enum_glob_use)] // a decoder is a table of kinds

use crate::Arch;
use crate::decode32;
use crate::op::{FLAG0, FLAG1, Kind, Op};

/// `second` is `None` at the very end of a region.
pub(crate) fn decode(first: u16, second: Option<u16>) -> Op {
    let raw = (u32::from(first) << 16) | u32::from(second.unwrap_or(0));
    let mut op = decode_raw(raw);
    if op.len() == 4 && second.is_none() {
        op.kind = Kind::Undefined;
        return op;
    }
    if may_misalign_sp(op) {
        op = Op { kind: Kind::WriteSp, imm: raw, ..op };
    }
    op
}

/// `decode` for one architecture.
pub(crate) fn decode_for<A: Arch>(first: u16, second: Option<u16>) -> Op {
    if !A::V6M {
        let op = decode(first, second);
        return if A::DSP || !needs_dsp(op.kind) { op } else { Op { a: op.a, ..Op::UNDEFINED } };
    }
    let raw = (u32::from(first) << 16) | u32::from(second.unwrap_or(0));
    if !in_v6m(raw) {
        return Op { a: decode_raw(raw).a, ..Op::UNDEFINED };
    }
    let mut op = decode(first, second);
    if op.kind == Kind::Nop && op.len() == 4 {
        op.imm = 2; // barriers take three cycles
    }
    op
}

/// Instructions that only the DSP extension has (DDI 0403E, A5.3 marks them v7E-M).
const fn needs_dsp(kind: Kind) -> bool {
    matches!(kind, Kind::Dsp | Kind::Pkhbt | Kind::Pkhtb | Kind::Sxtab | Kind::Sxtah | Kind::Uxtab | Kind::Uxtah)
}

/// Whether ARMv6-M has this encoding (DDI 0419E, A5). Its CPU treats the ones that ARMv7-M added as undefined.
const fn in_v6m(raw: u32) -> bool {
    let first = raw >> 16;
    match first >> 11 {
        // BL; MSR; MRS, DSB, DMB, ISB
        0b11110 => {
            raw & 0xD000 == 0xD000
                || first & 0xFFF0 == 0xF380
                || first == 0xF3BF && matches!((raw >> 4) & 0xF, 4..=6)
                || first == 0xF3EF
        }
        0b11101 | 0b11111 => false,
        0b10110 | 0b10111 => {
            !matches!((first >> 8) & 15, 1 | 3 | 9 | 11) // CBZ, CBNZ
            && !(first >> 8 == 0xBF && first & 15 != 0) // IT
            && !(first >> 5 == 0xB66 >> 1 && first & 0xF != 2)
        } // CPS takes only PRIMASK
        _ => true,
    }
}

/// First halfword in the top half, whatever the length.
pub(crate) fn decode_raw(raw: u32) -> Op {
    let (mut op, len) = if raw >> 27 > 0b11100 { (decode32::decode(raw), 4) } else { (decode16(raw >> 16), 2) };
    op.a |= len << 5;
    op
}

/// SP bits 0 and 1 always read as zero (B1.4.1). Only a few instructions may write SP, and the common ones
/// (`sub sp, #16`) cannot misalign it.
fn may_misalign_sp(op: Op) -> bool {
    use Kind::*;
    let (to_sp, from_sp) = (op.a & 31 == 13, op.b & 31 == 13);
    match op.kind {
        AddI | AddsI | SubI | SubsI => to_sp && !(from_sp && op.imm % 4 == 0),
        AddR | AddsR | AddX | AddsX | SubR | SubsR | SubX | SubsX | MovR | MovsR | LdrI | LdrR | LdrL => to_sp,
        LdrPre | LdrPost => to_sp || from_sp && op.imm % 4 != 0,
        LdrbPre | LdrbPost | LdrhPre | LdrhPost | LdrsbPre | LdrsbPost | LdrshPre | LdrshPost | StrPre | StrPost | StrbPre
        | StrbPost | StrhPre | StrhPost => from_sp && op.imm % 4 != 0,
        _ => false,
    }
}

/// Offset of a branch target from the instruction itself; PC reads as the instruction plus 4.
fn branch_offset(imm: u32, bits: u32) -> u32 {
    (((imm << (32 - bits)) as i32 >> (32 - bits)) + 4) as u32
}

fn decode16(i: u32) -> Op {
    use Kind::*;
    let low = |shift: u32| ((i >> shift) & 7) as u8;
    let (r0, r3, r6, r8) = (low(0), low(3), low(6), low(8));
    let imm5 = (i >> 6) & 31;
    let imm8 = i & 0xFF;
    match i >> 11 {
        0b00000 if imm5 == 0 => Op::new(MovsR, r0, 0, r3, 0),
        0b00000 => Op::new(LslsI, r0, 0, r3, imm5),
        0b00001 => Op::new(LsrsI, r0, 0, r3, if imm5 == 0 { 32 } else { imm5 }),
        0b00010 => Op::new(AsrsI, r0, 0, r3, if imm5 == 0 { 32 } else { imm5 }),
        0b00011 => match (i >> 9) & 3 {
            0 => Op::new(AddsR, r0, r3, r6, 0),
            1 => Op::new(SubsR, r0, r3, r6, 0),
            2 => Op::new(AddsI, r0, r3, 0, r6.into()),
            _ => Op::new(SubsI, r0, r3, 0, r6.into()),
        },
        0b00100 => Op::new(MovsI, r8, 0, 0, imm8),
        0b00101 => Op::new(CmpI, 0, r8, 0, imm8),
        0b00110 => Op::new(AddsI, r8, r8, 0, imm8),
        0b00111 => Op::new(SubsI, r8, r8, 0, imm8),
        0b01000 if i & 0x400 == 0 => data_processing((i >> 6) & 15, r0, r3),
        0b01000 => special_data(i),
        0b01001 => Op::new(LdrL, r8, 0, 0, 4 + imm8 * 4),
        0b01010 | 0b01011 => {
            let kind = [StrR, StrhR, StrbR, LdrsbR, LdrR, LdrhR, LdrbR, LdrshR][((i >> 9) & 7) as usize];
            Op::new(kind, r0, r3, r6, 0)
        }
        0b01100 => Op::new(StrI, r0, r3, 0, imm5 * 4),
        0b01101 => Op::new(LdrI, r0, r3, 0, imm5 * 4),
        0b01110 => Op::new(StrbI, r0, r3, 0, imm5),
        0b01111 => Op::new(LdrbI, r0, r3, 0, imm5),
        0b10000 => Op::new(StrhI, r0, r3, 0, imm5 * 2),
        0b10001 => Op::new(LdrhI, r0, r3, 0, imm5 * 2),
        0b10010 => Op::new(StrI, r8, 13, 0, imm8 * 4),
        0b10011 => Op::new(LdrI, r8, 13, 0, imm8 * 4),
        0b10100 => Op::new(Adr, r8, 0, 0, 4 + imm8 * 4),
        0b10101 => Op::new(AddI, r8, 13, 0, imm8 * 4),
        0b10110 | 0b10111 => miscellaneous(i),
        0b11000 => Op::new(Stm, 0, r8 | FLAG0, 0, imm8),
        0b11001 => {
            // Write-back only when the base is not itself loaded.
            let write_back = if (imm8 >> r8) & 1 == 0 { FLAG0 } else { 0 };
            Op::new(Ldm, 0, r8 | write_back, 0, imm8)
        }
        0b11010 | 0b11011 => match (i >> 8) & 15 {
            14 => Op::UNDEFINED,
            15 => Op::new(Svc, 0, 0, 0, imm8),
            condition => Op::new(branch_if(condition), 0, 0, 0, branch_offset(imm8 << 1, 9)),
        },
        _ => Op::new(B, 0, 0, 0, branch_offset(i << 1, 12)),
    }
}

/// Condition 0..=13.
pub(crate) fn branch_if(condition: u32) -> Kind {
    use Kind::*;
    [Beq, Bne, Bcs, Bcc, Bmi, Bpl, Bvs, Bvc, Bhi, Bls, Bge, Blt, Bgt, Ble].get(condition as usize).copied().unwrap_or(Undefined)
}

fn data_processing(opcode: u32, dn: u8, m: u8) -> Op {
    use Kind::*;
    match opcode {
        0 => Op::new(AndsR, dn, dn, m, 0),
        1 => Op::new(EorsR, dn, dn, m, 0),
        2 => Op::new(LslsR, dn, dn, m, 0),
        3 => Op::new(LsrsR, dn, dn, m, 0),
        4 => Op::new(AsrsR, dn, dn, m, 0),
        5 => Op::new(AdcsR, dn, dn, m, 0),
        6 => Op::new(SbcsR, dn, dn, m, 0),
        7 => Op::new(RorsR, dn, dn, m, 0),
        8 => Op::new(TstR, 0, dn, m, 0),
        9 => Op::new(RsbsI, dn, m, 0, 0),
        10 => Op::new(CmpR, 0, dn, m, 0),
        11 => Op::new(CmnR, 0, dn, m, 0),
        12 => Op::new(OrrsR, dn, dn, m, 0),
        13 => Op::new(Muls, dn, dn, m, 0),
        14 => Op::new(BicsR, dn, dn, m, 0),
        _ => Op::new(MvnsR, dn, 0, m, 0),
    }
}

fn special_data(i: u32) -> Op {
    use Kind::*;
    let dn = (i & 7 | (i >> 4) & 8) as u8;
    let m = ((i >> 3) & 15) as u8;
    match (i >> 8) & 3 {
        0 if dn == 15 => Op::new(AddPc, 0, 0, m, 0),
        0 if m == 15 => Op::new(ReadPc, dn, FLAG0, 0, 4),
        0 => Op::new(AddR, dn, dn, m, 0),
        1 => Op::new(CmpR, 0, dn, m, 0),
        2 if dn == 15 => Op::new(MovPc, 0, 0, m, 0),
        2 if m == 15 => Op::new(ReadPc, dn, 0, 0, 4),
        2 => Op::new(MovR, dn, 0, m, 0),
        _ if i & 0x80 == 0 => Op::new(Bx, 0, 0, m, 0),
        _ => Op::new(Blx, 0, 0, m, 0),
    }
}

fn miscellaneous(i: u32) -> Op {
    use Kind::*;
    let (r0, r3) = ((i & 7) as u8, ((i >> 3) & 7) as u8);
    let imm8 = i & 0xFF;
    match (i >> 8) & 15 {
        0b0000 if i & 0x80 == 0 => Op::new(AddI, 13, 13, 0, (i & 0x7F) * 4),
        0b0000 => Op::new(SubI, 13, 13, 0, (i & 0x7F) * 4),
        0b0001 | 0b0011 | 0b1001 | 0b1011 => {
            let offset = (((i >> 9) & 1) << 6) | (((i >> 3) & 31) << 1);
            Op::new(if i & 0x800 == 0 { Cbz } else { Cbnz }, 0, r0, 0, 4 + offset)
        }
        0b0010 => Op::new([Sxth, Sxtb, Uxth, Uxtb][((i >> 6) & 3) as usize], r0, 0, r3, 0),
        0b0100 => Op::new(Push, 0, 0, 0, imm8),
        0b0101 => Op::new(Push, 0, 0, 0, imm8 | (1 << 14)),
        0b0110 if i & 0xE8 == 0x60 => {
            let disable = if i & 0x10 == 0 { 0 } else { FLAG0 };
            let primask = if i & 2 == 0 { 0 } else { FLAG1 };
            Op::new(Cps, 0, disable | primask, if i & 1 == 0 { 0 } else { FLAG0 }, 0)
        }
        0b1010 => match (i >> 6) & 3 {
            0 => Op::new(Rev, r0, 0, r3, 0),
            1 => Op::new(Rev16, r0, 0, r3, 0),
            3 => Op::new(Revsh, r0, 0, r3, 0),
            _ => Op::UNDEFINED,
        },
        0b1100 => Op::new(Pop, 0, 0, 0, imm8),
        0b1101 => Op::new(PopPc, 0, 0, 0, imm8 | (1 << 15)),
        0b1110 => Op::new(Bkpt, 0, 0, 0, imm8),
        0b1111 if i & 15 != 0 => Op::new(It, 0, 0, 0, imm8),
        0b1111 => hint((i >> 4) & 15),
        _ => Op::UNDEFINED,
    }
}

pub(crate) fn hint(number: u32) -> Op {
    let kind = match number {
        2 => Kind::Wfe,
        3 => Kind::Wfi,
        4 => Kind::Sev,
        _ => Kind::Nop,
    };
    Op::new(kind, 0, 0, 0, 0)
}

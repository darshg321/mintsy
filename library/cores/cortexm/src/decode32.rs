//! 32-bit Thumb instructions other than the FPU. DDI 0403E, A5.3.
#![allow(clippy::enum_glob_use)] // a decoder is a table of kinds

use crate::decode::{branch_if, hint};
use crate::decode_fp;
use crate::op::{ASR, FLAG0, FLAG1, Kind, LSL, LSR, Op, ROR, RRX};

/// Register field, by its lowest bit in the whole 32-bit instruction.
const fn reg(raw: u32, shift: u32) -> u8 {
    ((raw >> shift) & 15) as u8
}

const RN: u32 = 16;
const RT: u32 = 12;
const RD: u32 = 8;
const RM: u32 = 0;

pub(crate) fn decode(raw: u32) -> Op {
    // op1 = bits 28:27, op2 = bits 26:20
    let op2 = (raw >> 20) & 0x7F;
    match (raw >> 27) & 3 {
        1 if op2 & 0x64 == 0 => load_store_multiple(raw),
        1 if op2 & 0x64 == 4 => load_store_dual(raw),
        1 if op2 & 0x60 == 0x20 => shifted_register(raw),
        2 if (raw >> 15) & 1 == 1 => branch_or_misc(raw),
        2 if op2 & 0x20 == 0 => modified_immediate(raw),
        2 => plain_immediate(raw),
        3 if op2 & 0x60 == 0 => load_store_single(raw),
        3 if op2 & 0x70 == 0x20 => register(raw),
        3 if op2 & 0x78 == 0x30 => multiply(raw),
        3 if op2 & 0x78 == 0x38 => long_multiply(raw),
        _ => decode_fp::decode(raw),
    }
}

/// Every form of one operation: `[flags off, flags on][immediate, register, shifted]`.
type Forms = [[Kind; 3]; 2];

fn alu_forms(opcode: u32) -> Option<Forms> {
    use Kind::*;
    Some(match opcode {
        0 => [[AndI, AndR, AndX], [AndsI, AndsR, AndsX]],
        1 => [[BicI, BicR, BicX], [BicsI, BicsR, BicsX]],
        2 => [[OrrI, OrrR, OrrX], [OrrsI, OrrsR, OrrsX]],
        3 => [[OrnI, OrnR, OrnX], [OrnsI, OrnsR, OrnsX]],
        4 => [[EorI, EorR, EorX], [EorsI, EorsR, EorsX]],
        8 => [[AddI, AddR, AddX], [AddsI, AddsR, AddsX]],
        10 => [[AdcI, AdcR, AdcX], [AdcsI, AdcsR, AdcsX]],
        11 => [[SbcI, SbcR, SbcX], [SbcsI, SbcsR, SbcsX]],
        13 => [[SubI, SubR, SubX], [SubsI, SubsR, SubsX]],
        14 => [[RsbI, RsbR, RsbX], [RsbsI, RsbsR, RsbsX]],
        _ => return None,
    })
}

/// The kind for a data processing opcode, turning the Rd = PC and Rn = PC encodings into compares and moves.
/// `form`: 0 immediate, 1 register, 2 shifted register.
fn alu_kind(raw: u32, form: usize) -> Option<Kind> {
    use Kind::*;
    let opcode = (raw >> 21) & 15;
    let set_flags = (raw >> 20) & 1 == 1;
    if reg(raw, RD) == 15 {
        let compare = match opcode {
            0 => [TstI, TstR, TstX],
            4 => [TeqI, TeqR, TeqX],
            8 => [CmnI, CmnR, CmnX],
            13 => [CmpI, CmpR, CmpX],
            _ => return None,
        };
        return set_flags.then_some(compare[form]);
    }
    let forms = match opcode {
        2 if reg(raw, RN) == 15 => [[MovI, MovR, Undefined], [MovsI, MovsR, Undefined]],
        3 if reg(raw, RN) == 15 => [[MvnI, MvnR, MvnX], [MvnsI, MvnsR, MvnsX]],
        _ => alu_forms(opcode)?,
    };
    Some(forms[usize::from(set_flags)][form])
}

fn modified_immediate(raw: u32) -> Op {
    let Some(kind) = alu_kind(raw, 0) else { return Op::UNDEFINED };
    let imm12 = (((raw >> 26) & 1) << 11) | (((raw >> 12) & 7) << 8) | raw & 0xFF;
    // ThumbExpandImm_C, A5.3.2
    let byte = imm12 & 0xFF;
    let (imm, sets_carry) = match imm12 >> 8 {
        0 => (byte, 0),
        1 => ((byte << 16) | byte, 0),
        2 => ((byte << 24) | (byte << 8), 0),
        3 => (byte * 0x0101_0101, 0),
        _ => ((0x80 | imm12 & 0x7F).rotate_right(imm12 >> 7), FLAG0),
    };
    Op::new(kind, reg(raw, RD), reg(raw, RN), sets_carry, imm)
}

/// DecodeImmShift, A7.4.2: type and amount, where the amount 0 has special meanings.
const fn immediate_shift(raw: u32) -> (u32, u32) {
    let amount = (((raw >> 12) & 7) << 2) | (raw >> 6) & 3;
    match ((raw >> 4) & 3, amount) {
        (ROR, 0) => (RRX, 1),
        (shift @ (LSR | ASR), 0) => (shift, 32),
        (shift, amount) => (shift, amount),
    }
}

fn shifted_register(raw: u32) -> Op {
    use Kind::*;
    let (rd, rn, rm) = (reg(raw, RD), reg(raw, RN), reg(raw, RM));
    let (shift, amount) = immediate_shift(raw);
    let opcode = (raw >> 21) & 15;
    let set_flags = (raw >> 20) & 1 == 1;
    if opcode == 6 {
        // PKHBT, PKHTB; bit 4 (T) and S must be zero
        let kind = if (raw >> 5) & 1 == 0 { Pkhbt } else { Pkhtb };
        return if set_flags || (raw >> 4) & 1 == 1 { Op::UNDEFINED } else { Op::new(kind, rd, rn, rm, amount) };
    }
    if opcode == 2 && rn == 15 && amount != 0 {
        if rd == 15 {
            return Op::UNDEFINED;
        }
        let kind = match shift {
            LSL => [LslI, LslsI],
            LSR => [LsrI, LsrsI],
            ASR => [AsrI, AsrsI],
            ROR => [RorI, RorsI],
            _ => [Rrx, Rrxs],
        }[usize::from(set_flags)];
        return Op::new(kind, rd, 0, rm, amount);
    }
    let form = if amount == 0 { 1 } else { 2 };
    match alu_kind(raw, form) {
        Some(kind) => Op::new(kind, rd, rn, rm, (shift << 8) | amount),
        None => Op::UNDEFINED,
    }
}

fn plain_immediate(raw: u32) -> Op {
    use Kind::*;
    let (rd, rn) = (reg(raw, RD), reg(raw, RN));
    let imm12 = (((raw >> 26) & 1) << 11) | (((raw >> 12) & 7) << 8) | raw & 0xFF;
    let imm16 = (((raw >> 16) & 15) << 12) | imm12;
    let lsb = (((raw >> 12) & 7) << 2) | (raw >> 6) & 3;
    let low5 = raw & 31;
    if rd == 15 {
        return Op::UNDEFINED;
    }
    let shift = if (raw >> 21) & 1 == 0 { LSL } else { ASR };
    match (raw >> 20) & 31 {
        0 if rn == 15 => Op::new(Adr, rd, 0, 0, 4 + imm12),
        0 => Op::new(AddI, rd, rn, 0, imm12),
        10 if rn == 15 => Op::new(Adr, rd, 0, 0, 4u32.wrapping_sub(imm12)),
        10 => Op::new(SubI, rd, rn, 0, imm12),
        4 => Op::new(MovI, rd, 0, 0, imm16),
        12 => Op::new(Movt, rd, 0, 0, imm16 << 16),
        // a zero shift with sh = 1 is SSAT16 / USAT16
        18 | 26 if lsb == 0 => Op::new(Dsp, rd, rn, 0, raw),
        16 | 18 => Op::new(Ssat, rd, rn, (low5 + 1) as u8, (shift << 8) | lsb),
        24 | 26 => Op::new(Usat, rd, rn, low5 as u8, (shift << 8) | lsb),
        // lsb in imm, width - 1 in c
        20 if lsb + low5 < 32 => Op::new(Sbfx, rd, rn, low5 as u8, lsb),
        28 if lsb + low5 < 32 => Op::new(Ubfx, rd, rn, low5 as u8, lsb),
        22 if low5 >= lsb => {
            // BFI, or BFC when Rn is PC (FLAG0)
            let mask = (u32::MAX >> (31 - (low5 - lsb))) << lsb;
            Op::new(Bfi, rd, rn, if rn == 15 { FLAG0 } else { 0 } | lsb as u8, mask)
        }
        _ => Op::UNDEFINED,
    }
}

fn branch_or_misc(raw: u32) -> Op {
    use Kind::*;
    let sign = ((raw >> 26) & 1).wrapping_neg(); // all ones when negative
    let (j1, j2) = ((raw >> 13) & 1, (raw >> 11) & 1);
    if (raw >> 12) & 1 == 1 {
        // B.W and BL: I1 = NOT(J1 EOR S)
        let (i1, i2) = (!(j1 ^ sign) & 1, !(j2 ^ sign) & 1);
        let offset = (sign << 24) | (i1 << 23) | (i2 << 22) | (((raw >> 16) & 0x3FF) << 12) | ((raw & 0x7FF) << 1);
        return Op::new(if (raw >> 14) & 1 == 1 { Bl } else { B }, 0, 0, 0, offset.wrapping_add(4));
    }
    if (raw >> 14) & 1 == 1 {
        return Op::UNDEFINED; // BLX to ARM code
    }
    let control = (raw >> 20) & 0x7F;
    if control & 0x38 != 0x38 {
        let offset = (sign << 20) | (j2 << 19) | (j1 << 18) | (((raw >> 16) & 0x3F) << 12) | ((raw & 0x7FF) << 1);
        return Op::new(branch_if((raw >> 22) & 15), 0, 0, 0, offset.wrapping_add(4));
    }
    match control {
        // MSR: mask in bits 11:10, SYSm in the low byte
        0x38 | 0x39 => Op::new(Msr, 0, reg(raw, RN), 0, raw & 0xFFF),
        0x3A if (raw >> 8) & 7 == 0 => hint(raw & 0xFF),
        0x3B => match (raw >> 4) & 15 {
            2 => Op::new(Clrex, 0, 0, 0, 0),
            4..=6 => Op::new(Nop, 0, 0, 0, 0), // DSB, DMB, ISB
            _ => Op::UNDEFINED,
        },
        0x3E | 0x3F => Op::new(Mrs, reg(raw, RD), 0, 0, raw & 0xFF),
        _ => Op::UNDEFINED,
    }
}

fn load_store_multiple(raw: u32) -> Op {
    use Kind::*;
    let rn = reg(raw, RN);
    let load = (raw >> 20) & 1 == 1;
    let write_back = (raw >> 21) & 1 == 1;
    let decrement = match (raw >> 23) & 3 {
        1 => false,
        2 => true,
        _ => return Op::UNDEFINED,
    };
    let list = raw & if load { 0xDFFF } else { 0x5FFF };
    if rn == 15 {
        return Op::UNDEFINED;
    }
    let base = rn | if write_back { FLAG0 } else { 0 } | if decrement { FLAG1 } else { 0 };
    let to_pc = load && list >> 15 == 1;
    match (load, decrement, write_back && rn == 13) {
        (true, false, true) if to_pc => Op::new(PopPc, 0, 0, 0, list),
        (true, false, true) => Op::new(Pop, 0, 0, 0, list),
        (false, true, true) => Op::new(Push, 0, 0, 0, list),
        (true, ..) if to_pc => Op::new(LdmPc, 0, base, 0, list),
        (true, ..) => Op::new(Ldm, 0, base, 0, list),
        (false, ..) => Op::new(Stm, 0, base, 0, list),
    }
}

/// Byte count of an exclusive access, kept in `c`.
const BYTE: u8 = 1;
const HALF: u8 = 2;
const WORD: u8 = 4;

fn load_store_dual(raw: u32) -> Op {
    use Kind::*;
    let (rn, rt, rt2) = (reg(raw, RN), reg(raw, RT), reg(raw, RD));
    let imm8 = raw & 0xFF;
    let offset = if (raw >> 23) & 1 == 1 { imm8 * 4 } else { (imm8 * 4).wrapping_neg() };
    let (index, write_back, load) = ((raw >> 24) & 1 == 1, (raw >> 21) & 1 == 1, (raw >> 20) & 1 == 1);
    if index || write_back {
        if load && rn == 15 {
            return Op::new(LdrdL, rt, 0, rt2, offset.wrapping_add(4));
        }
        let flags = if index { FLAG0 } else { 0 } | if write_back { FLAG1 } else { 0 };
        return match (load, rn) {
            (_, 15) => Op::UNDEFINED,
            (true, _) => Op::new(Ldrd, rt, rn | flags, rt2, offset),
            (false, _) => Op::new(Strd, rt, rn | flags, rt2, offset),
        };
    }
    let size = match (raw >> 4) & 15 {
        4 => Some(BYTE),
        5 => Some(HALF),
        _ => None,
    };
    match ((raw >> 23) & 1, load, size) {
        // STREX keeps Rd in the high half of imm
        (0, false, _) => Op::new(Strex, rt, rn, WORD, (u32::from(rt2) << 16) | (imm8 * 4)),
        (0, true, _) => Op::new(Ldrex, rt, rn, WORD, imm8 * 4),
        (_, false, Some(size)) => Op::new(Strex, rt, rn, size, u32::from(reg(raw, RM)) << 16),
        (_, true, Some(size)) => Op::new(Ldrex, rt, rn, size, 0),
        (_, true, None) if (raw >> 4) & 15 == 0 => Op::new(Tbb, 0, rn, reg(raw, RM), 4),
        (_, true, None) if (raw >> 4) & 15 == 1 => Op::new(Tbh, 0, rn, reg(raw, RM), 4),
        _ => Op::UNDEFINED,
    }
}

fn load_store_single(raw: u32) -> Op {
    use Kind::*;
    let (rn, rt, rm) = (reg(raw, RN), reg(raw, RT), reg(raw, RM));
    let (load, signed) = ((raw >> 20) & 1 == 1, (raw >> 24) & 1 == 1);
    let size = (raw >> 21) & 3;
    if size == 3 || signed && (!load || size == 2) {
        return Op::UNDEFINED;
    }
    // [offset, register, pre-indexed, post-indexed, literal]
    let kinds = match (load, signed, size) {
        (false, _, 0) => [StrbI, StrbR, StrbPre, StrbPost, Undefined],
        (false, _, 1) => [StrhI, StrhR, StrhPre, StrhPost, Undefined],
        (false, ..) => [StrI, StrR, StrPre, StrPost, Undefined],
        (true, false, 0) => [LdrbI, LdrbR, LdrbPre, LdrbPost, LdrbL],
        (true, false, 1) => [LdrhI, LdrhR, LdrhPre, LdrhPost, LdrhL],
        (true, true, 0) => [LdrsbI, LdrsbR, LdrsbPre, LdrsbPost, LdrsbL],
        (true, true, _) => [LdrshI, LdrshR, LdrshPre, LdrshPost, LdrshL],
        (true, false, _) if rt == 15 => [LdrPcI, LdrPcR, LdrPcI, LdrPcI, LdrPcL],
        (true, false, _) => [LdrI, LdrR, LdrPre, LdrPost, LdrL],
    };
    let imm12 = raw & 0xFFF;
    let imm8 = raw & 0xFF;
    let add = (raw >> 9) & 1 == 1;
    let signed_imm8 = if add { imm8 } else { imm8.wrapping_neg() };
    let op = if rn == 15 {
        let offset = if (raw >> 23) & 1 == 1 { imm12 } else { imm12.wrapping_neg() };
        Op::new(kinds[4], rt, 0, 0, offset.wrapping_add(4))
    } else if (raw >> 23) & 1 == 1 {
        Op::new(kinds[0], rt, rn, 0, imm12)
    } else if (raw >> 11) & 1 == 1 {
        // P, U, W; the unprivileged forms (1, 1, 0) behave like plain ones without an MPU.
        // LdrPcI tells the three apart by the flags in c.
        match ((raw >> 10) & 1, (raw >> 8) & 1) {
            (1, 0) => Op::new(kinds[0], rt, rn, 0, signed_imm8),
            (1, _) => Op::new(kinds[2], rt, rn, FLAG0, signed_imm8),
            (_, 1) => Op::new(kinds[3], rt, rn, FLAG1, signed_imm8),
            _ => return Op::UNDEFINED,
        }
    } else if (raw >> 6) & 31 == 0 {
        Op::new(kinds[1], rt, rn, rm, (raw >> 4) & 3)
    } else {
        return Op::UNDEFINED;
    };
    // Loads of a byte or halfword into PC are PLD, PLI and reserved hints.
    if load && rt == 15 && size != 2 && op.kind != Undefined {
        return Op::new(Nop, 0, 0, 0, 0);
    }
    op
}

fn register(raw: u32) -> Op {
    use Kind::*;
    let (rd, rn, rm) = (reg(raw, RD), reg(raw, RN), reg(raw, RM));
    let (op1, op2) = ((raw >> 20) & 15, (raw >> 4) & 15);
    if (raw >> 12) & 15 != 15 || rd == 15 {
        return Op::UNDEFINED;
    }
    if op2 == 0 && op1 < 8 {
        let kind = [LslR, LslsR, LsrR, LsrsR, AsrR, AsrsR, RorR, RorsR][op1 as usize];
        return Op::new(kind, rd, rn, rm, 0);
    }
    if op1 < 8 && op2 >= 8 {
        let rotate = (op2 & 3) * 8;
        let kind = match (op1, rn) {
            (0, 15) => Sxth,
            (1, 15) => Uxth,
            (4, 15) => Sxtb,
            (5, 15) => Uxtb,
            (0, _) => Sxtah,
            (1, _) => Uxtah,
            (4, _) => Sxtab,
            (5, _) => Uxtab,
            (2 | 3, _) => return Op::new(Dsp, rd, rn, rm, raw),
            _ => return Op::UNDEFINED,
        };
        return Op::new(kind, rd, rn, rm, rotate);
    }
    if op1 >= 8 && op2 < 8 {
        // parallel add and subtract: op1 picks the operation, op2 the treatment of overflow
        let known = !matches!(op1 & 7, 3 | 7) && op2 & 3 != 3;
        return if known { Op::new(Dsp, rd, rn, rm, raw) } else { Op::UNDEFINED };
    }
    match (op1, op2) {
        // QADD, QDADD, QSUB, QDSUB; SEL
        (8, 8..=11) | (10, 8) => Op::new(Dsp, rd, rn, rm, raw),
        (9, 8) => Op::new(Rev, rd, 0, rm, 0),
        (9, 9) => Op::new(Rev16, rd, 0, rm, 0),
        (9, 10) => Op::new(Rbit, rd, 0, rm, 0),
        (9, 11) => Op::new(Revsh, rd, 0, rm, 0),
        (11, 8) => Op::new(Clz, rd, 0, rm, 0),
        _ => Op::UNDEFINED,
    }
}

fn multiply(raw: u32) -> Op {
    use Kind::*;
    let (rd, rn, rm, ra) = (reg(raw, RD), reg(raw, RN), reg(raw, RM), reg(raw, RT));
    let (op1, op2) = ((raw >> 20) & 7, (raw >> 4) & 15);
    if rd == 15 {
        return Op::UNDEFINED;
    }
    match (op1, op2) {
        (0, 0) if ra == 15 => Op::new(Mul, rd, rn, rm, 0),
        (0, 0) => Op::new(Mla, rd, rn, rm, ra.into()),
        (0, 1) => Op::new(Mls, rd, rn, rm, ra.into()),
        (1, 0..=3) | (2..=6, 0..=1) | (7, 0) => Op::new(Dsp, rd, rn, rm, raw),
        _ => Op::UNDEFINED,
    }
}

fn long_multiply(raw: u32) -> Op {
    use Kind::*;
    let (high, rn, rm, low) = (reg(raw, RD), reg(raw, RN), reg(raw, RM), reg(raw, RT));
    let kind = match ((raw >> 20) & 7, (raw >> 4) & 15) {
        (0, 0) => Smull,
        (1, 15) => return Op::new(Sdiv, high, rn, rm, 0),
        (2, 0) => Umull,
        (3, 15) => return Op::new(Udiv, high, rn, rm, 0),
        (4, 0) => Smlal,
        (6, 0) => Umlal,
        (4, 8..=13) | (5, 12 | 13) | (6, 6) => Dsp,
        _ => return Op::UNDEFINED,
    };
    Op::new(kind, low, rn, rm, if kind == Dsp { raw } else { high.into() })
}

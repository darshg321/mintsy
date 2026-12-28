//! FPv4-SP instructions. DDI 0403E, A6.4 to A6.7.
#![allow(clippy::enum_glob_use)] // a decoder is a table of kinds

use crate::op::{FLAG0, FLAG1, Kind, Op};

/// S register numbers are split into a field and one more low bit.
const fn sreg(raw: u32, field: u32, extra: u32) -> u8 {
    ((((raw >> field) & 15) << 1) | (raw >> extra) & 1) as u8
}

pub(crate) fn decode(raw: u32) -> Op {
    let coprocessor = (raw >> 8) & 15;
    if coprocessor >> 1 != 5 {
        return Op::new(Kind::NoCoprocessor, 0, 0, 0, 0);
    }
    if (raw >> 28) & 1 == 1 {
        return Op::UNDEFINED; // FPv5 only
    }
    match (raw >> 24) & 15 {
        14 if (raw >> 4) & 1 == 0 => arithmetic(raw),
        14 => transfer(raw),
        12 | 13 => load_store(raw),
        _ => Op::UNDEFINED,
    }
}

fn load_store(raw: u32) -> Op {
    use Kind::*;
    let double = (raw >> 8) & 1 == 1;
    let rn = ((raw >> 16) & 15) as u8;
    let sd = sreg(raw, 12, 22);
    let words = raw & 0xFF;
    let (index, up, write_back, load) = ((raw >> 24) & 1 == 1, (raw >> 23) & 1 == 1, (raw >> 21) & 1 == 1, (raw >> 20) & 1 == 1);
    if !index && !up {
        // VMOV between two core registers and two S registers or a D register: P, U, W = 0 and D = 1
        let is_move = !write_back && (raw >> 22) & 1 == 1 && (raw >> 6) & 3 == 0 && (raw >> 4) & 1 == 1;
        let missing = double && (raw >> 5) & 1 == 1; // D16-D31
        return if is_move && !missing { Op::new(VfpOther, 0, 0, 0, raw) } else { Op::UNDEFINED };
    }
    if double && (raw >> 22) & 1 == 1 {
        return Op::UNDEFINED; // D16-D31
    }
    let first = if double { sd & 0x1E } else { sd };
    let flags = if load { FLAG0 } else { 0 } | if write_back { FLAG1 } else { 0 };
    // VfpBlock: `imm` = word count above a signed 16-bit offset of the first word
    let block = |count: u32, offset: u32| Op::new(VfpBlock, first, rn | flags, 0, (count << 16) | offset & 0xFFFF);
    if index && !write_back {
        let offset = if up { words * 4 } else { (words * 4).wrapping_neg() };
        return match (load, rn) {
            _ if double => block(2, offset),
            (true, 15) => Op::new(VldrL, first, 0, 0, offset.wrapping_add(4)),
            (true, _) => Op::new(Vldr, first, rn, 0, offset),
            (false, _) => Op::new(Vstr, first, rn, 0, offset),
        };
    }
    // Increment after, or decrement before with write-back. Odd doubleword counts are the obsolete FLDMX.
    let valid = index != up && words != 0 && u32::from(first) + words <= 32 && !(double && words % 2 == 1);
    if !valid || write_back && rn == 15 {
        return Op::UNDEFINED;
    }
    block(words, if up { 0 } else { (words * 4).wrapping_neg() })
}

fn transfer(raw: u32) -> Op {
    use Kind::*;
    let load = (raw >> 20) & 1 == 1;
    let rt = ((raw >> 12) & 15) as u8;
    let opcode = (raw >> 21) & 7;
    if (raw >> 8) & 1 == 0 {
        return match opcode {
            0 if load => Op::new(VmovToCore, rt, sreg(raw, 16, 7), 0, 0),
            0 => Op::new(VmovToS, sreg(raw, 16, 7), rt, 0, 0),
            7 if load && rt == 15 && (raw >> 16) & 15 == 1 => Op::new(VmrsApsr, 0, 0, 0, 0),
            7 if (raw >> 16) & 15 == 1 => Op::new(VfpOther, 0, 0, 0, raw),
            _ => Op::UNDEFINED,
        };
    }
    // VMOV between a core register and half of a D register
    if opcode < 2 && (raw >> 5) & 3 == 0 && (raw >> 7) & 1 == 0 {
        let half = sreg(raw, 16, 21);
        return if load { Op::new(VmovToCore, rt, half, 0, 0) } else { Op::new(VmovToS, half, rt, 0, 0) };
    }
    Op::UNDEFINED
}

fn arithmetic(raw: u32) -> Op {
    use Kind::*;
    if (raw >> 8) & 1 == 1 {
        return Op::UNDEFINED; // double precision
    }
    let (sd, sn, sm) = (sreg(raw, 12, 22), sreg(raw, 16, 7), sreg(raw, 0, 5));
    let negate = (raw >> 6) & 1 == 1;
    let pick = |plain: Kind, negated: Kind| Op::new(if negate { negated } else { plain }, sd, sn, sm, 0);
    match (((raw >> 20) & 3 | (raw >> 21) & 4) << 1) | (raw >> 6) & 1 {
        0 | 1 => pick(Vmla, Vmls),
        2 | 3 => pick(Vnmls, Vnmla),
        4 | 5 => pick(Vmul, Vnmul),
        6 | 7 => pick(Vadd, Vsub),
        8 => pick(Vdiv, Undefined),
        10 | 11 => pick(Vfnms, Vfnma),
        12 | 13 => pick(Vfma, Vfms),
        14 => {
            // VFPExpandImm, A6.4.1
            let imm8 = (((raw >> 16) & 15) << 4) | raw & 15;
            let exponent = if (imm8 >> 6) & 1 == 1 { 0x1F } else { 0x20 };
            let bits = ((imm8 >> 7) << 31) | (exponent << 25) | ((imm8 & 0x3F) << 19);
            Op::new(VmovI, sd, 0, 0, bits)
        }
        15 => unary(raw, sd, sm),
        _ => Op::UNDEFINED,
    }
}

fn unary(raw: u32, sd: u8, sm: u8) -> Op {
    use Kind::*;
    let top = (raw >> 7) & 1 == 1;
    let plain = |kind: Kind| Op::new(kind, sd, 0, sm, 0);
    match ((raw >> 16) & 15, top) {
        (0, false) => plain(VmovR),
        (0, true) => plain(Vabs),
        (1, false) => plain(Vneg),
        (1, true) => plain(Vsqrt),
        // FLAG0: signal on quiet NaNs (VCMPE); FLAG1: compare with zero
        (4, _) => Op::new(Vcmp, sd, if top { FLAG0 } else { 0 }, sm, 0),
        (5, _) => Op::new(Vcmp, sd, if top { FLAG0 | FLAG1 } else { FLAG1 }, 0, 0),
        (8, true) => plain(VcvtFromS32),
        (8, false) => plain(VcvtFromU32),
        (12, true) => plain(VcvtToU32),
        (13, true) => plain(VcvtToS32),
        // VCVTR, half precision and fixed point
        (2 | 3 | 10..=15, _) => Op::new(VfpOther, sd, 0, sm, raw),
        _ => Op::UNDEFINED,
    }
}

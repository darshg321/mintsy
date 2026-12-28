//! From instruction words to operations. Section names are those of the RISC-V unprivileged specification.

use crate::config::Isa;
use crate::op::{Kind, NOWHERE, Op};

/// Bytes of the instruction that starts with this halfword.
#[inline]
pub(crate) const fn length(low: u32) -> u32 {
    if low & 3 == 3 { 4 } else { 2 }
}

/// The operation, which is `Kind::Illegal` for everything that this core does not have.
pub(crate) fn decode(word: u32, isa: Isa) -> Op {
    if length(word) == 4 {
        full(word, isa).unwrap_or(Op::illegal(word))
    } else {
        let half = word & 0xFFFF;
        let op = if isa.has(Isa::C) { compressed(half, isa) } else { None };
        op.unwrap_or(Op::illegal(half))
    }
}

const fn bits(word: u32, from: u32, count: u32) -> u32 {
    word >> from & ((1 << count) - 1)
}

/// The number whose highest bit is bit `sign` of `value`.
const fn signed(value: u32, sign: u32) -> u32 {
    ((value << (31 - sign)) as i32 >> (31 - sign)) as u32
}

const fn to(register: u32) -> u8 {
    if register == 0 { NOWHERE } else { register as u8 }
}

fn op(kind: Kind, d: u32, s: u32, t: u32, i: u32) -> Op {
    let kind = match (kind, d, s, i) {
        (Kind::Addi, _, 0, _) => Kind::Li,
        (Kind::Addi, _, _, 0) => Kind::Mv,
        _ => kind,
    };
    Op { kind, d: to(d), s: s as u8, t: t as u8, i }
}

fn full(word: u32, isa: Isa) -> Option<Op> {
    let (d, f3, s, t, f7) = (bits(word, 7, 5), bits(word, 12, 3), bits(word, 15, 5), bits(word, 20, 5), word >> 25);
    let i = signed(word >> 20, 11);
    Some(match word & 0x7F {
        0x37 => op(Kind::Li, d, 0, 0, word & 0xFFFF_F000),
        0x17 => op(Kind::Auipc, d, 0, 0, word & 0xFFFF_F000),
        0x6F => {
            let offset = bits(word, 21, 10) << 1 | bits(word, 20, 1) << 11 | bits(word, 12, 8) << 12 | (word >> 31) << 20;
            op(if d == 0 { Kind::J } else { Kind::Jal }, d, 0, 0, signed(offset, 20))
        }
        0x67 if f3 == 0 => op(if d == 0 { Kind::Jr } else { Kind::Jalr }, d, s, 0, i),
        0x63 => {
            let kind = [
                Some(Kind::Beq),
                Some(Kind::Bne),
                None,
                None,
                Some(Kind::Blt),
                Some(Kind::Bge),
                Some(Kind::Bltu),
                Some(Kind::Bgeu),
            ];
            let offset = bits(word, 8, 4) << 1 | bits(word, 25, 6) << 5 | bits(word, 7, 1) << 11 | (word >> 31) << 12;
            op(kind[f3 as usize]?, 0, s, t, signed(offset, 12))
        }
        0x03 => {
            let kind = [Some(Kind::Lb), Some(Kind::Lh), Some(Kind::Lw), None, Some(Kind::Lbu), Some(Kind::Lhu), None, None];
            op(kind[f3 as usize]?, d, s, 0, i)
        }
        0x23 => {
            let kind = *[Kind::Sb, Kind::Sh, Kind::Sw].get(f3 as usize)?;
            op(kind, 0, s, t, signed(f7 << 5 | d, 11))
        }
        0x13 => immediate(word, isa)?,
        0x33 => register(word, isa)?,
        0x0F if f3 <= 1 => op(Kind::Fence, 0, 0, 0, 0),
        0x73 => return system(word),
        0x2F if f3 == 2 && isa.has(Isa::A) => match word >> 27 {
            2 if t == 0 => op(Kind::LrW, d, s, 0, 0),
            3 => op(Kind::ScW, d, s, t, 0),
            code @ (0 | 1 | 4 | 8 | 12 | 16 | 20 | 24 | 28) => op(Kind::Amo, d, s, t, code),
            _ => return None,
        },
        _ => return None,
    })
}

/// OP-IMM.
fn immediate(word: u32, isa: Isa) -> Option<Op> {
    let (d, f3, s, f7, amount) = (bits(word, 7, 5), bits(word, 12, 3), bits(word, 15, 5), word >> 25, bits(word, 20, 5));
    let i = signed(word >> 20, 11);
    let kind = match f3 {
        0 => Kind::Addi,
        2 => Kind::Slti,
        3 => Kind::Sltiu,
        4 => Kind::Xori,
        6 => Kind::Ori,
        7 => Kind::Andi,
        _ => {
            let kind = match (f3, f7, amount) {
                (1, 0x00, _) => Kind::Slli,
                (5, 0x00, _) => Kind::Srli,
                (5, 0x20, _) => Kind::Srai,
                (1, 0x30, 0) if isa.has(Isa::ZBB) => Kind::Clz,
                (1, 0x30, 1) if isa.has(Isa::ZBB) => Kind::Ctz,
                (1, 0x30, 2) if isa.has(Isa::ZBB) => Kind::Cpop,
                (1, 0x30, 4) if isa.has(Isa::ZBB) => Kind::SextB,
                (1, 0x30, 5) if isa.has(Isa::ZBB) => Kind::SextH,
                (5, 0x30, _) if isa.has(Isa::ZBB) || isa.has(Isa::ZBKB) => Kind::Rori,
                (5, 0x14, 7) if isa.has(Isa::ZBB) => Kind::OrcB,
                (5, 0x34, 24) if isa.has(Isa::ZBB) || isa.has(Isa::ZBKB) => Kind::Rev8,
                (5, 0x34, 7) if isa.has(Isa::ZBKB) => Kind::Brev8,
                (1, 0x04, 15) if isa.has(Isa::ZBKB) => Kind::Zip,
                (5, 0x04, 15) if isa.has(Isa::ZBKB) => Kind::Unzip,
                (1, 0x24, _) if isa.has(Isa::ZBS) => return Some(op(Kind::Andi, d, s, 0, !(1 << amount))),
                (1, 0x34, _) if isa.has(Isa::ZBS) => return Some(op(Kind::Xori, d, s, 0, 1 << amount)),
                (1, 0x14, _) if isa.has(Isa::ZBS) => return Some(op(Kind::Ori, d, s, 0, 1 << amount)),
                (5, 0x24, _) if isa.has(Isa::ZBS) => Kind::Bexti,
                _ => return None,
            };
            return Some(op(kind, d, s, 0, amount));
        }
    };
    Some(op(kind, d, s, 0, i))
}

/// OP.
fn register(word: u32, isa: Isa) -> Option<Op> {
    let (d, f3, s, t, f7) = (bits(word, 7, 5), bits(word, 12, 3), bits(word, 15, 5), bits(word, 20, 5), word >> 25);
    let multiply = [Kind::Mul, Kind::Mulh, Kind::Mulhsu, Kind::Mulhu, Kind::Div, Kind::Divu, Kind::Rem, Kind::Remu];
    let plain = [Kind::Add, Kind::Sll, Kind::Slt, Kind::Sltu, Kind::Xor, Kind::Srl, Kind::Or, Kind::And];
    let (zbb, zbkb) = (isa.has(Isa::ZBB), isa.has(Isa::ZBKB));
    let kind = match (f7, f3) {
        (0x00, _) => plain[f3 as usize],
        (0x20, 0) => Kind::Sub,
        (0x20, 5) => Kind::Sra,
        (0x01, _) if isa.has(Isa::M) => multiply[f3 as usize],
        (0x10, 2) if isa.has(Isa::ZBA) => Kind::Sh1add,
        (0x10, 4) if isa.has(Isa::ZBA) => Kind::Sh2add,
        (0x10, 6) if isa.has(Isa::ZBA) => Kind::Sh3add,
        (0x20, 7) if zbb || zbkb => Kind::Andn,
        (0x20, 6) if zbb || zbkb => Kind::Orn,
        (0x20, 4) if zbb || zbkb => Kind::Xnor,
        (0x05, 4) if zbb => Kind::Min,
        (0x05, 5) if zbb => Kind::Minu,
        (0x05, 6) if zbb => Kind::Max,
        (0x05, 7) if zbb => Kind::Maxu,
        (0x30, 1) if zbb || zbkb => Kind::Rol,
        (0x30, 5) if zbb || zbkb => Kind::Ror,
        // the same as `pack` with x0
        (0x04, 4) if t == 0 && zbb => Kind::ZextH,
        (0x04, 4) if zbkb => Kind::Pack,
        (0x04, 7) if zbkb => Kind::Packh,
        (0x24, 1) if isa.has(Isa::ZBS) => Kind::Bclr,
        (0x24, 5) if isa.has(Isa::ZBS) => Kind::Bext,
        (0x34, 1) if isa.has(Isa::ZBS) => Kind::Binv,
        (0x14, 1) if isa.has(Isa::ZBS) => Kind::Bset,
        _ => return None,
    };
    Some(op(kind, d, s, t, 0))
}

fn system(word: u32) -> Option<Op> {
    let (d, f3, s) = (bits(word, 7, 5), bits(word, 12, 3), bits(word, 15, 5));
    let kind = match word {
        0x0000_0073 => Kind::Ecall,
        0x0010_0073 => Kind::Ebreak,
        0x3020_0073 => Kind::Mret,
        0x1050_0073 => Kind::Wfi,
        _ if f3 & 3 == 0 => return None,
        // CSRRS and its relatives with x0 only read
        _ if f3 & 2 != 0 && s == 0 => return Some(op(Kind::CsrRead, d, 0, f3, word >> 20)),
        _ => return Some(op(Kind::Csr, d, s, f3, word >> 20)),
    };
    Some(op(kind, 0, 0, 0, 0))
}

/// "C" Extension for Compressed Instructions, and Zcb.
fn compressed(half: u32, isa: Isa) -> Option<Op> {
    const SP: u32 = 2;
    let (d, t) = (bits(half, 7, 5), bits(half, 2, 5));
    // the short register fields
    let (dd, ss) = (8 + bits(half, 7, 3), 8 + bits(half, 2, 3));
    let imm6 = bits(half, 2, 5) | bits(half, 12, 1) << 5;
    let i = signed(imm6, 5);
    Some(match (half & 3, half >> 13) {
        (0, 0) => {
            let i = bits(half, 11, 2) << 4 | bits(half, 7, 4) << 6 | bits(half, 6, 1) << 2 | bits(half, 5, 1) << 3;
            op(Kind::Addi, ss, SP, 0, (i != 0).then_some(i)?)
        }
        (0, 2 | 6) => {
            let i = bits(half, 10, 3) << 3 | bits(half, 6, 1) << 2 | bits(half, 5, 1) << 6;
            if half >> 13 == 2 { op(Kind::Lw, ss, dd, 0, i) } else { op(Kind::Sw, 0, dd, ss, i) }
        }
        (0, 4) if isa.has(Isa::ZCB) => {
            let byte = bits(half, 6, 1) | bits(half, 5, 1) << 1;
            let word = bits(half, 5, 1) << 1;
            match (bits(half, 10, 3), bits(half, 6, 1)) {
                (0, _) => op(Kind::Lbu, ss, dd, 0, byte),
                (1, 0) => op(Kind::Lhu, ss, dd, 0, word),
                (1, _) => op(Kind::Lh, ss, dd, 0, word),
                (2, _) => op(Kind::Sb, 0, dd, ss, byte),
                (3, 0) => op(Kind::Sh, 0, dd, ss, word),
                _ => return None,
            }
        }
        (1, 0) => op(Kind::Addi, d, d, 0, i),
        (1, 1 | 5) => {
            let offset = bits(half, 3, 3) << 1
                | bits(half, 11, 1) << 4
                | bits(half, 2, 1) << 5
                | bits(half, 7, 1) << 6
                | bits(half, 6, 1) << 7
                | bits(half, 9, 2) << 8
                | bits(half, 8, 1) << 10
                | bits(half, 12, 1) << 11;
            let link = half >> 13 == 1;
            op(if link { Kind::Jal } else { Kind::J }, link.into(), 0, 0, signed(offset, 11))
        }
        (1, 2) => op(Kind::Li, d, 0, 0, i),
        (1, 3) if d == SP => {
            let i = bits(half, 6, 1) << 4
                | bits(half, 2, 1) << 5
                | bits(half, 5, 1) << 6
                | bits(half, 3, 2) << 7
                | bits(half, 12, 1) << 9;
            op(Kind::Addi, SP, SP, 0, (i != 0).then_some(signed(i, 9))?)
        }
        (1, 3) => op(Kind::Li, d, 0, 0, (i != 0).then_some(i << 12)?),
        (1, 4) => arithmetic(half, isa)?,
        (1, 6 | 7) => {
            let offset = bits(half, 3, 2) << 1
                | bits(half, 10, 2) << 3
                | bits(half, 2, 1) << 5
                | bits(half, 5, 2) << 6
                | bits(half, 12, 1) << 8;
            op(if half >> 13 == 6 { Kind::Beq } else { Kind::Bne }, 0, dd, 0, signed(offset, 8))
        }
        (2, 0) if imm6 < 32 => op(Kind::Slli, d, d, 0, imm6),
        (2, 2) if d != 0 => {
            let i = bits(half, 4, 3) << 2 | bits(half, 12, 1) << 5 | bits(half, 2, 2) << 6;
            op(Kind::Lw, d, SP, 0, i)
        }
        (2, 4) => match (bits(half, 12, 1), d, t) {
            (0, 0, 0) => return None,
            (0, _, 0) => op(Kind::Jr, 0, d, 0, 0),
            (0, ..) => op(Kind::Mv, d, t, 0, 0),
            (_, 0, 0) => op(Kind::Ebreak, 0, 0, 0, 0),
            (_, _, 0) => op(Kind::Jalr, 1, d, 0, 0),
            _ => op(Kind::Add, d, d, t, 0),
        },
        (2, 6) => op(Kind::Sw, 0, SP, t, bits(half, 9, 4) << 2 | bits(half, 7, 2) << 6),
        _ => return None,
    })
}

/// The compressed instructions with an operation in bits 11 and 10.
fn arithmetic(half: u32, isa: Isa) -> Option<Op> {
    let (d, t) = (8 + bits(half, 7, 3), 8 + bits(half, 2, 3));
    let imm6 = bits(half, 2, 5) | bits(half, 12, 1) << 5;
    let (zcb, zbb) = (isa.has(Isa::ZCB), isa.has(Isa::ZCB | Isa::ZBB));
    Some(match (bits(half, 10, 2), bits(half, 12, 1), bits(half, 5, 2)) {
        (0, 0, _) => op(Kind::Srli, d, d, 0, imm6),
        (1, 0, _) => op(Kind::Srai, d, d, 0, imm6),
        (2, ..) => op(Kind::Andi, d, d, 0, signed(imm6, 5)),
        (3, 0, 0) => op(Kind::Sub, d, d, t, 0),
        (3, 0, 1) => op(Kind::Xor, d, d, t, 0),
        (3, 0, 2) => op(Kind::Or, d, d, t, 0),
        (3, 0, _) => op(Kind::And, d, d, t, 0),
        (3, _, 2) if zcb && isa.has(Isa::M) => op(Kind::Mul, d, d, t, 0),
        (3, _, 3) if zcb => match bits(half, 2, 3) {
            0 => op(Kind::Andi, d, d, 0, 0xFF),
            1 if zbb => op(Kind::SextB, d, d, 0, 0),
            2 if zbb => op(Kind::ZextH, d, d, 0, 0),
            3 if zbb => op(Kind::SextH, d, d, 0, 0),
            5 => op(Kind::Xori, d, d, 0, u32::MAX),
            _ => return None,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the assembler of Espressif's toolchain makes of these lines (riscv32-esp-elf-as 15.2).
    #[test]
    fn as_the_assembler_writes_them() {
        let same = |word: u32, kind: Kind, d: u8, s: u8, t: u8, i: i32| {
            assert_eq!(decode(word, Isa::M | Isa::C), Op { kind, d, s, t, i: i as u32 }, "{word:#x}");
        };
        same(0xFE01_0113, Kind::Addi, 2, 2, 0, -32); // addi sp,sp,-32
        same(0x1141, Kind::Addi, 2, 2, 0, -16); // c.addi sp,-16
        same(0x0080_0793, Kind::Li, 15, 0, 0, 8); // li a5,8
        same(0x4501, Kind::Li, 10, 0, 0, 0); // c.li a0,0
        same(0x7139, Kind::Addi, 2, 2, 0, -64); // c.addi16sp -64
        same(0x0028, Kind::Addi, 10, 2, 0, 8); // c.addi4spn a0,sp,8
        same(0xC606, Kind::Sw, NOWHERE, 2, 1, 12); // c.swsp ra,12(sp)
        same(0x40B2, Kind::Lw, 1, 2, 0, 12); // c.lwsp ra,12(sp)
        same(0x8082, Kind::Jr, NOWHERE, 1, 0, 0); // ret
        same(0xFE07_9EE3, Kind::Bne, NOWHERE, 15, 0, -4); // bnez a5,.-4
        same(0x0205_4533, Kind::Div, 10, 10, 0, 0); // div a0,a0,zero
    }

    #[test]
    fn what_a_core_lacks_is_illegal() {
        for word in [0x1000_20AF, 0x2020_C0B3, 0, 0xFFFF_FFFF, 0x0000_0453] {
            assert_eq!(decode(word, Isa::M | Isa::C).kind, Kind::Illegal, "{word:#x}");
        }
        assert_eq!(decode(0x0205_4533, Isa::C).kind, Kind::Illegal);
        assert_eq!(decode(0x4501, Isa::M).kind, Kind::Illegal);
    }
}

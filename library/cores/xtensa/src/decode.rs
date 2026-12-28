//! Instruction words to [`Op`]s. The opcode maps are those of the Xtensa ISA; which of the options exist is given by
//! `core-isa.h` of the ESP32-S3. Checked against `objdump` over all encodings, see `golden`.

use crate::op::{Kind, Op};
use crate::{pie, sr};

/// Bytes of the instruction that starts with this byte. The code density option uses 2 bytes, the vector extension
/// adds a 32-bit format.
#[inline]
pub(crate) const fn length(first: u8) -> u32 {
    match first & 15 {
        0..=7 => 3,
        8..=13 => 2,
        _ => 4,
    }
}

const fn sign_extend(value: u32, bits: u32) -> u32 {
    ((value << (32 - bits)) as i32 >> (32 - bits)) as u32
}

/// Fields of a 24-bit instruction, named as in the manual.
#[derive(Clone, Copy)]
struct Word(u32);

impl Word {
    const fn t(self) -> u32 {
        (self.0 >> 4) & 15
    }
    const fn s(self) -> u32 {
        (self.0 >> 8) & 15
    }
    const fn r(self) -> u32 {
        (self.0 >> 12) & 15
    }
    const fn op1(self) -> u32 {
        (self.0 >> 16) & 15
    }
    const fn op2(self) -> u32 {
        (self.0 >> 20) & 15
    }
    const fn imm8(self) -> u32 {
        (self.0 >> 16) & 0xFF
    }
    /// The special or user register.
    const fn special(self) -> u32 {
        (self.0 >> 8) & 0xFF
    }

    const fn abc(self, kind: Kind) -> Op {
        Op::new(kind, self.r(), self.s(), self.t(), 0)
    }
    /// `r = op t`
    const fn rt(self, kind: Kind) -> Op {
        Op::new(kind, self.r(), self.t(), 0, 0)
    }
    /// `r = op s`
    const fn rs(self, kind: Kind) -> Op {
        Op::new(kind, self.r(), self.s(), 0, 0)
    }
    /// `t = op s`
    const fn ts(self, kind: Kind) -> Op {
        Op::new(kind, self.t(), self.s(), 0, 0)
    }
    const fn memory(self, kind: Kind, offset: u32) -> Op {
        Op::new(kind, self.t(), self.s(), 0, offset)
    }
    /// Branches with an 8-bit displacement, which counts from four bytes after the branch.
    const fn branch(self, kind: Kind, c: u32) -> Op {
        Op::new(kind, 0, self.s(), c, sign_extend(self.imm8(), 8).wrapping_add(4))
    }
}

/// Decode the instruction in the low bytes of `word`, which holds the four bytes at its address, little endian. `None`
/// means that this core has no such instruction. `pc` is its address, or anything with the same lowest two bits.
pub(crate) fn decode(word: u32, pc: u32) -> Option<Op> {
    if length(word as u8) == 4 {
        return pie::decode(word, 4);
    }
    let w = Word(word & if length(word as u8) == 2 { 0xFFFF } else { 0xFF_FFFF });
    let (r, s, t) = (w.r(), w.s(), w.t());
    Some(match word & 15 {
        0 => return qrst(w).or_else(|| pie::decode(w.0, 3)),
        1 => {
            // counts back from the end of the instruction, rounded up to a word
            let offset = 0xFFFC_0000 | ((w.0 >> 8) << 2);
            let base = ((pc & 3) + 3) & !3;
            Op::new(Kind::L32r, t, 0, 0, base.wrapping_sub(pc & 3).wrapping_add(offset))
        }
        2 => match r {
            0 => w.memory(Kind::L8ui, w.imm8()),
            1 => w.memory(Kind::L16ui, w.imm8() * 2),
            2 => w.memory(Kind::L32i, w.imm8() * 4),
            4 => w.memory(Kind::S8i, w.imm8()),
            5 => w.memory(Kind::S16i, w.imm8() * 2),
            6 => w.memory(Kind::S32i, w.imm8() * 4),
            9 => w.memory(Kind::L16si, w.imm8() * 2),
            10 => Op::new(Kind::Movi, t, 0, 0, sign_extend((s << 8) | w.imm8(), 12)),
            11 => w.memory(Kind::L32ai, w.imm8() * 4),
            12 => w.memory(Kind::Addi, sign_extend(w.imm8(), 8)),
            13 => w.memory(Kind::Addmi, sign_extend(w.imm8(), 8) << 8),
            14 => w.memory(Kind::S32c1i, w.imm8() * 4),
            15 => w.memory(Kind::S32ri, w.imm8() * 4),
            _ => return None,
        },
        3 => match r {
            0 => w.memory(Kind::Lsi, w.imm8() * 4),
            4 => w.memory(Kind::Ssi, w.imm8() * 4),
            8 => w.memory(Kind::Lsip, w.imm8() * 4),
            12 => w.memory(Kind::Ssip, w.imm8() * 4),
            _ => return None,
        },
        4 => return mac16(w).or_else(|| pie::decode(w.0, 3)),
        5 => {
            let kinds = [Kind::Call0, Kind::Call4, Kind::Call8, Kind::Call12];
            let window = t & 3;
            let offset = (sign_extend(w.0 >> 6, 18) << 2).wrapping_add(4).wrapping_sub(pc & 3);
            Op::new(kinds[window as usize], window * 4, 0, 0, offset)
        }
        6 => return si(w),
        7 => {
            let bit = ((r & 1) << 4) | t;
            match r {
                0 => w.branch(Kind::Bnone, t),
                1 => w.branch(Kind::Beq, t),
                2 => w.branch(Kind::Blt, t),
                3 => w.branch(Kind::Bltu, t),
                4 => w.branch(Kind::Ball, t),
                5 => w.branch(Kind::Bbc, t),
                6 | 7 => w.branch(Kind::Bbci, bit),
                8 => w.branch(Kind::Bany, t),
                9 => w.branch(Kind::Bne, t),
                10 => w.branch(Kind::Bge, t),
                11 => w.branch(Kind::Bgeu, t),
                12 => w.branch(Kind::Bnall, t),
                13 => w.branch(Kind::Bbs, t),
                _ => w.branch(Kind::Bbsi, bit),
            }
        }
        8 => w.memory(Kind::L32i, r * 4),
        9 => w.memory(Kind::S32i, r * 4),
        10 => w.abc(Kind::Add),
        // adding zero would be useless, so that stands for -1
        11 => Op::new(Kind::Addi, r, s, 0, if t == 0 { u32::MAX } else { t }),
        12 => {
            let imm = ((t & 7) << 4) | r;
            match t >> 2 {
                // -32 to 95
                0 | 1 => Op::new(Kind::Movi, s, 0, 0, if imm >= 96 { imm.wrapping_sub(128) } else { imm }),
                2 => Op::new(Kind::Beqz, 0, s, 0, (imm & 63) + 4),
                _ => Op::new(Kind::Bnez, 0, s, 0, (imm & 63) + 4),
            }
        }
        _ => match (r, t) {
            (0, _) => w.ts(Kind::Mov),
            (15, 0) => Op::new(Kind::Ret, 0, 0, 0, 0),
            (15, 1) => Op::new(Kind::Retw, 0, 0, 0, 0),
            (15, 2) => Op::new(Kind::BreakN, 0, 0, 0, s),
            (15, 3) if s == 0 => Op::new(Kind::Nop, 0, 0, 0, 0),
            (15, 6) if s == 0 => Op::ILLEGAL,
            _ => return None,
        },
    })
}

/// op0 = 0
fn qrst(w: Word) -> Option<Op> {
    let (r, s, t) = (w.r(), w.s(), w.t());
    Some(match (w.op1(), w.op2()) {
        (0, 0) => return st0(w),
        (0, 1) => w.abc(Kind::And),
        (0, 2) => w.abc(Kind::Or),
        (0, 3) => w.abc(Kind::Xor),
        (0, 4) => match (r, t) {
            (0, 0) => Op::new(Kind::Ssr, 0, s, 0, 0),
            (1, 0) => Op::new(Kind::Ssl, 0, s, 0, 0),
            (2, 0) => Op::new(Kind::Ssa8l, 0, s, 0, 0),
            (3, 0) => Op::new(Kind::Ssa8b, 0, s, 0, 0),
            (4, 0 | 1) => Op::new(Kind::Ssai, 0, 0, 0, (t << 4) | s),
            (6, _) => w.ts(Kind::Rer),
            (7, _) => w.ts(Kind::Wer),
            (8, _) if s == 0 => Op::new(Kind::Rotw, 0, 0, 0, sign_extend(t, 4)),
            (14, _) => w.ts(Kind::Nsa),
            (15, _) => w.ts(Kind::Nsau),
            _ => return None,
        },
        (0, 5) => match (r, t) {
            (3, _) => w.ts(Kind::Ritlb0),
            (4, 0) => Op::new(Kind::Iitlb, 0, s, 0, 0),
            (5, _) => w.ts(Kind::Pitlb),
            (6, _) => w.ts(Kind::Witlb),
            (7, _) => w.ts(Kind::Ritlb1),
            (11, _) => w.ts(Kind::Rdtlb0),
            (12, 0) => Op::new(Kind::Idtlb, 0, s, 0, 0),
            (13, _) => w.ts(Kind::Pdtlb),
            (14, _) => w.ts(Kind::Wdtlb),
            (15, _) => w.ts(Kind::Rdtlb1),
            _ => return None,
        },
        (0, 6) => match s {
            0 => w.rt(Kind::Neg),
            1 => w.rt(Kind::Abs),
            _ => return None,
        },
        (0, 8) => w.abc(Kind::Add),
        (0, 9) => w.abc(Kind::Addx2),
        (0, 10) => w.abc(Kind::Addx4),
        (0, 11) => w.abc(Kind::Addx8),
        (0, 12) => w.abc(Kind::Sub),
        (0, 13) => w.abc(Kind::Subx2),
        (0, 14) => w.abc(Kind::Subx4),
        (0, 15) => w.abc(Kind::Subx8),
        // the field holds 32 less the amount
        (1, high @ (0 | 1)) => Op::new(Kind::Slli, r, s, 0, 32 - ((high << 4) | t)),
        (1, high @ (2 | 3)) => Op::new(Kind::Srai, r, t, 0, ((high & 1) << 4) | s),
        (1, 4) => Op::new(Kind::Srli, r, t, 0, s),
        (1, 6) => return special(w, Kind::Xsr),
        (1, 8) => w.abc(Kind::Src),
        (1, 9) if s == 0 => w.rt(Kind::Srl),
        (1, 10) if t == 0 => w.rs(Kind::Sll),
        (1, 11) if s == 0 => w.rt(Kind::Sra),
        (1, 12) => w.abc(Kind::Mul16u),
        (1, 13) => w.abc(Kind::Mul16s),
        (1, 15) => match (r, t) {
            (14, 0) => Op::new(Kind::Rfdo, 0, 0, 0, s),
            (14, 1) => Op::new(Kind::Rfdd, 0, 0, 0, 0),
            _ => return None,
        },
        (2, 0) => w.abc(Kind::Andb),
        (2, 1) => w.abc(Kind::Andbc),
        (2, 2) => w.abc(Kind::Orb),
        (2, 3) => w.abc(Kind::Orbc),
        (2, 4) => w.abc(Kind::Xorb),
        (2, 6) => w.abc(Kind::Saltu),
        (2, 7) => w.abc(Kind::Salt),
        (2, 8) => w.abc(Kind::Mull),
        (2, 10) => w.abc(Kind::Muluh),
        (2, 11) => w.abc(Kind::Mulsh),
        (2, 12) => w.abc(Kind::Quou),
        (2, 13) => w.abc(Kind::Quos),
        (2, 14) => w.abc(Kind::Remu),
        (2, 15) => w.abc(Kind::Rems),
        (3, 0) => return special(w, Kind::Rsr),
        (3, 1) => return special(w, Kind::Wsr),
        (3, 2) => Op::new(Kind::Sext, r, s, 0, t + 7),
        (3, 3) => Op::new(Kind::Clamps, r, s, 0, t + 7),
        (3, 4) => w.abc(Kind::Min),
        (3, 5) => w.abc(Kind::Max),
        (3, 6) => w.abc(Kind::Minu),
        (3, 7) => w.abc(Kind::Maxu),
        (3, 8) => w.abc(Kind::Moveqz),
        (3, 9) => w.abc(Kind::Movnez),
        (3, 10) => w.abc(Kind::Movltz),
        (3, 11) => w.abc(Kind::Movgez),
        (3, 12) => w.abc(Kind::Movf),
        (3, 13) => w.abc(Kind::Movt),
        (3, 14) if user_register((s << 4) | t) => Op::new(Kind::Rur, r, 0, 0, (s << 4) | t),
        (3, 15) if user_register(w.special()) => Op::new(Kind::Wur, t, 0, 0, w.special()),
        (op1 @ (4 | 5), bits) => Op::new(Kind::Extui, r, t, ((op1 & 1) << 4) | s, (2 << bits) - 1),
        (8, 0) => w.abc(Kind::Lsx),
        (8, 1) => w.abc(Kind::Lsxp),
        (8, 4) => w.abc(Kind::Ssx),
        (8, 5) => w.abc(Kind::Ssxp),
        // 0 to 15 stand for -64 to -4
        (9, 0) => w.memory(Kind::L32e, (r * 4).wrapping_sub(64)),
        (9, 4) => w.memory(Kind::S32e, (r * 4).wrapping_sub(64)),
        (9, 5) => w.memory(Kind::S32nb, r * 4),
        (10, _) => return float(w),
        (11, 1) => w.abc(Kind::UnS),
        (11, 2) => w.abc(Kind::OeqS),
        (11, 3) => w.abc(Kind::UeqS),
        (11, 4) => w.abc(Kind::OltS),
        (11, 5) => w.abc(Kind::UltS),
        (11, 6) => w.abc(Kind::OleS),
        (11, 7) => w.abc(Kind::UleS),
        (11, 8) => w.abc(Kind::MoveqzS),
        (11, 9) => w.abc(Kind::MovnezS),
        (11, 10) => w.abc(Kind::MovltzS),
        (11, 11) => w.abc(Kind::MovgezS),
        (11, 12) => w.abc(Kind::MovfS),
        (11, 13) => w.abc(Kind::MovtS),
        _ => return None,
    })
}

/// op0, op1 and op2 = 0
fn st0(w: Word) -> Option<Op> {
    let (r, s, t) = (w.r(), w.s(), w.t());
    let plain = |kind| Op::new(kind, 0, 0, 0, 0);
    Some(match (r, t) {
        (0, 0) if s == 0 => Op::ILLEGAL,
        (0, 8) => plain(Kind::Ret),
        (0, 9) => plain(Kind::Retw),
        (0, 10) => Op::new(Kind::Jx, 0, s, 0, 0),
        (0, 12) => Op::new(Kind::Callx0, 0, s, 0, 0),
        (0, 13) => Op::new(Kind::Callx4, 4, s, 0, 0),
        (0, 14) => Op::new(Kind::Callx8, 8, s, 0, 0),
        (0, 15) => Op::new(Kind::Callx12, 12, s, 0, 0),
        (1, _) => w.ts(Kind::Movsp),
        (2, 0) if s == 0 => plain(Kind::Isync),
        (2, 1) if s == 0 => plain(Kind::Rsync),
        (2, 2) if s == 0 => plain(Kind::Esync),
        (2, 3) if s == 0 => plain(Kind::Dsync),
        (2, 8) if s == 0 => plain(Kind::Excw),
        (2, 12) if s == 0 => plain(Kind::Memw),
        (2, 13) if s == 0 => plain(Kind::Extw),
        (2, 15) if s == 0 => plain(Kind::Nop),
        (3, 0) => match s {
            0 => plain(Kind::Rfe),
            2 => plain(Kind::Rfde),
            4 => plain(Kind::Rfwo),
            5 => plain(Kind::Rfwu),
            _ => return None,
        },
        (3, 1) => Op::new(Kind::Rfi, 0, 0, 0, s),
        (4, _) => Op::new(Kind::Break, 0, 0, 0, (s << 4) | t),
        (5, 0) => match s {
            0 => plain(Kind::Syscall),
            1 => plain(Kind::Simcall),
            _ => return None,
        },
        (6, _) => Op::new(Kind::Rsil, t, 0, 0, s),
        (7, 0) => Op::new(Kind::Waiti, 0, 0, 0, s),
        (7, 14) => Op::new(Kind::Lddr32p, 0, s, 0, 0),
        (7, 15) => Op::new(Kind::Sddr32p, 0, s, 0, 0),
        (8, _) => Op::new(Kind::Any4, t, s & !3, 0, 0),
        (9, _) => Op::new(Kind::All4, t, s & !3, 0, 0),
        (10, _) => Op::new(Kind::Any8, t, s & !7, 0, 0),
        (11, _) => Op::new(Kind::All8, t, s & !7, 0, 0),
        _ => return None,
    })
}

/// op1 = 10: floating point arithmetic
fn float(w: Word) -> Option<Op> {
    let (r, s, t) = (w.r(), w.s(), w.t());
    let scaled = |kind| Op::new(kind, r, s, 0, t);
    Some(match w.op2() {
        0 => w.abc(Kind::AddS),
        1 => w.abc(Kind::SubS),
        2 => w.abc(Kind::MulS),
        4 => w.abc(Kind::MaddS),
        5 => w.abc(Kind::MsubS),
        6 => w.abc(Kind::MaddnS),
        7 => w.abc(Kind::DivnS),
        8 => scaled(Kind::RoundS),
        9 => scaled(Kind::TruncS),
        10 => scaled(Kind::FloorS),
        11 => scaled(Kind::CeilS),
        12 => scaled(Kind::FloatS),
        13 => scaled(Kind::UfloatS),
        14 => scaled(Kind::UtruncS),
        15 => match t {
            0 => w.rs(Kind::MovS),
            1 => w.rs(Kind::AbsS),
            3 => Op::new(Kind::ConstS, r, 0, 0, s),
            4 => w.rs(Kind::Rfr),
            5 => w.rs(Kind::Wfr),
            6 => w.rs(Kind::NegS),
            7 => w.rs(Kind::Div0S),
            8 => w.rs(Kind::Recip0S),
            9 => w.rs(Kind::Sqrt0S),
            10 => w.rs(Kind::Rsqrt0S),
            11 => w.rs(Kind::Nexp01S),
            12 => w.rs(Kind::MksadjS),
            13 => w.rs(Kind::MkdadjS),
            14 => w.rs(Kind::AddexpS),
            15 => w.rs(Kind::AddexpmS),
            _ => return None,
        },
        _ => return None,
    })
}

/// op0 = 6: jumps, branches with a 12-bit displacement, comparisons with constants, loops, ENTRY
fn si(w: Word) -> Option<Op> {
    let (r, s) = (w.r(), w.s());
    let zero = |kind| Op::new(kind, 0, s, 0, sign_extend(w.0 >> 12, 12).wrapping_add(4));
    let constant = |kind| w.branch(kind, r);
    // the end of a loop can only lie ahead
    let start_loop = |kind| Op::new(kind, 0, s, 0, w.imm8() + 4);
    Some(match w.t() {
        0 | 4 | 8 | 12 => Op::new(Kind::J, 0, 0, 0, sign_extend(w.0 >> 6, 18).wrapping_add(4)),
        1 => zero(Kind::Beqz),
        5 => zero(Kind::Bnez),
        9 => zero(Kind::Bltz),
        13 => zero(Kind::Bgez),
        2 => constant(Kind::Beqi),
        6 => constant(Kind::Bnei),
        10 => constant(Kind::Blti),
        14 => constant(Kind::Bgei),
        3 => Op::new(Kind::Entry, 0, s, 0, (w.0 >> 12) * 8),
        11 => constant(Kind::Bltui),
        15 => constant(Kind::Bgeui),
        _ => match r {
            0 => w.branch(Kind::Bf, 0),
            1 => w.branch(Kind::Bt, 0),
            8 => start_loop(Kind::Loop),
            9 => start_loop(Kind::Loopnez),
            10 => start_loop(Kind::Loopgtz),
            _ => return None,
        },
    })
}

/// op0 = 4: 16-bit multiply and accumulate, unless it belongs to the vector extension. Bits 23:20 say where the
/// factors come from and whether a load goes with it.
fn mac16(w: Word) -> Option<Op> {
    let (op1, r, s, t) = (w.op1(), w.r(), w.s(), w.t());
    // 0 to 3: UMUL, MUL, MULA, MULS
    let operation = op1 >> 2;
    let my_ok = t & 0b1011 == 0; // M2 or M3 in bit 6
    let mx_ok = r & 0b1011 == 0; // M0 or M1 in bit 14
    let valid = match w.op2() {
        // .LDINC and .LDDEC exist for MULA only; the load goes to M0..M3 in bits 13:12
        0 | 1 => operation == 2 && my_ok && r & 8 == 0,
        4 | 5 => operation == 2 && r & 8 == 0,
        2 => operation != 0 && my_ok && mx_ok && s == 0,
        3 => operation != 0 && my_ok && r == 0,
        6 => operation != 0 && mx_ok && s == 0,
        7 => r == 0,
        // LDINC and LDDEC alone
        8 | 9 => op1 == 0 && t == 0 && r & 0b1100 == 0,
        _ => false,
    };
    valid.then_some(Op::new(Kind::Mac16, 0, s, t, w.0))
}

/// RSR, WSR and XSR of a register that exists and allows it.
fn special(w: Word, kind: Kind) -> Option<Op> {
    let number = w.special() as u8;
    let exists = match number {
        sr::PRID | sr::CONFIGID1 => kind == Kind::Rsr,
        sr::INTERRUPT | sr::CONFIGID0 => kind != Kind::Xsr,
        sr::INTCLEAR | sr::MMID => kind == Kind::Wsr,
        _ => sr::name(number).is_some(),
    };
    let kind = if kind == Kind::Rsr && number == sr::CCOUNT { Kind::RsrCcount } else { kind };
    exists.then_some(Op::new(kind, w.t(), 0, 0, number.into()))
}

fn user_register(number: u32) -> bool {
    sr::user_name(number as u8).is_some()
}

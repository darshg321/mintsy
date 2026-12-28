//! From words of the flash to operations, DS40002198 chapter 6.
use crate::Shape;

/// What an operation does. `d`, `r` and `k` of [`Op`] are the operands under the names of the manual.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub(crate) enum Code {
    #[default]
    Nop,
    Add,
    Adc,
    Sub,
    Sbc,
    Cp,
    Cpc,
    Cpse,
    And,
    Or,
    Eor,
    Mov,
    Movw,
    Cpi,
    Subi,
    Sbci,
    Andi,
    Ori,
    Ldi,
    Com,
    Neg,
    Swap,
    Inc,
    Dec,
    Asr,
    Lsr,
    Ror,
    Adiw,
    Sbiw,
    Mul,
    Muls,
    Mulsu,
    Fmul,
    Fmuls,
    Fmulsu,
    /// Address `k`.
    Lds,
    Sts,
    /// Pointer in `r`, plus `k`.
    Ld,
    St,
    LdInc,
    StInc,
    LdDec,
    StDec,
    Push,
    Pop,
    /// `k` bit 0: Z counts up; bit 1: with RAMPZ.
    Lpm,
    Spm,
    In,
    Out,
    /// Bit `r` of register `k`.
    Sbi,
    Cbi,
    Sbic,
    Sbis,
    Sbrc,
    Sbrs,
    /// 0xFFFF, a word that nobody has programmed: `Sbrs` with R31 and bit 7.
    Erased,
    Bst,
    Bld,
    /// SREG bits `d` set or cleared.
    Bset,
    Bclr,
    /// Goes to `k` if one of the bits `d` is set, or if it is clear.
    Brbs,
    Brbc,
    /// BRNE at the end of a loop that does nothing but count down, see `Cpu::delay`. `r` is the number of its other words.
    Delay,
    Jmp,
    Rjmp,
    Call,
    Rcall,
    Ijmp,
    Icall,
    Eijmp,
    Eicall,
    Ret,
    Reti,
    Sleep,
    Wdr,
    /// The word `k` is no instruction of this chip.
    Odd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Op {
    pub code: Code,
    pub d: u8,
    pub r: u8,
    /// Words.
    pub len: u8,
    pub k: u32,
}

/// The longest loop body that `Code::Delay` knows: a counter of four bytes.
pub(crate) const LONGEST_DELAY: u32 = 4;

const X: u8 = 26;
const Y: u8 = 28;
const Z: u8 = 30;

/// `word(n)` is the word `n` places after the instruction, which is at `at`.
pub(crate) fn decode(shape: &Shape, word: impl Fn(i32) -> u16, at: u32) -> Op {
    #[allow(clippy::enum_glob_use)] // a table of them
    use Code::*;
    let w = word(0);
    let op = |code, d: u16, r: u16, k: u32| Op { code, d: d as u8, r: r as u8, len: 1, k };
    let long = |code, d: u16, k: u32| Op { len: 2, ..op(code, d, 0, k) };
    let wrap = |target: i32| target as u32 & (shape.flash_words - 1);
    let (d5, r5) = (w >> 4 & 31, w & 15 | w >> 5 & 16);
    let (d_high, k8) = (16 | w >> 4 & 15, u32::from(w & 15 | w >> 4 & 0xF0));
    let bit = 1 << (w & 7);
    let two = |code| op(code, d5, r5, 0);
    let immediate = |code| op(code, d_high, 0, k8);
    let odd = op(Odd, 0, 0, u32::from(w));
    let if_mul = |good: Op| if shape.mul { good } else { odd };
    match w >> 12 {
        0 => match w >> 10 {
            0 => match w >> 8 {
                0 if w == 0 => op(Nop, 0, 0, 0),
                1 => op(Movw, (w >> 4 & 15) * 2, (w & 15) * 2, 0),
                2 => if_mul(op(Muls, d_high, 16 | w & 15, 0)),
                3 => {
                    let code = [Mulsu, Fmul, Fmuls, Fmulsu][usize::from(w >> 6 & 2 | w >> 3 & 1)];
                    if_mul(op(code, 16 | w >> 4 & 7, 16 | w & 7, 0))
                }
                _ => odd,
            },
            1 => two(Cpc),
            2 => two(Sbc),
            _ => two(Add),
        },
        1 => two([Cpse, Cp, Sub, Adc][usize::from(w >> 10 & 3)]),
        2 => two([And, Eor, Or, Mov][usize::from(w >> 10 & 3)]),
        3 => immediate(Cpi),
        4 => immediate(Sbci),
        5 => immediate(Subi),
        6 => immediate(Ori),
        7 => immediate(Andi),
        8 | 10 => {
            let q = u32::from(w & 7 | w >> 7 & 0x18 | w >> 8 & 0x20);
            let pointer = u16::from(if w & 8 != 0 { Y } else { Z });
            op(if w >> 9 & 1 != 0 { St } else { Ld }, d5, pointer, q)
        }
        9 => match w >> 8 & 15 {
            0..=3 => {
                let store = w >> 9 & 1 != 0;
                let pointer = |load, save, r: u8| op(if store { save } else { load }, d5, u16::from(r), 0);
                match w & 15 {
                    0 => long(if store { Sts } else { Lds }, d5, u32::from(word(1))),
                    1 => pointer(LdInc, StInc, Z),
                    2 => pointer(LdDec, StDec, Z),
                    n @ (4 | 5) if !store => op(Lpm, d5, 0, u32::from(n & 1)),
                    n @ (6 | 7) if !store && shape.rampz_mask != 0 => op(Lpm, d5, 0, u32::from(n & 1) | 2),
                    9 => pointer(LdInc, StInc, Y),
                    10 => pointer(LdDec, StDec, Y),
                    12 => pointer(Ld, St, X),
                    13 => pointer(LdInc, StInc, X),
                    14 => pointer(LdDec, StDec, X),
                    15 => op(if store { Push } else { Pop }, d5, 0, 0),
                    _ => odd,
                }
            }
            4 | 5 => match w & 15 {
                0 => op(Com, d5, 0, 0),
                1 => op(Neg, d5, 0, 0),
                2 => op(Swap, d5, 0, 0),
                3 => op(Inc, d5, 0, 0),
                5 => op(Asr, d5, 0, 0),
                6 => op(Lsr, d5, 0, 0),
                7 => op(Ror, d5, 0, 0),
                10 => op(Dec, d5, 0, 0),
                n @ 12..=15 if shape.has_jmp() => {
                    let high = u32::from(w >> 3 & 0x3E | w & 1) << 16;
                    long(if n < 14 { Jmp } else { Call }, 0, wrap((high | u32::from(word(1))) as i32))
                }
                _ => match w {
                    0x9409 => op(Ijmp, 0, 0, 0),
                    0x9509 => op(Icall, 0, 0, 0),
                    0x9419 if shape.eind_mask != 0 => op(Eijmp, 0, 0, 0),
                    0x9519 if shape.eind_mask != 0 => op(Eicall, 0, 0, 0),
                    0x9508 => op(Ret, 0, 0, 0),
                    0x9518 => op(Reti, 0, 0, 0),
                    0x9588 => op(Sleep, 0, 0, 0),
                    // without a debugger BREAK is a NOP
                    0x9598 => op(Nop, 0, 0, 0),
                    0x95A8 => op(Wdr, 0, 0, 0),
                    0x95C8 => op(Lpm, 0, 0, 0),
                    0x95D8 if shape.rampz_mask != 0 => op(Lpm, 0, 0, 2),
                    0x95E8 => op(Spm, 0, 0, 0),
                    _ if w & 0xFF8F == 0x9408 => op(Bset, 1 << (w >> 4 & 7), 0, 0),
                    _ if w & 0xFF8F == 0x9488 => op(Bclr, 1 << (w >> 4 & 7), 0, 0),
                    _ => odd,
                },
            },
            n @ (6 | 7) => op(if n == 6 { Adiw } else { Sbiw }, 24 + (w >> 3 & 6), 0, u32::from(w & 15 | w >> 2 & 0x30)),
            n @ 8..=11 => {
                let code = [Cbi, Sbic, Sbi, Sbis][usize::from(n - 8)];
                op(code, bit, w & 7, u32::from(0x20 + (w >> 3 & 31)))
            }
            _ => if_mul(two(Mul)),
        },
        11 => {
            let address = u32::from(0x20 + (w & 15 | w >> 5 & 0x30));
            op(if w >> 11 & 1 != 0 { Out } else { In }, d5, 0, address)
        }
        n @ (12 | 13) => {
            let offset = i32::from((w << 4).cast_signed() >> 4);
            op(if n == 12 { Rjmp } else { Rcall }, 0, 0, wrap(at as i32 + 1 + offset))
        }
        14 => immediate(Ldi),
        _ => {
            if w == 0xFFFF {
                return op(Erased, 0, 0, 0);
            }
            if w >> 11 & 1 != 0 {
                // bit 3 is not looked at, so an erased word is SBRS R31, 7
                return op([Bld, Bst, Sbrc, Sbrs][usize::from(w >> 9 & 3)], d5, bit, 0);
            }
            let offset = i32::from((w << 6).cast_signed() >> 9);
            let target = wrap(at as i32 + 1 + offset);
            if w & 0xFC07 == 0xF401 && (-5..=-2).contains(&offset) && counts_down(&word, offset + 1) {
                return op(Delay, 2, (-1 - offset) as u16, target);
            }
            op(if w >> 10 & 1 != 0 { Brbc } else { Brbs }, bit, 0, target)
        }
    }
}

/// The words from `start` up to the branch only count a number down by one: DEC, SBIW, or SUBI and SBCI for each further byte.
fn counts_down(word: impl Fn(i32) -> u16, start: i32) -> bool {
    let first = word(start);
    if start == -1 {
        // DEC, SBIW with 1, SUBI with 1
        return first & 0xFE0F == 0x940A || first & 0xFFCF == 0x9701 || first & 0xFF0F == 0x5001;
    }
    first & 0xFF0F == 0x5001
        && (start + 1..0).all(|n| {
            let register = |n| word(n) >> 4 & 15;
            word(n) & 0xFF0F == 0x4000 && (start..n).all(|m| register(m) != register(n))
        })
}

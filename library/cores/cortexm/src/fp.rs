//! FPU instructions on top of host floats, with `softfloat` for everything the host does differently.

use crate::Arch;
use crate::cpu::Cpu;
use crate::softfloat::{Env, FZ};

const EXPONENT: u32 = 0x7F80_0000;

/// Not zero, denormal, infinite or NaN, and not the smallest normal number either, which may be the result of
/// rounding up a denormal. Such a result can only have raised the inexact flag.
#[inline(always)]
const fn is_ordinary(bits: u32) -> bool {
    (bits << 1).wrapping_sub(0x0100_0001) < 0xFF00_0000 - 0x0100_0001
}

#[inline(always)]
const fn is_zero(bits: u32) -> bool {
    bits << 1 == 0
}

impl<A: Arch> Cpu<A> {
    /// Run an operation in software, updating the exception flags.
    #[cold]
    #[inline(never)]
    pub(crate) fn fp_soft(&mut self, operation: impl FnOnce(&mut Env, u32, u32) -> u32, a: u32, b: u32) -> u32 {
        let mut env = Env { fpscr: self.fpscr };
        let result = operation(&mut env, a, b);
        self.fpscr = env.fpscr;
        self.update_fp_host();
        result
    }

    /// Sums that come out zero or denormal are exact, so only overflow and NaN need care.
    #[inline(always)]
    pub(crate) fn fp_add(&mut self, a: u32, b: u32) -> u32 {
        let result = (f32::from_bits(a) + f32::from_bits(b)).to_bits();
        if self.fp_host && result & EXPONENT != EXPONENT { result } else { self.fp_soft(Env::add, a, b) }
    }

    #[inline(always)]
    pub(crate) fn fp_sub(&mut self, a: u32, b: u32) -> u32 {
        let result = (f32::from_bits(a) - f32::from_bits(b)).to_bits();
        if self.fp_host && result & EXPONENT != EXPONENT { result } else { self.fp_soft(Env::sub, a, b) }
    }

    #[inline(always)]
    pub(crate) fn fp_mul(&mut self, a: u32, b: u32) -> u32 {
        let result = (f32::from_bits(a) * f32::from_bits(b)).to_bits();
        let exact_zero = is_zero(result) && (is_zero(a) || is_zero(b));
        if self.fp_host && (is_ordinary(result) || exact_zero) { result } else { self.fp_soft(Env::mul, a, b) }
    }

    #[inline(always)]
    pub(crate) fn fp_div(&mut self, a: u32, b: u32) -> u32 {
        let result = (f32::from_bits(a) / f32::from_bits(b)).to_bits();
        if self.fp_host && is_ordinary(result) { result } else { self.fp_soft(Env::div, a, b) }
    }

    #[inline(always)]
    pub(crate) fn fp_sqrt(&mut self, a: u32) -> u32 {
        let result = f32::from_bits(a).sqrt().to_bits();
        if self.fp_host && is_ordinary(result) { result } else { self.fp_soft(|env, a, _| env.sqrt(a), a, 0) }
    }

    /// `addend + a * b`, rounded once.
    #[inline(always)]
    pub(crate) fn fp_mul_add(&mut self, addend: u32, a: u32, b: u32) -> u32 {
        let wide = |bits: u32| f64::from(f32::from_bits(bits));
        // The product is exact in double precision. Rounding the sum twice only goes wrong when the first
        // rounding lands exactly between two floats.
        let sum = wide(a) * wide(b) + wide(addend);
        let halfway = sum.to_bits() & 0x1FFF_FFFF == 0x1000_0000;
        let result = (sum as f32).to_bits();
        if self.fp_host && is_ordinary(result) && !halfway {
            result
        } else {
            self.fp_soft(|env, a, b| env.mul_add(addend, a, b), a, b)
        }
    }

    #[inline(always)]
    pub(crate) fn fp_compare(&mut self, a: u32, b: u32, signal_quiet: bool) {
        let (x, y) = (f32::from_bits(a), f32::from_bits(b));
        self.fp_flags = if self.fpscr & FZ != 0 || x.is_nan() || y.is_nan() {
            self.fp_soft(|env, a, b| env.compare(a, b, signal_quiet), a, b)
        } else if x == y {
            0b0110 << 28
        } else if x < y {
            0b1000 << 28
        } else {
            0b0010 << 28
        };
    }

    /// VMRS, VMSR, moves of register pairs, VCVTR, half precision and fixed point conversions.
    #[inline(never)]
    pub(crate) fn fp_other(&mut self, raw: u32) {
        let rt = ((raw >> 12) & 15) as usize;
        let sd = ((raw >> 11) & 0x1E | (raw >> 22) & 1) as usize;
        let sm = ((raw << 1) & 0x1E | (raw >> 5) & 1) as usize;
        if (raw >> 24) & 15 == 12 {
            // VMOV of two core registers and two S registers, or one D register
            let first = if (raw >> 8) & 1 == 1 { sm & !1 } else { sm };
            let core = [rt, ((raw >> 16) & 15) as usize];
            for (offset, register) in core.into_iter().enumerate() {
                let single = &mut self.s[(first + offset) % 32];
                if (raw >> 20) & 1 == 1 {
                    self.r[register] = *single;
                } else {
                    *single = self.r[register];
                }
            }
            return;
        }
        if (raw >> 4) & 1 == 1 {
            if (raw >> 20) & 1 == 1 {
                self.r[rt] = self.fpscr | self.fp_flags;
            } else {
                self.set_fpscr(self.r[rt]);
            }
            return;
        }
        let top = (raw >> 7) & 1 == 1;
        let opcode = (raw >> 16) & 15;
        self.s[sd] = match opcode {
            2 => {
                let half = if top { self.s[sm] >> 16 } else { self.s[sm] } as u16;
                self.fp_soft(|env, _, _| env.half_to_float(half), 0, 0)
            }
            3 => {
                let half = self.fp_soft(|env, a, _| env.float_to_half(a).into(), self.s[sm], 0);
                if top { self.s[sd] & 0xFFFF | (half << 16) } else { self.s[sd] & 0xFFFF_0000 | half }
            }
            12 | 13 => self.fp_soft(|env, a, _| env.float_to_fixed(a, 32, 0, opcode == 12, top), self.s[sm], 0),
            _ => self.convert_fixed(raw, self.s[sd]),
        };
    }

    /// VCVT between floating and fixed point, in place. A7.7.228.
    fn convert_fixed(&mut self, raw: u32, value: u32) -> u32 {
        let size = if (raw >> 7) & 1 == 1 { 32 } else { 16 };
        let unsigned = (raw >> 16) & 1 == 1;
        // More fraction bits than bits is UNPREDICTABLE.
        let fraction = u32::saturating_sub(size, ((raw & 15) << 1) | (raw >> 5) & 1);
        if (raw >> 18) & 1 == 1 {
            return self.fp_soft(|env, a, _| env.float_to_fixed(a, size, fraction, unsigned, true), value, 0);
        }
        let integer = match (size, unsigned) {
            (16, true) => i64::from(value as u16),
            (16, false) => i64::from(value as i16),
            (_, true) => i64::from(value),
            (_, false) => i64::from(value as i32),
        };
        self.fp_soft(|env, _, _| env.fixed_to_float(integer, fraction, true), 0, 0)
    }
}

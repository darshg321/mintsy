//! The single precision floating point unit (coprocessor 0).
//!
//! Almost always the host's arithmetic gives the same result: when rounding to nearest, with normal numbers as the
//! result, and once the inexact flag is set, which happens with the first few operations and is hardly ever undone.
//! Everything else goes through `softfloat`.
//!
//! Division and square root are done in software with a sequence of about 20 instructions (`__divsf3`, `sqrtf`): a first
//! guess (DIV0.S, SQRT0.S), a few iterations with MADDN.S on numbers with the exponent taken off (NEXP01.S), and at the end
//! the exponent put back (MKDADJ.S, MKSADJ.S, ADDEXP.S, ADDEXPM.S) and a last rounding (DIVN.S). The formats in between
//! are not documented in public. So MKDADJ.S and MKSADJ.S, which see both operands, compute the correctly rounded
//! result with its flags here, ADDEXPM.S moves it to where DIVN.S leaves the result, and the guesses are zero. Whoever
//! follows the usual sequence gets what the hardware gives; the intermediate values are different.

use crate::cpu::Cpu;
use crate::op::{Kind, Op};
use crate::softfloat::{DIVIDE_BY_ZERO, Env, INEXACT, INFINITY, INVALID, Rounding, SIGN, is_nan};

/// Not zero, denormal, infinite or NaN, and not the smallest normal number, which may have been rounded up from a denormal.
#[inline(always)]
const fn is_ordinary(bits: u32) -> bool {
    (bits & !SIGN).wrapping_sub(0x0080_0001) < INFINITY - 0x0080_0001
}

impl Cpu {
    pub(crate) fn set_fcr(&mut self, value: u32) {
        self.fcr = value & 0x7F;
        self.update_fp_host();
    }

    pub(crate) fn set_fsr(&mut self, value: u32) {
        self.fsr = value & 0xF80;
        self.update_fp_host();
    }

    fn update_fp_host(&mut self) {
        self.fp_host = self.fcr & 3 == 0 && self.fsr & INEXACT != 0;
    }

    /// Do it exactly, and remember the flags.
    #[cold]
    #[inline(never)]
    fn soft(&mut self, operation: impl FnOnce(&mut Env) -> u32) -> u32 {
        let mut env = Env::new(self.fcr);
        let result = operation(&mut env);
        self.fsr |= env.flags;
        self.update_fp_host();
        result
    }

    #[inline(always)]
    pub(crate) fn fp_add(&mut self, a: u32, b: u32) -> u32 {
        let result = (f32::from_bits(a) + f32::from_bits(b)).to_bits();
        if self.fp_host && is_ordinary(result) { result } else { self.soft(|env| env.add(a, b)) }
    }

    #[inline(always)]
    pub(crate) fn fp_sub(&mut self, a: u32, b: u32) -> u32 {
        let result = (f32::from_bits(a) - f32::from_bits(b)).to_bits();
        if self.fp_host && is_ordinary(result) { result } else { self.soft(|env| env.sub(a, b)) }
    }

    #[inline(always)]
    pub(crate) fn fp_mul(&mut self, a: u32, b: u32) -> u32 {
        let result = (f32::from_bits(a) * f32::from_bits(b)).to_bits();
        if self.fp_host && is_ordinary(result) { result } else { self.soft(|env| env.mul(a, b)) }
    }

    /// `sum + a * b`, rounded once; with `subtract` `sum - a * b`.
    #[inline(always)]
    pub(crate) fn fp_mul_add(&mut self, sum: u32, a: u32, b: u32, subtract: bool) -> u32 {
        if let Some(result) = fused(sum, a, b, subtract).filter(|_| self.fp_host) {
            return result;
        }
        self.soft(|env| env.mul_add(sum, a, b, subtract))
    }

    /// ROUND.S, TRUNC.S, FLOOR.S, CEIL.S and UTRUNC.S of `a * 2^scale`. The rounding mode in FCR does not matter.
    pub(crate) fn fp_to_int(&mut self, kind: Kind, a: u32, scale: u32) -> u32 {
        // exact, as is everything below
        let value = f64::from(f32::from_bits(a)) * f64::from(1u32 << (scale & 15));
        let (low, high) = if kind == Kind::UtruncS { (0, i64::from(u32::MAX)) } else { (i32::MIN.into(), i32::MAX.into()) };
        if is_nan(a) {
            self.fsr |= INVALID;
            return high as u32;
        }
        // far beyond what matters, but room for the rounding
        let whole = (value as i64).clamp(-(1 << 40), 1 << 40);
        let rest = value - whole as f64;
        let rounded = match kind {
            Kind::RoundS if rest.abs() > 0.5 || rest.abs() == 0.5 && whole & 1 != 0 => whole + rest.signum() as i64,
            Kind::FloorS if rest < 0.0 => whole - 1,
            Kind::CeilS if rest > 0.0 => whole + 1,
            _ => whole,
        };
        if (low..=high).contains(&rounded) {
            if rest != 0.0 {
                self.fsr |= INEXACT;
                self.update_fp_host();
            }
            return rounded as u32;
        }
        self.fsr |= INVALID;
        // UTRUNC.S gives negative results for negative numbers all the same
        rounded.clamp(i32::MIN.into(), high) as u32
    }

    /// FLOAT.S and UFLOAT.S: `a / 2^scale`
    pub(crate) fn fp_from_int(&mut self, kind: Kind, a: u32, scale: u32) -> u32 {
        let value = if kind == Kind::UfloatS { i64::from(a) } else { i64::from(a as i32) };
        if self.fp_host && value != 0 {
            return ((value as f64 / f64::from(1u32 << (scale & 15))) as f32).to_bits();
        }
        self.soft(|env| env.int_to_float(value, scale & 15))
    }

    #[inline(always)]
    pub(crate) fn fp_compare(&mut self, kind: Kind, a: u32, b: u32) -> bool {
        let (x, y) = (f32::from_bits(a), f32::from_bits(b));
        let unordered = x.is_nan() || y.is_nan();
        if unordered {
            // the two ordered ones that expect numbers complain about any NaN
            const QUIET: u32 = 1 << 22;
            let signalling = is_nan(a) && a & QUIET == 0 || is_nan(b) && b & QUIET == 0;
            if signalling || matches!(kind, Kind::OltS | Kind::OleS) {
                self.fsr |= INVALID;
            }
        }
        match kind {
            Kind::UnS => unordered,
            Kind::OeqS => x == y,
            Kind::UeqS => unordered || x == y,
            Kind::OltS => x < y,
            Kind::UltS => unordered || x < y,
            Kind::OleS => x <= y,
            _ => unordered || x <= y,
        }
    }

    /// The building blocks of division and square root. See the top of the file.
    #[inline(never)]
    pub(crate) fn fp_step(&mut self, op: Op) {
        let (to, from) = (usize::from(op.a & 15), usize::from(op.b & 15));
        let (old, a) = (self.f[to], self.f[from]);
        self.f[to] = match op.kind {
            Kind::ConstS => [0.0f32, 1.0, 2.0, 0.5][op.imm as usize & 3].to_bits(),
            // always to nearest, and without flags
            Kind::MaddnS => {
                let b = self.f[usize::from(op.c & 15)];
                fused(old, a, b, false).unwrap_or_else(|| Env { rounding: Rounding::Nearest, flags: 0 }.mul_add(old, a, b, false))
            }
            Kind::MkdadjS => self.soft(|env| env.div(a, old)),
            Kind::MksadjS => self.soft(|env| env.sqrt(a)),
            Kind::AddexpmS => a,
            Kind::AddexpS | Kind::DivnS => old,
            // these two are also used alone, for fast approximations (`__recipsf2`, `__rsqrtsf2`)
            Kind::Recip0S => self.approximate(a, f32::from_bits(a).recip()),
            Kind::Rsqrt0S => self.approximate(a, f32::from_bits(a).sqrt().recip()),
            // DIV0.S, SQRT0.S, NEXP01.S
            _ => 0,
        };
    }

    /// A first guess with a relative error below 2^-8. The hardware has a table, whose last bits are not known here.
    fn approximate(&mut self, a: u32, exact: f32) -> u32 {
        const CUT: u32 = 1 << 15;
        if exact.is_nan() {
            if !is_nan(a) {
                self.fsr |= INVALID;
            }
            return exact.to_bits();
        }
        if a & !SIGN == 0 {
            self.fsr |= DIVIDE_BY_ZERO;
        }
        let bits = exact.to_bits();
        if is_ordinary(bits) { (bits + CUT / 2) & !(CUT - 1) } else { bits }
    }
}

/// `sum + a * b` rounded to nearest, unless this simple way might be wrong. The product is exact in double precision; the
/// sum is rounded twice, which matters only if the first rounding ends exactly between two floats.
#[inline(always)]
fn fused(sum: u32, a: u32, b: u32, subtract: bool) -> Option<u32> {
    let product = f64::from(f32::from_bits(a)) * f64::from(f32::from_bits(b));
    let wide = f64::from(f32::from_bits(sum)) + if subtract { -product } else { product };
    let result = (wide as f32).to_bits();
    (wide.to_bits() & 0x1FFF_FFFF != 0x1000_0000 && is_ordinary(result)).then_some(result)
}

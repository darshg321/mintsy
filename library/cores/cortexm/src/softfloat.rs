//! IEEE 754 single precision the way the FPv4-SP does it: every rounding mode, flush to zero, default NaN and
//! the cumulative exception flags. DDI 0403E, A2.5 and the FP pseudocode in appendix D6.
//!
//! The hot path uses the host's floats; this handles whatever that cannot, and defines the right answer.

use corekit::float::{
    DEFAULT_NAN, Finite, INFINITY, QUIET, Rounding, SIGN, is_infinite, is_nan, is_signalling, is_zero, normalize, quotient, root,
    shift_right_jam, signed, unpack,
};
use std::cmp::Ordering;

/// Cumulative flag bits of the FPSCR.
pub(crate) const IOC: u32 = 1;
pub(crate) const DZC: u32 = 1 << 1;
pub(crate) const OFC: u32 = 1 << 2;
pub(crate) const UFC: u32 = 1 << 3;
pub(crate) const IXC: u32 = 1 << 4;
pub(crate) const IDC: u32 = 1 << 7;

pub(crate) const RMODE_SHIFT: u32 = 22;
pub(crate) const FZ: u32 = 1 << 24;
pub(crate) const DN: u32 = 1 << 25;
pub(crate) const AHP: u32 = 1 << 26;

/// The FPSCR while an operation runs: modes in, flags out.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Env {
    pub fpscr: u32,
}

impl Env {
    fn rounding(self) -> Rounding {
        match (self.fpscr >> RMODE_SHIFT) & 3 {
            0 => Rounding::Nearest,
            1 => Rounding::Up,
            2 => Rounding::Down,
            _ => Rounding::Zero,
        }
    }

    fn raise(&mut self, flags: u32) {
        self.fpscr |= flags;
    }

    fn invalid(&mut self) -> u32 {
        self.raise(IOC);
        DEFAULT_NAN
    }

    /// Input denormals become zero in flush-to-zero mode.
    fn flush(&mut self, bits: u32) -> u32 {
        if self.fpscr & FZ != 0 && bits & INFINITY == 0 && bits & !SIGN != 0 {
            self.raise(IDC);
            bits & SIGN
        } else {
            bits
        }
    }

    /// FPProcessNaNs: signalling NaNs win over quiet ones, then the first operand wins.
    fn propagate(&mut self, operands: &[u32]) -> Option<u32> {
        let nan = operands.iter().find(|&&bits| is_signalling(bits)).or_else(|| operands.iter().find(|&&bits| is_nan(bits)))?;
        if is_signalling(*nan) {
            self.raise(IOC);
        }
        Some(if self.fpscr & DN != 0 { DEFAULT_NAN } else { nan | QUIET })
    }

    /// Tininess is detected before rounding.
    fn pack(&mut self, value: Finite) -> u32 {
        let result = self.rounding().round(value);
        let tiny = result.tiny[0];
        if tiny && self.fpscr & FZ != 0 {
            self.raise(UFC);
            return signed(value.0, 0);
        }
        if result.inexact {
            self.raise(if tiny { UFC | IXC } else { IXC });
        }
        if result.overflow {
            self.raise(OFC);
        }
        result.bits
    }

    pub fn add(&mut self, a: u32, b: u32) -> u32 {
        let (a, b) = (self.flush(a), self.flush(b));
        if let Some(nan) = self.propagate(&[a, b]) {
            return nan;
        }
        match (is_infinite(a), is_infinite(b)) {
            (true, true) if a != b => self.invalid(),
            (true, _) => a,
            (_, true) => b,
            _ => self.pack(self.rounding().add(unpack(a), unpack(b))),
        }
    }

    pub fn sub(&mut self, a: u32, b: u32) -> u32 {
        // Not `add(a, -b)`: a NaN in b keeps its sign.
        if is_nan(b) { self.add(a, b) } else { self.add(a, b ^ SIGN) }
    }

    pub fn mul(&mut self, a: u32, b: u32) -> u32 {
        let (a, b) = (self.flush(a), self.flush(b));
        if let Some(nan) = self.propagate(&[a, b]) {
            return nan;
        }
        let sign = (a ^ b) & SIGN != 0;
        let zero = is_zero(a) || is_zero(b);
        if is_infinite(a) || is_infinite(b) {
            return if zero { self.invalid() } else { signed(sign, INFINITY) };
        }
        if zero {
            return signed(sign, 0);
        }
        let (a, b) = (unpack(a), unpack(b));
        self.pack((sign, a.1 + b.1, a.2 * b.2))
    }

    /// `addend + a * b`, rounded once.
    pub fn mul_add(&mut self, addend: u32, a: u32, b: u32) -> u32 {
        let (addend, a, b) = (self.flush(addend), self.flush(a), self.flush(b));
        let zero = is_zero(a) || is_zero(b);
        let infinite = is_infinite(a) || is_infinite(b);
        if is_nan(addend) && !is_signalling(addend) && infinite && zero {
            return self.invalid();
        }
        if let Some(nan) = self.propagate(&[addend, a, b]) {
            return nan;
        }
        let sign = (a ^ b) & SIGN != 0;
        if infinite {
            let product = signed(sign, INFINITY);
            return if zero || is_infinite(addend) && addend != product { self.invalid() } else { product };
        }
        if is_infinite(addend) {
            return addend;
        }
        let (a, b) = (unpack(a), unpack(b));
        self.pack(self.rounding().add(unpack(addend), (sign, a.1 + b.1, a.2 * b.2)))
    }

    pub fn div(&mut self, a: u32, b: u32) -> u32 {
        let (a, b) = (self.flush(a), self.flush(b));
        if let Some(nan) = self.propagate(&[a, b]) {
            return nan;
        }
        let sign = (a ^ b) & SIGN != 0;
        let (a_zero, b_zero) = (is_zero(a), is_zero(b));
        match (is_infinite(a), is_infinite(b)) {
            (true, true) => return self.invalid(),
            (true, _) => return signed(sign, INFINITY),
            (_, true) => return signed(sign, 0),
            _ if a_zero && b_zero => return self.invalid(),
            _ if a_zero => return signed(sign, 0),
            _ if b_zero => {
                self.raise(DZC);
                return signed(sign, INFINITY);
            }
            _ => {}
        }
        self.pack(quotient(unpack(a), unpack(b)))
    }

    pub fn sqrt(&mut self, a: u32) -> u32 {
        let a = self.flush(a);
        if let Some(nan) = self.propagate(&[a]) {
            return nan;
        }
        if is_zero(a) || a == INFINITY {
            return a;
        }
        if a & SIGN != 0 {
            return self.invalid();
        }
        self.pack(root(unpack(a)))
    }

    /// N, Z, C, V in bits 31:28. `signal_quiet` is VCMPE.
    pub fn compare(&mut self, a: u32, b: u32, signal_quiet: bool) -> u32 {
        let (a, b) = (self.flush(a), self.flush(b));
        if is_nan(a) || is_nan(b) {
            if signal_quiet || is_signalling(a) || is_signalling(b) {
                self.raise(IOC);
            }
            return 0b0011 << 28;
        }
        match f32::from_bits(a).partial_cmp(&f32::from_bits(b)) {
            Some(Ordering::Less) => 0b1000 << 28,
            Some(Ordering::Equal) => 0b0110 << 28,
            _ => 0b0010 << 28,
        }
    }

    /// FPToFixed: to an integer of `bits` with `fraction` fractional bits, saturating.
    pub fn float_to_fixed(&mut self, a: u32, bits: u32, fraction: u32, unsigned: bool, truncate: bool) -> u32 {
        let a = self.flush(a);
        if is_nan(a) {
            self.raise(IOC);
            return 0;
        }
        let (min, max) = if unsigned { (0, (1i128 << bits) - 1) } else { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) };
        if is_infinite(a) {
            self.raise(IOC);
            return if a & SIGN != 0 { min as u32 } else { max as u32 };
        }
        let rounding = if truncate { Rounding::Zero } else { self.rounding() };
        let (sign, exp, sig) = unpack(a);
        let exp = exp + fraction as i32;
        // Two more bits than an integer: one for the half and one sticky.
        let scaled = match exp + 2 {
            up @ 0.. => sig << up.min(100),
            down => shift_right_jam(sig, down.unsigned_abs()),
        };
        let rest = (scaled & 3) as u32;
        let up = rounding.goes_up(sign, (scaled >> 2) & 1 != 0, rest.cmp(&2), rest == 0);
        let magnitude = (scaled >> 2) as i128 + i128::from(up);
        let value = if sign { -magnitude } else { magnitude };
        let result = value.clamp(min, max);
        if result != value {
            self.raise(IOC);
        } else if rest != 0 {
            self.raise(IXC);
        }
        result as u32
    }

    /// FixedToFP. Fixed point conversions always round to nearest, integer ones as the FPSCR says.
    pub fn fixed_to_float(&mut self, value: i64, fraction: u32, nearest: bool) -> u32 {
        let modes = self.fpscr;
        if nearest {
            self.fpscr &= !(3 << RMODE_SHIFT);
        }
        let result = self.pack((value < 0, -(fraction as i32), value.unsigned_abs().into()));
        self.fpscr |= modes;
        result
    }

    /// VCVTB, VCVTT from half precision.
    pub fn half_to_float(&mut self, half: u16) -> u32 {
        let bits = u32::from(half);
        let (sign, exp, fraction) = (bits >> 15 != 0, (bits >> 10) & 31, bits & 0x3FF);
        if exp == 31 && self.fpscr & AHP == 0 {
            if fraction == 0 {
                return signed(sign, INFINITY);
            }
            if fraction & 0x200 == 0 {
                self.raise(IOC);
            }
            let nan = signed(sign, DEFAULT_NAN | (fraction << 13));
            return if self.fpscr & DN != 0 { DEFAULT_NAN } else { nan };
        }
        if exp == 0 {
            if fraction == 0 {
                return signed(sign, 0);
            }
            return signed(sign, (fraction as f32 / 16_777_216.0).to_bits()); // * 2^-24, exact
        }
        signed(sign, ((exp + 112) << 23) | (fraction << 13))
    }

    /// VCVTB, VCVTT to half precision.
    pub fn float_to_half(&mut self, a: u32) -> u16 {
        let a = self.flush(a);
        let sign_bit = ((a >> 16) & 0x8000) as u16;
        let alternative = self.fpscr & AHP != 0;
        if is_nan(a) {
            if is_signalling(a) || alternative {
                self.raise(IOC);
            }
            return if alternative {
                sign_bit
            } else if self.fpscr & DN != 0 {
                0x7E00
            } else {
                sign_bit | 0x7E00 | ((a >> 13) & 0x1FF) as u16
            };
        }
        if is_infinite(a) {
            if alternative {
                self.raise(IOC);
                return sign_bit | 0x7FFF;
            }
            return sign_bit | 0x7C00;
        }
        if is_zero(a) {
            return sign_bit;
        }
        let (sign, exp, sig) = normalize(unpack(a));
        // 1.xxx * 2^(exp + 23), half precision bias 15
        let biased = exp + 23 + 15;
        let shift = 13 + if biased <= 0 { (1 - biased) as u32 } else { 0 };
        let cut = shift_right_jam(sig << 40, shift);
        let mantissa = (cut >> 40) as u32;
        let rest = cut & ((1 << 40) - 1);
        let exact = rest == 0;
        let up = self.rounding().goes_up(sign, mantissa & 1 != 0, rest.cmp(&(1 << 39)), exact);
        let magnitude = ((biased.max(1) as u32 - 1) << 10) + mantissa + u32::from(up);
        if biased <= 0 && !exact {
            self.raise(UFC);
        }
        let limit = if alternative { 0x8000 } else { 0x7C00 };
        if magnitude >= limit {
            if alternative {
                self.raise(IOC);
                return sign_bit | 0x7FFF;
            }
            self.raise(OFC | IXC);
            return sign_bit | if self.rounding().overflows(sign) { 0x7C00 } else { 0x7BFF };
        }
        if !exact {
            self.raise(IXC);
        }
        sign_bit | magnitude as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xorshift, biased towards interesting exponents.
    fn operands() -> impl Iterator<Item = [u32; 3]> {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let bits = (state >> 16) as u32;
            match state & 15 {
                0 => bits & SIGN,
                1 => bits & 0x807F_FFFF,
                2 => bits & SIGN | INFINITY,
                3 => bits | INFINITY,
                4..=9 => bits & 0x807F_FFFF | ((120 + ((bits >> 23) & 15)) << 23),
                10 => bits & 0x8000_0003 | 0x0080_0000,
                _ => bits,
            }
        };
        (0..400_000).map(move |_| [next(), next(), next()])
    }

    /// The host rounds to nearest exactly like the FPU; only NaN payloads differ.
    fn check(name: &str, inputs: [u32; 3], ours: u32, host: f32) {
        let same = if host.is_nan() { is_nan(ours) } else { ours == host.to_bits() };
        assert!(same, "{name} {inputs:08X?}: {ours:08X}, host {:08X}", host.to_bits());
    }

    #[test]
    fn agrees_with_the_host_when_rounding_to_nearest() {
        for inputs @ [a, b, c] in operands() {
            let [x, y, z] = inputs.map(f32::from_bits);
            let mut env = Env { fpscr: 0 };
            check("add", inputs, env.add(a, b), x + y);
            check("sub", inputs, env.sub(a, b), x - y);
            check("mul", inputs, env.mul(a, b), x * y);
            check("div", inputs, env.div(a, b), x / y);
            check("sqrt", inputs, env.sqrt(a), x.sqrt());
            check("fma", inputs, env.mul_add(a, b, c), y.mul_add(z, x));
            check("from i32", inputs, env.fixed_to_float((a as i32).into(), 0, false), a as i32 as f32);
            check("from u32", inputs, env.fixed_to_float(a.into(), 0, false), a as f32);
            assert_eq!(env.float_to_fixed(a, 32, 0, false, true), x as i32 as u32);
            assert_eq!(env.float_to_fixed(a, 32, 0, true, true), x as u32);
        }
    }

    #[test]
    fn directed_rounding_brackets_the_exact_result() {
        for [a, b, _] in operands() {
            let run = |mode: u32| {
                let mut env = Env { fpscr: mode << RMODE_SHIFT };
                (f32::from_bits(env.mul(a, b)), env.fpscr & IXC != 0)
            };
            let ((up, inexact), (down, _), (nearest, _)) = (run(1), run(2), run(0));
            if nearest.is_nan() {
                continue;
            }
            assert!(down <= nearest && nearest <= up);
            assert_eq!(inexact, down.to_bits() != up.to_bits(), "{a:08X} * {b:08X}");
        }
    }

    #[test]
    fn flags() {
        let one = 1f32.to_bits();
        let run = |operation: fn(&mut Env, u32, u32) -> u32, a: u32, b: u32| {
            let mut env = Env { fpscr: 0 };
            (operation(&mut env, a, b), env.fpscr)
        };
        assert_eq!(run(Env::div, one, 0), (INFINITY, DZC));
        assert_eq!(run(Env::div, 0, 0), (DEFAULT_NAN, IOC));
        assert_eq!(run(Env::div, one, 3f32.to_bits()), ((1f32 / 3.0).to_bits(), IXC));
        assert_eq!(run(Env::mul, f32::MAX.to_bits(), f32::MAX.to_bits()), (INFINITY, OFC | IXC));
        assert_eq!(run(Env::mul, 0x0080_0001, 0x3F00_0000), (0x0040_0000, UFC | IXC));
        assert_eq!(run(Env::add, 0x7F80_0001, one), (0x7FC0_0001, IOC));
    }

    #[test]
    fn halves_round_trip() {
        for half in 0..=u16::MAX {
            let mut env = Env { fpscr: 0 };
            let back = {
                let single = env.half_to_float(half);
                env.float_to_half(single)
            };
            let nan = half & 0x7FFF > 0x7C00;
            assert_eq!(back, if nan { half | 0x200 } else { half });
        }
    }
}

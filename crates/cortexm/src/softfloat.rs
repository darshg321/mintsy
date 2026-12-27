//! IEEE 754 single precision the way the FPv4-SP does it: every rounding mode, flush to zero, default NaN and
//! the cumulative exception flags. DDI 0403E, A2.5 and the FP pseudocode in appendix D6.
//!
//! The hot path uses the host's floats; this handles whatever that cannot, and defines the right answer.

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

const SIGN: u32 = 1 << 31;
const INFINITY: u32 = 0x7F80_0000;
const DEFAULT_NAN: u32 = 0x7FC0_0000;
const QUIET: u32 = 1 << 22;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rounding {
    Nearest,
    Up,
    Down,
    Zero,
}

/// The FPSCR while an operation runs: modes in, flags out.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Env {
    pub fpscr: u32,
}

/// A finite operand: magnitude `sig * 2^exp`, with `sig` below 2^24.
#[derive(Clone, Copy)]
struct Finite {
    sign: bool,
    exp: i32,
    sig: u32,
}

impl Finite {
    /// Shift the significand up so that bit 23 is set. Not for zero.
    fn normalized(self) -> Self {
        let shift = self.sig.leading_zeros() - 8;
        Self { sig: self.sig << shift, exp: self.exp - shift as i32, ..self }
    }
}

const fn is_nan(bits: u32) -> bool {
    bits & !SIGN > INFINITY
}

const fn is_signalling(bits: u32) -> bool {
    is_nan(bits) && bits & QUIET == 0
}

const fn is_infinite(bits: u32) -> bool {
    bits & !SIGN == INFINITY
}

const fn signed(sign: bool, magnitude: u32) -> u32 {
    if sign { magnitude | SIGN } else { magnitude }
}

/// Shift right, or-ing what falls out into the lowest bit so that rounding still sees it.
fn shift_right_jam(value: u128, amount: u32) -> u128 {
    match amount {
        0 => value,
        1..=127 => (value >> amount) | u128::from(value << (128 - amount) != 0),
        _ => u128::from(value != 0),
    }
}

fn unpack(bits: u32) -> Finite {
    let (sign, exp, fraction) = (bits & SIGN != 0, ((bits >> 23) & 0xFF) as i32, bits & 0x7F_FFFF);
    if exp == 0 { Finite { sign, exp: -149, sig: fraction } } else { Finite { sign, exp: exp - 150, sig: fraction | (1 << 23) } }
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

    /// Whether to add one to a truncated magnitude. `rest` is what was cut off, compared with one half.
    fn round_up(rounding: Rounding, sign: bool, odd: bool, rest: Ordering, exact: bool) -> bool {
        match rounding {
            Rounding::Nearest => rest == Ordering::Greater || rest == Ordering::Equal && odd,
            Rounding::Up => !exact && !sign,
            Rounding::Down => !exact && sign,
            Rounding::Zero => false,
        }
    }

    /// Round `sig * 2^exp` (sig not zero, its lowest bit possibly sticky) to a float.
    fn round_pack(&mut self, sign: bool, exp: i32, sig: u128) -> u32 {
        let shift = sig.leading_zeros();
        let sig = sig << shift;
        // now 1.xxx * 2^(exp - shift + 127)
        let biased = exp - shift as i32 + 127 + 127;
        let tiny = biased <= 0;
        if tiny && self.fpscr & FZ != 0 {
            self.raise(UFC);
            return signed(sign, 0);
        }
        let sig = if tiny { shift_right_jam(sig, (1 - biased) as u32) } else { sig };
        let mantissa = (sig >> 104) as u32;
        let rest = sig << 24;
        let exact = rest == 0;
        let up = Self::round_up(self.rounding(), sign, mantissa & 1 != 0, rest.cmp(&(1 << 127)), exact);
        // Adding the hidden bit bumps the exponent, also when rounding carries into it.
        let magnitude = ((biased.max(1) as u32 - 1) << 23).wrapping_add(mantissa).wrapping_add(up.into());
        if !exact {
            self.raise(if tiny { UFC | IXC } else { IXC });
        }
        if biased >= 255 || magnitude >= INFINITY {
            self.raise(OFC | IXC);
            let to_infinity = match self.rounding() {
                Rounding::Nearest => true,
                Rounding::Up => !sign,
                Rounding::Down => sign,
                Rounding::Zero => false,
            };
            return signed(sign, if to_infinity { INFINITY } else { INFINITY - 1 });
        }
        signed(sign, magnitude)
    }

    /// Exact sum of two finite numbers given as wide significands, rounded once.
    fn add_finite(&mut self, a: (bool, i32, u128), b: (bool, i32, u128)) -> u32 {
        if a.2 == 0 && b.2 == 0 {
            // -0 only from two negative zeros, or when rounding down
            let sign = if a.0 == b.0 { a.0 } else { self.rounding() == Rounding::Down };
            return signed(sign, 0);
        }
        if a.2 == 0 {
            return self.round_pack(b.0, b.1, b.2);
        }
        if b.2 == 0 {
            return self.round_pack(a.0, a.1, a.2);
        }
        // Line both up with their top bit at 125: room for a carry, and far more low bits than needed.
        let align = |(sign, exp, sig): (bool, i32, u128)| {
            let shift = sig.leading_zeros() - 2;
            (sign, exp - shift as i32, sig << shift)
        };
        let (mut a, mut b) = (align(a), align(b));
        if a.1 < b.1 {
            (a, b) = (b, a);
        }
        let small = shift_right_jam(b.2, (a.1 - b.1) as u32);
        if a.0 == b.0 {
            return self.round_pack(a.0, a.1, a.2 + small);
        }
        match a.2.cmp(&small) {
            Ordering::Greater => self.round_pack(a.0, a.1, a.2 - small),
            Ordering::Less => self.round_pack(b.0, a.1, small - a.2),
            Ordering::Equal => signed(self.rounding() == Rounding::Down, 0),
        }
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
            _ => {
                let (a, b) = (unpack(a), unpack(b));
                self.add_finite((a.sign, a.exp, a.sig.into()), (b.sign, b.exp, b.sig.into()))
            }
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
        let zero = a & !SIGN == 0 || b & !SIGN == 0;
        if is_infinite(a) || is_infinite(b) {
            return if zero { self.invalid() } else { signed(sign, INFINITY) };
        }
        if zero {
            return signed(sign, 0);
        }
        let (a, b) = (unpack(a), unpack(b));
        self.round_pack(sign, a.exp + b.exp, u128::from(a.sig) * u128::from(b.sig))
    }

    /// `addend + a * b`, rounded once.
    pub fn mul_add(&mut self, addend: u32, a: u32, b: u32) -> u32 {
        let (addend, a, b) = (self.flush(addend), self.flush(a), self.flush(b));
        let zero = a & !SIGN == 0 || b & !SIGN == 0;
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
        let (addend, a, b) = (unpack(addend), unpack(a), unpack(b));
        self.add_finite(
            (addend.sign, addend.exp, addend.sig.into()),
            (sign, a.exp + b.exp, u128::from(a.sig) * u128::from(b.sig)),
        )
    }

    pub fn div(&mut self, a: u32, b: u32) -> u32 {
        let (a, b) = (self.flush(a), self.flush(b));
        if let Some(nan) = self.propagate(&[a, b]) {
            return nan;
        }
        let sign = (a ^ b) & SIGN != 0;
        let (a_zero, b_zero) = (a & !SIGN == 0, b & !SIGN == 0);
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
        let (a, b) = (unpack(a).normalized(), unpack(b).normalized());
        let (wide, divisor) = (u64::from(a.sig) << 40, u64::from(b.sig));
        let quotient = ((wide / divisor) << 1) | u64::from(wide % divisor != 0);
        self.round_pack(sign, a.exp - b.exp - 41, quotient.into())
    }

    pub fn sqrt(&mut self, a: u32) -> u32 {
        let a = self.flush(a);
        if let Some(nan) = self.propagate(&[a]) {
            return nan;
        }
        if a & !SIGN == 0 || a == INFINITY {
            return a;
        }
        if a & SIGN != 0 {
            return self.invalid();
        }
        let a = unpack(a).normalized();
        // Make the exponent even, with 62 or 63 significant bits for a 31-bit root.
        let shift = if a.exp % 2 == 0 { 38 } else { 39 };
        let wide = u64::from(a.sig) << shift;
        let root = wide.isqrt();
        let sticky = (root << 1) | u64::from(root * root != wide);
        self.round_pack(false, (a.exp - shift) / 2 - 1, sticky.into())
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
        let a = unpack(a);
        let exp = a.exp + fraction as i32;
        // Two more bits than an integer: one for the half and one sticky.
        let scaled = match exp + 2 {
            up @ 0.. => u128::from(a.sig) << up.min(100),
            down => shift_right_jam(a.sig.into(), down.unsigned_abs()),
        };
        let rest = (scaled & 3) as u32;
        let up = Self::round_up(rounding, a.sign, (scaled >> 2) & 1 != 0, rest.cmp(&2), rest == 0);
        let magnitude = (scaled >> 2) as i128 + i128::from(up);
        let value = if a.sign { -magnitude } else { magnitude };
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
        if value == 0 {
            return 0;
        }
        let modes = self.fpscr;
        if nearest {
            self.fpscr &= !(3 << RMODE_SHIFT);
        }
        let result = self.round_pack(value < 0, -(fraction as i32), value.unsigned_abs().into());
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
        if a & !SIGN == 0 {
            return sign_bit;
        }
        let a = unpack(a).normalized();
        // 1.xxx * 2^(exp + 23), half precision bias 15
        let biased = a.exp + 23 + 15;
        let shift = 13 + if biased <= 0 { (1 - biased) as u32 } else { 0 };
        let wide = u128::from(a.sig) << 40;
        let cut = shift_right_jam(wide, shift);
        let mantissa = (cut >> 40) as u32;
        let rest = cut & ((1 << 40) - 1);
        let exact = rest == 0;
        let up = Self::round_up(self.rounding(), a.sign, mantissa & 1 != 0, rest.cmp(&(1 << 39)), exact);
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
            let to_infinity = match self.rounding() {
                Rounding::Nearest => true,
                Rounding::Up => !a.sign,
                Rounding::Down => a.sign,
                Rounding::Zero => false,
            };
            return sign_bit | if to_infinity { 0x7C00 } else { 0x7BFF };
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

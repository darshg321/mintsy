//! IEEE 754 single precision with every rounding mode and the exception flags, the way the floating point unit of the
//! ESP32-S3 does it: denormals are supported, tininess is detected after rounding, and of several NaNs a fixed one wins.
//!
//! The hot path in `fpu` uses the host's floats; this handles whatever that cannot, and defines the right answer.

use std::cmp::Ordering;

/// Flags as in FSR.
pub(crate) const INEXACT: u32 = 1 << 7;
pub(crate) const UNDERFLOW: u32 = 1 << 8;
pub(crate) const OVERFLOW: u32 = 1 << 9;
pub(crate) const DIVIDE_BY_ZERO: u32 = 1 << 10;
pub(crate) const INVALID: u32 = 1 << 11;

pub(crate) const SIGN: u32 = 1 << 31;
pub(crate) const INFINITY: u32 = 0x7F80_0000;
pub(crate) const DEFAULT_NAN: u32 = 0x7FC0_0000;
const QUIET: u32 = 1 << 22;

/// Rounding mode as in the low bits of FCR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rounding {
    Nearest,
    Zero,
    Up,
    Down,
}

/// The modes while an operation runs, and the flags it raised.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Env {
    pub rounding: Rounding,
    pub flags: u32,
}

/// `(-1)^sign * sig * 2^exp`
type Finite = (bool, i32, u128);

pub(crate) const fn is_nan(bits: u32) -> bool {
    bits & !SIGN > INFINITY
}

const fn is_signalling(bits: u32) -> bool {
    is_nan(bits) && bits & QUIET == 0
}

const fn is_infinite(bits: u32) -> bool {
    bits & !SIGN == INFINITY
}

const fn is_zero(bits: u32) -> bool {
    bits & !SIGN == 0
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
    let (sign, exp, fraction) = (bits & SIGN != 0, (bits >> 23 & 0xFF) as i32, bits & 0x7F_FFFF);
    if exp == 0 { (sign, -149, fraction.into()) } else { (sign, exp - 150, (fraction | 1 << 23).into()) }
}

/// Shift the significand up so that bit 23 is set. Not for zero.
fn normalize((sign, exp, sig): Finite) -> Finite {
    let shift = sig.leading_zeros() - 104;
    (sign, exp - shift as i32, sig << shift)
}

impl Env {
    pub fn new(fcr: u32) -> Self {
        let rounding = [Rounding::Nearest, Rounding::Zero, Rounding::Up, Rounding::Down][fcr as usize & 3];
        Self { rounding, flags: 0 }
    }

    fn invalid(&mut self) -> u32 {
        self.flags |= INVALID;
        DEFAULT_NAN
    }

    /// The result if an operand is a NaN. The first in the list wins, signalling or not.
    fn propagate(&mut self, operands: &[u32]) -> Option<u32> {
        if operands.iter().any(|&bits| is_signalling(bits)) {
            self.flags |= INVALID;
        }
        operands.iter().find(|&&bits| is_nan(bits)).map(|nan| nan | QUIET)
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

    /// Round to a float. `sig` is not zero; its lowest bit may be sticky.
    fn round_pack(&mut self, (sign, exp, sig): Finite) -> u32 {
        const HALF: u128 = 1 << 127;
        let shift = sig.leading_zeros();
        let sig = sig << shift;
        // now 1.xxx * 2^(exp - shift + 127)
        let biased = exp - shift as i32 + 127 + 127;
        // the 24 bits that stay, and whether they are increased
        let round = |sig: u128| {
            let (mantissa, rest) = ((sig >> 104) as u32, sig << 24);
            let up = Self::round_up(self.rounding, sign, mantissa & 1 != 0, rest.cmp(&HALF), rest == 0);
            (mantissa, up, rest == 0)
        };
        let small = biased <= 0;
        // with one more bit of precision it might have been rounded up to the smallest normal number
        let tiny = small && !(biased == 0 && matches!(round(sig), (0xFF_FFFF, true, _)));
        let (mantissa, up, exact) = round(if small { shift_right_jam(sig, (1 - biased) as u32) } else { sig });
        // adding the hidden bit bumps the exponent, also when rounding carries into it
        let magnitude = ((biased.max(1) as u32 - 1) << 23).wrapping_add(mantissa).wrapping_add(up.into());
        if !exact {
            self.flags |= if tiny { UNDERFLOW | INEXACT } else { INEXACT };
        }
        if biased >= 255 || magnitude >= INFINITY {
            self.flags |= OVERFLOW | INEXACT;
            let to_infinity = Self::round_up(self.rounding, sign, true, Ordering::Greater, false);
            return signed(sign, if to_infinity { INFINITY } else { INFINITY - 1 });
        }
        signed(sign, magnitude)
    }

    /// Exact sum, rounded once.
    fn add_finite(&mut self, a: Finite, b: Finite) -> u32 {
        if a.2 == 0 && b.2 == 0 {
            // -0 only from two negative zeros, or when rounding down
            let sign = if a.0 == b.0 { a.0 } else { self.rounding == Rounding::Down };
            return signed(sign, 0);
        }
        if a.2 == 0 {
            return self.round_pack(b);
        }
        if b.2 == 0 {
            return self.round_pack(a);
        }
        // line both up with their top bit at 125: room for a carry, and far more low bits than needed
        let align = |(sign, exp, sig): Finite| {
            let shift = sig.leading_zeros() - 2;
            (sign, exp - shift as i32, sig << shift)
        };
        let (mut a, mut b) = (align(a), align(b));
        if a.1 < b.1 {
            (a, b) = (b, a);
        }
        let small = shift_right_jam(b.2, (a.1 - b.1) as u32);
        if a.0 == b.0 {
            return self.round_pack((a.0, a.1, a.2 + small));
        }
        match a.2.cmp(&small) {
            Ordering::Greater => self.round_pack((a.0, a.1, a.2 - small)),
            Ordering::Less => self.round_pack((b.0, a.1, small - a.2)),
            Ordering::Equal => signed(self.rounding == Rounding::Down, 0),
        }
    }

    pub fn add(&mut self, a: u32, b: u32) -> u32 {
        if let Some(nan) = self.propagate(&[b, a]) {
            return nan;
        }
        match (is_infinite(a), is_infinite(b)) {
            (true, true) if a != b => self.invalid(),
            (true, _) => a,
            (_, true) => b,
            _ => self.add_finite(unpack(a), unpack(b)),
        }
    }

    pub fn sub(&mut self, a: u32, b: u32) -> u32 {
        // not `add(a, -b)`: a NaN in b keeps its sign
        if is_nan(b) { self.add(a, b) } else { self.add(a, b ^ SIGN) }
    }

    pub fn mul(&mut self, a: u32, b: u32) -> u32 {
        if let Some(nan) = self.propagate(&[b, a]) {
            return nan;
        }
        let sign = (a ^ b) & SIGN != 0;
        if is_infinite(a) || is_infinite(b) {
            return if is_zero(a) || is_zero(b) { self.invalid() } else { signed(sign, INFINITY) };
        }
        if is_zero(a) || is_zero(b) {
            return signed(sign, 0);
        }
        let (a, b) = (unpack(a), unpack(b));
        self.round_pack((sign, a.1 + b.1, a.2 * b.2))
    }

    /// `sum + a * b`, or `sum - a * b`, rounded once.
    pub fn mul_add(&mut self, sum: u32, a: u32, b: u32, subtract: bool) -> u32 {
        let infinite = is_infinite(a) || is_infinite(b);
        let undefined = infinite && (is_zero(a) || is_zero(b));
        if undefined {
            self.flags |= INVALID;
        }
        if let Some(nan) = self.propagate(&[sum, b, a]) {
            return nan;
        }
        let sign = ((a ^ b) & SIGN != 0) != subtract;
        if infinite {
            let product = signed(sign, INFINITY);
            return if undefined || is_infinite(sum) && sum != product { self.invalid() } else { product };
        }
        if is_infinite(sum) {
            return sum;
        }
        let (a, b) = (unpack(a), unpack(b));
        self.add_finite(unpack(sum), (sign, a.1 + b.1, a.2 * b.2))
    }

    pub fn div(&mut self, a: u32, b: u32) -> u32 {
        if let Some(nan) = self.propagate(&[b, a]) {
            return nan;
        }
        let sign = (a ^ b) & SIGN != 0;
        if is_infinite(a) && is_infinite(b) || is_zero(a) && is_zero(b) {
            return self.invalid();
        }
        if is_infinite(a) {
            return signed(sign, INFINITY);
        }
        if is_infinite(b) || is_zero(a) {
            return signed(sign, 0);
        }
        if is_zero(b) {
            self.flags |= DIVIDE_BY_ZERO;
            return signed(sign, INFINITY);
        }
        let (a, b) = (normalize(unpack(a)), normalize(unpack(b)));
        let wide = a.2 << 40;
        let quotient = wide / b.2 << 1 | u128::from(wide % b.2 != 0);
        self.round_pack((sign, a.1 - b.1 - 41, quotient))
    }

    pub fn sqrt(&mut self, a: u32) -> u32 {
        if let Some(nan) = self.propagate(&[a]) {
            return nan;
        }
        if is_zero(a) || a == INFINITY {
            return a;
        }
        if a & SIGN != 0 {
            return self.invalid();
        }
        let a = normalize(unpack(a));
        // make the exponent even, with 62 or 63 significant bits for a 31-bit root
        let shift = if a.1 % 2 == 0 { 38 } else { 39 };
        let wide = a.2 << shift;
        let root = wide.isqrt();
        let sticky = root << 1 | u128::from(root * root != wide);
        self.round_pack((false, (a.1 - shift) / 2 - 1, sticky))
    }

    /// An integer divided by `2^scale`.
    pub fn int_to_float(&mut self, value: i64, scale: u32) -> u32 {
        if value == 0 {
            return 0;
        }
        self.round_pack((value < 0, -(scale as i32), value.unsigned_abs().into()))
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
                4..=9 => bits & 0x807F_FFFF | ((120 + (bits >> 23 & 15)) << 23),
                10 => bits & 0x8000_0003 | 0x0080_0000,
                _ => bits,
            }
        };
        (0..400_000).map(move |_| [next(), next(), next()])
    }

    /// The host rounds to nearest exactly like this; only the payload of NaNs differs.
    #[test]
    fn agrees_with_the_host_when_rounding_to_nearest() {
        let check = |name: &str, inputs: [u32; 3], ours: u32, host: f32| {
            let same = if host.is_nan() { is_nan(ours) } else { ours == host.to_bits() };
            assert!(same, "{name} {inputs:08X?}: {ours:08X}, host {:08X}", host.to_bits());
        };
        for inputs @ [a, b, c] in operands() {
            let [x, y, z] = inputs.map(f32::from_bits);
            let mut env = Env::new(0);
            check("add", inputs, env.add(a, b), x + y);
            check("sub", inputs, env.sub(a, b), x - y);
            check("mul", inputs, env.mul(a, b), x * y);
            check("div", inputs, env.div(a, b), x / y);
            check("sqrt", inputs, env.sqrt(a), x.sqrt());
            check("fma", inputs, env.mul_add(a, b, c, false), y.mul_add(z, x));
            check("fms", inputs, env.mul_add(a, b, c, true), (-y).mul_add(z, x));
            check("from i32", inputs, env.int_to_float((a as i32).into(), 0), a as i32 as f32);
            check("from u32", inputs, env.int_to_float(a.into(), 0), a as f32);
        }
    }

    #[test]
    fn directed_rounding_brackets_the_exact_result() {
        for [a, b, _] in operands() {
            let run = |mode: u32| {
                let mut env = Env::new(mode);
                (f32::from_bits(env.mul(a, b)), env.flags & INEXACT != 0)
            };
            let ((nearest, inexact), (up, _), (down, _)) = (run(0), run(2), run(3));
            if nearest.is_nan() {
                continue;
            }
            assert!(down <= nearest && nearest <= up);
            assert_eq!(inexact, down.to_bits() != up.to_bits(), "{a:08X} * {b:08X}");
        }
    }
}

//! IEEE 754 single precision with every rounding mode and the exception flags, the way the floating point unit of the
//! ESP32-S3 does it: denormals are supported, tininess is detected after rounding, and of several NaNs a fixed one wins.
//!
//! The hot path in `fpu` uses the host's floats; this handles whatever that cannot, and defines the right answer.

pub(crate) use corekit::float::{DEFAULT_NAN, INFINITY, Rounding, SIGN, is_nan};
use corekit::float::{Finite, QUIET, is_infinite, is_signalling, is_zero, quotient, root, signed, unpack};

/// Flags as in FSR.
pub(crate) const INEXACT: u32 = 1 << 7;
pub(crate) const UNDERFLOW: u32 = 1 << 8;
pub(crate) const OVERFLOW: u32 = 1 << 9;
pub(crate) const DIVIDE_BY_ZERO: u32 = 1 << 10;
pub(crate) const INVALID: u32 = 1 << 11;

/// The modes while an operation runs, and the flags it raised.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Env {
    pub rounding: Rounding,
    pub flags: u32,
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

    fn pack(&mut self, value: Finite) -> u32 {
        let result = self.rounding.round(value);
        if result.inexact {
            self.flags |= if result.tiny[1] { UNDERFLOW | INEXACT } else { INEXACT };
        }
        if result.overflow {
            self.flags |= OVERFLOW;
        }
        result.bits
    }

    pub fn add(&mut self, a: u32, b: u32) -> u32 {
        if let Some(nan) = self.propagate(&[b, a]) {
            return nan;
        }
        match (is_infinite(a), is_infinite(b)) {
            (true, true) if a != b => self.invalid(),
            (true, _) => a,
            (_, true) => b,
            _ => self.pack(self.rounding.add(unpack(a), unpack(b))),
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
        self.pack((sign, a.1 + b.1, a.2 * b.2))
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
        self.pack(self.rounding.add(unpack(sum), (sign, a.1 + b.1, a.2 * b.2)))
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
        self.pack(quotient(unpack(a), unpack(b)))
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
        self.pack(root(unpack(a)))
    }

    /// An integer divided by `2^scale`.
    pub fn int_to_float(&mut self, value: i64, scale: u32) -> u32 {
        self.pack((value < 0, -(scale as i32), value.unsigned_abs().into()))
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

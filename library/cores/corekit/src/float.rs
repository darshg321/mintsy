//! IEEE 754 single precision in software, as far as it is the same in every processor: numbers taken apart, and exact results rounded once.
//! What a NaN becomes, which flags there are and what is done with denormals differ; that is up to the cores.

use std::cmp::Ordering;

pub const SIGN: u32 = 1 << 31;
pub const INFINITY: u32 = 0x7F80_0000;
pub const DEFAULT_NAN: u32 = 0x7FC0_0000;
pub const QUIET: u32 = 1 << 22;

/// `(-1)^sign * sig * 2^exp`
pub type Finite = (bool, i32, u128);

#[inline]
pub const fn is_nan(bits: u32) -> bool {
    bits & !SIGN > INFINITY
}
#[inline]
pub const fn is_signalling(bits: u32) -> bool {
    is_nan(bits) && bits & QUIET == 0
}
#[inline]
pub const fn is_infinite(bits: u32) -> bool {
    bits & !SIGN == INFINITY
}
#[inline]
pub const fn is_zero(bits: u32) -> bool {
    bits & !SIGN == 0
}
#[inline]
pub const fn signed(sign: bool, magnitude: u32) -> u32 {
    if sign { magnitude | SIGN } else { magnitude }
}

/// Shift right, or-ing what falls out into the lowest bit so that rounding still sees it.
#[inline]
pub fn shift_right_jam(value: u128, amount: u32) -> u128 {
    match amount {
        0 => value,
        1..=127 => (value >> amount) | u128::from(value << (128 - amount) != 0),
        _ => u128::from(value != 0),
    }
}

/// Not for infinities and NaNs. The significand is below 2^24.
#[inline]
pub fn unpack(bits: u32) -> Finite {
    let (sign, exp, fraction) = (bits & SIGN != 0, (bits >> 23 & 0xFF) as i32, bits & 0x7F_FFFF);
    if exp == 0 { (sign, -149, fraction.into()) } else { (sign, exp - 150, (fraction | 1 << 23).into()) }
}

/// Shift the significand up so that bit 23 is set. Not for zero.
#[inline]
pub fn normalize((sign, exp, sig): Finite) -> Finite {
    let shift = sig.leading_zeros() - 104;
    (sign, exp - shift as i32, sig << shift)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    Nearest,
    Up,
    Down,
    Zero,
}

/// A float, and how it came to be.
#[derive(Debug, Clone, Copy)]
pub struct Rounded {
    pub bits: u32,
    pub inexact: bool,
    pub overflow: bool,
    /// Smaller than any normal number before it was rounded, and also with a precision of 24 bits and any exponent.
    pub tiny: [bool; 2],
}

impl Rounding {
    /// Whether to add one to a truncated magnitude. `rest` is what was cut off, compared with one half.
    #[inline]
    pub fn goes_up(self, sign: bool, odd: bool, rest: Ordering, exact: bool) -> bool {
        match self {
            Self::Nearest => rest == Ordering::Greater || rest == Ordering::Equal && odd,
            Self::Up => !exact && !sign,
            Self::Down => !exact && sign,
            Self::Zero => false,
        }
    }
    /// What is too large becomes infinite, or else the largest number.
    #[inline]
    pub fn overflows(self, sign: bool) -> bool {
        self.goes_up(sign, true, Ordering::Greater, false)
    }

    /// The lowest bit of the significand may be sticky.
    #[inline]
    pub fn round(self, (sign, exp, sig): Finite) -> Rounded {
        const HALF: u128 = 1 << 127;
        if sig == 0 {
            return Rounded { bits: signed(sign, 0), inexact: false, overflow: false, tiny: [false; 2] };
        }
        let shift = sig.leading_zeros();
        let sig = sig << shift;
        // now 1.xxx * 2^(exp - shift + 127)
        let biased = exp - shift as i32 + 127 + 127;
        // the 24 bits that stay, and whether they are increased
        let cut = |sig: u128| {
            let (mantissa, rest) = ((sig >> 104) as u32, sig << 24);
            (mantissa, self.goes_up(sign, mantissa & 1 != 0, rest.cmp(&HALF), rest == 0), rest == 0)
        };
        let small = biased <= 0;
        // with one more bit of precision it might have been rounded up to the smallest normal number
        let still = small && !(biased == 0 && matches!(cut(sig), (0xFF_FFFF, true, _)));
        let (mantissa, up, exact) = cut(if small { shift_right_jam(sig, (1 - biased) as u32) } else { sig });
        // adding the hidden bit bumps the exponent, also when rounding carries into it
        let magnitude = ((biased.max(1) as u32 - 1) << 23).wrapping_add(mantissa).wrapping_add(up.into());
        let overflow = biased >= 255 || magnitude >= INFINITY;
        let magnitude = if overflow { INFINITY - u32::from(!self.overflows(sign)) } else { magnitude };
        Rounded { bits: signed(sign, magnitude), inexact: !exact || overflow, overflow, tiny: [small, still] }
    }

    /// Exact sum. The mode decides about the sign of zero.
    #[inline]
    pub fn add(self, a: Finite, b: Finite) -> Finite {
        if a.2 == 0 && b.2 == 0 {
            // -0 only from two negative zeros, or when rounding down
            return (if a.0 == b.0 { a.0 } else { self == Self::Down }, 0, 0);
        }
        if a.2 == 0 {
            return b;
        }
        if b.2 == 0 {
            return a;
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
            return (a.0, a.1, a.2 + small);
        }
        match a.2.cmp(&small) {
            Ordering::Greater => (a.0, a.1, a.2 - small),
            Ordering::Less => (b.0, a.1, small - a.2),
            Ordering::Equal => (self == Self::Down, 0, 0),
        }
    }
}

/// Neither may be zero.
#[inline]
pub fn quotient(a: Finite, b: Finite) -> Finite {
    let (a, b) = (normalize(a), normalize(b));
    let (wide, divisor) = ((a.2 as u64) << 40, b.2 as u64);
    (a.0 != b.0, a.1 - b.1 - 41, (wide / divisor << 1 | u64::from(wide % divisor != 0)).into())
}

/// Of a positive number.
#[inline]
pub fn root(a: Finite) -> Finite {
    let (_, exp, sig) = normalize(a);
    // make the exponent even, with 62 or 63 significant bits for a 31-bit root
    let shift = if exp % 2 == 0 { 38 } else { 39 };
    let wide = (sig as u64) << shift;
    let root = wide.isqrt();
    (false, (exp - shift) / 2 - 1, (root << 1 | u64::from(root * root != wide)).into())
}

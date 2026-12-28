//! Numbers of up to 4096 bits as 32-bit words, lowest first: just what the RSA accelerator computes.

/// `a * b`, as long as both together.
pub(super) fn multiply(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = vec![0; a.len() + b.len()];
    for (i, x) in a.iter().enumerate() {
        let mut carry = 0_u64;
        for (j, y) in b.iter().enumerate() {
            let sum = u64::from(*x) * u64::from(*y) + u64::from(out[i + j]) + carry;
            out[i + j] = sum as u32;
            carry = sum >> 32;
        }
        out[i + b.len()] = carry as u32;
    }
    out
}

/// Arithmetic modulo an odd number, in Montgomery's form.
pub(super) struct Modulus<'a> {
    m: &'a [u32],
    /// `-1 / m` modulo 2^32.
    inverse: u32,
}

impl<'a> Modulus<'a> {
    /// `None` for an even modulus, with which the accelerator gives no meaningful result either.
    pub fn new(m: &'a [u32]) -> Option<Self> {
        let low = *m.first().filter(|w| *w & 1 == 1)?;
        let inverse = (0..5).fold(low, |x, _| x.wrapping_mul(2_u32.wrapping_sub(low.wrapping_mul(x))));
        Some(Self { m, inverse: inverse.wrapping_neg() })
    }

    fn at_least_m(&self, value: &[u32]) -> bool {
        value[self.m.len()..].iter().any(|w| *w != 0) || value[..self.m.len()].iter().rev().cmp(self.m.iter().rev()).is_ge()
    }
    /// `value -= m`; `value` may be longer.
    fn subtract(&self, value: &mut [u32]) {
        let mut borrow = false;
        for (n, word) in value.iter_mut().enumerate() {
            let (a, first) = word.overflowing_sub(self.m.get(n).copied().unwrap_or(0));
            let (b, second) = a.overflowing_sub(u32::from(borrow));
            *word = b;
            borrow = first | second;
        }
    }

    /// `a * b / 2^(32 n)` modulo m.
    fn step(&self, a: &[u32], b: &[u32]) -> Vec<u32> {
        let n = self.m.len();
        let mut t = vec![0_u32; n + 2];
        for x in a {
            let add = |t: &mut [u32], factor: u32, other: &[u32]| {
                let mut carry = 0_u64;
                for (word, y) in t.iter_mut().zip(other.iter().chain([0, 0].iter())) {
                    let sum = u64::from(factor) * u64::from(*y) + u64::from(*word) + carry;
                    *word = sum as u32;
                    carry = sum >> 32;
                }
            };
            add(&mut t, *x, b);
            let factor = t[0].wrapping_mul(self.inverse);
            add(&mut t, factor, self.m);
            t.copy_within(1.., 0);
            t[n + 1] = 0;
        }
        if self.at_least_m(&t) {
            self.subtract(&mut t);
        }
        t.truncate(n);
        t
    }

    /// `value * 2^(32 n)` modulo m, by doubling.
    fn enter(&self, value: &[u32]) -> Vec<u32> {
        let n = self.m.len();
        let mut t = vec![0; n + 1];
        // bring in the bits from the top, then n words of zeros
        for bit in (0..64 * n).rev() {
            let mut carry = if bit >= 32 * n { value.get(bit / 32 - n).copied().unwrap_or(0) >> (bit % 32) & 1 } else { 0 };
            for word in &mut t {
                (*word, carry) = (*word << 1 | carry, *word >> 31);
            }
            if self.at_least_m(&t) {
                self.subtract(&mut t);
            }
        }
        t.truncate(n);
        t
    }
    fn leave(&self, value: &[u32]) -> Vec<u32> {
        let mut one = vec![0; self.m.len()];
        one[0] = 1;
        self.step(value, &one)
    }

    pub fn multiply(&self, a: &[u32], b: &[u32]) -> Vec<u32> {
        self.leave(&self.step(&self.enter(a), &self.enter(b)))
    }

    pub fn power(&self, base: &[u32], exponent: &[u32]) -> Vec<u32> {
        let mut one = vec![0; self.m.len()];
        one[0] = 1;
        let (base, mut result) = (self.enter(base), self.enter(&one));
        let bits = 32 * exponent.len()
            - exponent
                .iter()
                .rev()
                .map(|w| w.leading_zeros() as usize)
                .scan(true, |go, z| {
                    let count = if *go { z } else { 0 };
                    *go &= z == 32;
                    Some(count)
                })
                .sum::<usize>();
        for bit in (0..bits).rev() {
            result = self.step(&result, &result);
            if exponent[bit / 32] >> (bit % 32) & 1 != 0 {
                result = self.step(&result, &base);
            }
        }
        self.leave(&result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(hex: &str) -> Vec<u32> {
        let digits: Vec<char> = hex.chars().collect();
        digits.rchunks(8).map(|c| u32::from_str_radix(&c.iter().collect::<String>(), 16).unwrap()).collect()
    }

    /// Reference values from Python: `pow(x, y, m)`, `x * y % m`, `x * y`.
    #[test]
    fn results_match_python() {
        let m = number("c7f1bc23a5b1d2e3f4051627384950617283940a5b6c7d8e9fa0b1c2d3e4f501");
        let x = number("0123456789abcdeffedcba98765432100f1e2d3c4b5a69788796a5b4c3d2e1f0");
        let y = number("8000000000000000000000000000000000000000000000000000000000010001");
        let modulus = Modulus::new(&m).unwrap();
        assert_eq!(modulus.power(&x, &y), number(POWER));
        assert_eq!(modulus.multiply(&x, &y), number(PRODUCT));
        assert_eq!(multiply(&x, &y), number(WHOLE));
        assert_eq!(modulus.power(&x, &[0; 8]), number(&format!("{:0>64}", 1)));
    }
    const POWER: &str = "3375f0983fe95d98109a49a75e3823c96fa0f2a1c6b5427c75125c0c5c0b0b59";
    const PRODUCT: &str = "88cb777f4fbf444a52c0536259e088ab5e9da76c1134a1d90fd5c79196e76238";
    const WHOLE: &str = concat!(
        "0091a2b3c4d5e6f7ff6e5d4c3b2a1908078f169e25ad34bc43cb52da61e9721b",
        "468acf13579bccccb97530eca864412e3c5a7896b4d2f10f2d4b6987a5c2e1f0"
    );
}

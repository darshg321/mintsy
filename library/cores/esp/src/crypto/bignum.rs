//! Numbers of up to 4096 bits as 32-bit words, lowest first: just what the RSA accelerator computes. In here they are made of pieces of
//! 64 bits, which is four times less to multiply.

fn pieces(words: &[u32]) -> Vec<u64> {
    words.chunks(2).map(|pair| u64::from(pair[0]) | u64::from(pair.get(1).copied().unwrap_or(0)) << 32).collect()
}
fn words(pieces: &[u64], count: usize) -> Vec<u32> {
    pieces.iter().flat_map(|piece| [*piece as u32, (*piece >> 32) as u32]).take(count).collect()
}

/// `sum += factor * other`, as long as `other`. Returns what has to be added behind that.
fn add_product(sum: &mut [u64], factor: u64, other: &[u64]) -> u64 {
    let mut carry = 0;
    for (piece, y) in sum.iter_mut().zip(other) {
        let all = u128::from(factor) * u128::from(*y) + u128::from(*piece) + u128::from(carry);
        (*piece, carry) = (all as u64, (all >> 64) as u64);
    }
    carry
}

/// `a * b`, as long as both together.
pub(super) fn multiply(a: &[u32], b: &[u32]) -> Vec<u32> {
    let (x, y) = (pieces(a), pieces(b));
    let mut out = vec![0; x.len() + y.len()];
    for (n, factor) in x.iter().enumerate() {
        out[n + y.len()] = add_product(&mut out[n..], *factor, &y);
    }
    words(&out, a.len() + b.len())
}

/// Arithmetic modulo an odd number, in Montgomery's form: a number `x` is kept as `x * r` modulo m, where `r` is the first power of
/// 2^64 that is longer than m.
pub(super) struct Modulus {
    m: Vec<u64>,
    /// `-1 / m` modulo 2^64.
    inverse: u64,
    /// Length of m in words, and of every result.
    words: usize,
}

impl Modulus {
    /// `None` for an even modulus, with which the accelerator gives no meaningful result either.
    pub fn new(m: &[u32]) -> Option<Self> {
        let words = m.len();
        let m = pieces(m);
        let low = *m.first().filter(|piece| *piece & 1 == 1)?;
        let inverse = (0..5).fold(low, |x, _| x.wrapping_mul(2_u64.wrapping_sub(low.wrapping_mul(x))));
        Some(Self { m, inverse: inverse.wrapping_neg(), words })
    }

    /// Bring a number below 2 m below m. `over` is what lies above its pieces.
    fn reduce(&self, value: &mut [u64], over: u64) {
        if over == 0 && value.iter().rev().lt(self.m.iter().rev()) {
            return;
        }
        let mut borrow = false;
        for (piece, m) in value.iter_mut().zip(&self.m) {
            let (a, first) = piece.overflowing_sub(*m);
            let (b, second) = a.overflowing_sub(u64::from(borrow));
            (*piece, borrow) = (b, first | second);
        }
    }

    /// `a * b / r` modulo m. One of them has to be below m.
    fn step(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        let n = self.m.len();
        let mut t = vec![0; n + 1];
        for x in a {
            let first = add_product(&mut t[..n], *x, b);
            let factor = t[0].wrapping_mul(self.inverse);
            let second = add_product(&mut t[..n], factor, &self.m);
            let top = u128::from(t[n]) + u128::from(first) + u128::from(second);
            t.copy_within(1..n, 0);
            (t[n - 1], t[n]) = (top as u64, (top >> 64) as u64);
        }
        let over = t[n];
        t.truncate(n);
        self.reduce(&mut t, over);
        t
    }

    /// `value * r` modulo m, by doubling. `value` is as long as m.
    fn enter(&self, value: &[u32]) -> Vec<u64> {
        let n = self.m.len();
        let value = pieces(value);
        let double = |t: &mut Vec<u64>, mut carry: u64| {
            for piece in &mut *t {
                (*piece, carry) = (*piece << 1 | carry, *piece >> 63);
            }
            self.reduce(t, carry);
        };
        let mut t = value.clone();
        if t.iter().rev().ge(self.m.iter().rev()) {
            // too large for a start: bring it in bit by bit
            t.fill(0);
            for bit in (0..64 * n).rev() {
                double(&mut t, value[bit / 64] >> (bit % 64) & 1);
            }
        }
        for _ in 0..64 * n {
            double(&mut t, 0);
        }
        t
    }

    pub fn multiply(&self, a: &[u32], b: &[u32]) -> Vec<u32> {
        words(&self.step(&self.enter(a), &pieces(b)), self.words)
    }

    pub fn power(&self, base: &[u32], exponent: &[u32]) -> Vec<u32> {
        let mut one = vec![0; self.words];
        one[0] = 1;
        let (base, mut result) = (self.enter(base), self.enter(&one));
        let bits = exponent.iter().rposition(|word| *word != 0).map_or(0, |last| 32 * last + 1 + exponent[last].ilog2() as usize);
        for bit in (0..bits).rev() {
            result = self.step(&result, &result);
            if exponent[bit / 32] >> (bit % 32) & 1 != 0 {
                result = self.step(&result, &base);
            }
        }
        words(&self.step(&result, &pieces(&one)), self.words)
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
        // factors that are larger than the modulus, and an odd number of words
        assert_eq!(modulus.multiply(&[u32::MAX; 8], &[u32::MAX; 8]), number(LARGE));
        let short = Modulus::new(&m[..7]).unwrap();
        assert_eq!(short.multiply(&x[..7], &[u32::MAX; 7]), number(SHORT));
        assert_eq!(short.power(&x[..7], &y[..7]), number(SHORT_POWER));
        assert_eq!(multiply(&x[..3], &y[5..]), number(ODD));
    }
    const LARGE: &str = "c2270097b1871ebae33510f0453f00ebb5666528ef4d53edc3741dd2346b822d";
    const SHORT: &str = "a3597e762a46dac71513ab7ccb0e5d318fdeb3901c591c0232cdfea5";
    const SHORT_POWER: &str = "7daeddb1e521dfd6f98f9a9833889c028e05c786107429822b628f69";
    const ODD: &str = "25ad34bc43cb52da61e970f8000000000000000000000000";
    const POWER: &str = "3375f0983fe95d98109a49a75e3823c96fa0f2a1c6b5427c75125c0c5c0b0b59";
    const PRODUCT: &str = "88cb777f4fbf444a52c0536259e088ab5e9da76c1134a1d90fd5c79196e76238";
    const WHOLE: &str = concat!(
        "0091a2b3c4d5e6f7ff6e5d4c3b2a1908078f169e25ad34bc43cb52da61e9721b",
        "468acf13579bccccb97530eca864412e3c5a7896b4d2f10f2d4b6987a5c2e1f0"
    );
}

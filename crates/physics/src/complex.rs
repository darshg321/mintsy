//! Complex numbers and dense systems of them.
use serde::Serialize;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub};

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
pub struct Complex {
    pub re: f64,
    pub im: f64,
}

pub const ZERO: Complex = Complex { re: 0.0, im: 0.0 };
pub const ONE: Complex = Complex { re: 1.0, im: 0.0 };

impl Complex {
    pub fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    pub fn size(self) -> f64 {
        self.re.hypot(self.im)
    }

    #[must_use]
    pub fn conjugate(self) -> Self {
        Self { re: self.re, im: -self.im }
    }

    /// e to the power of j times the angle.
    pub fn turned(angle: f64) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self { re: cos, im: sin }
    }
}

impl From<f64> for Complex {
    fn from(re: f64) -> Self {
        Self { re, im: 0.0 }
    }
}

impl Add for Complex {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self { re: self.re + other.re, im: self.im + other.im }
    }
}

impl AddAssign for Complex {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Sub for Complex {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self { re: self.re - other.re, im: self.im - other.im }
    }
}

impl Neg for Complex {
    type Output = Self;
    fn neg(self) -> Self {
        Self { re: -self.re, im: -self.im }
    }
}

impl Mul for Complex {
    type Output = Self;
    fn mul(self, other: Self) -> Self {
        Self { re: self.re * other.re - self.im * other.im, im: self.re * other.im + self.im * other.re }
    }
}

impl Mul<f64> for Complex {
    type Output = Self;
    fn mul(self, factor: f64) -> Self {
        Self { re: self.re * factor, im: self.im * factor }
    }
}

impl Div for Complex {
    type Output = Self;
    fn div(self, other: Self) -> Self {
        let square = other.re * other.re + other.im * other.im;
        self * other.conjugate() * (1.0 / square)
    }
}

/// A square matrix with real and imaginary parts apart, so that the processor can work on several cells at once.
#[derive(Debug, Clone)]
pub struct Matrix {
    size: usize,
    re: Vec<f64>,
    im: Vec<f64>,
}

impl Matrix {
    pub fn new(size: usize) -> Self {
        Self { size, re: vec![0.0; size * size], im: vec![0.0; size * size] }
    }

    pub fn set(&mut self, row: usize, column: usize, value: Complex) {
        self.re[row * self.size + column] = value.re;
        self.im[row * self.size + column] = value.im;
    }

    pub fn get(&self, row: usize, column: usize) -> Complex {
        Complex { re: self.re[row * self.size + column], im: self.im[row * self.size + column] }
    }

    fn swap_rows(&mut self, one: usize, other: usize) {
        if one != other {
            for column in 0..self.size {
                self.re.swap(one * self.size + column, other * self.size + column);
                self.im.swap(one * self.size + column, other * self.size + column);
            }
        }
    }

    /// Row `row` minus `factor` times row `up`, for the columns in the range. `up` lies above.
    fn take_off(&mut self, row: usize, up: usize, factor: Complex, columns: std::ops::Range<usize>) {
        let size = self.size;
        let (above, below) = self.re.split_at_mut(row * size);
        let (up_re, re) = (&above[up * size..][columns.clone()], &mut below[columns.clone()]);
        let (above, below) = self.im.split_at_mut(row * size);
        let (up_im, im) = (&above[up * size..][columns.clone()], &mut below[columns]);
        for (((re, im), up_re), up_im) in re.iter_mut().zip(im).zip(up_re).zip(up_im) {
            *re -= factor.re * up_re - factor.im * up_im;
            *im -= factor.re * up_im + factor.im * up_re;
        }
    }

    /// Solves for one right side in place, by elimination in blocks with the largest pivot of the column. `None` if singular.
    pub fn solve(mut self, side: &mut [Complex]) -> Option<()> {
        const BLOCK: usize = 32;
        let size = self.size;
        for start in (0..size).step_by(BLOCK) {
            let end = (start + BLOCK).min(size);
            for pivot in start..end {
                let largest = |row: &usize| self.re[row * size + pivot].hypot(self.im[row * size + pivot]);
                let best = (pivot..size).max_by(|a, b| largest(a).total_cmp(&largest(b)))?;
                self.swap_rows(best, pivot);
                side.swap(best, pivot);
                let divisor = self.get(pivot, pivot);
                if divisor.size() == 0.0 || !divisor.size().is_finite() {
                    return None;
                }
                for row in pivot + 1..size {
                    let factor = self.get(row, pivot) / divisor;
                    self.set(row, pivot, factor);
                    self.take_off(row, pivot, factor, pivot + 1..end);
                }
            }
            for row in start + 1..size {
                for up in start..row.min(end) {
                    let factor = self.get(row, up);
                    self.take_off(row, up, factor, end..size);
                }
            }
        }
        for row in 0..size {
            let mut sum = side[row];
            for column in 0..row {
                sum = sum - self.get(row, column) * side[column];
            }
            side[row] = sum;
        }
        for row in (0..size).rev() {
            let mut sum = side[row];
            for column in row + 1..size {
                sum = sum - self.get(row, column) * side[column];
            }
            side[row] = sum / self.get(row, row);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_larger_than_a_block_is_solved() {
        const SIZE: usize = 75;
        // numbers without a pattern, zero on the diagonal so that rows have to be swapped
        let cell = |row: usize, column: usize| {
            let seed = ((row * 7919 + column * 104_729 + 13) % 1009) as f64 / 1009.0;
            if row == column { ZERO } else { Complex::new(seed - 0.5, (seed * 17.0).fract() - 0.5) }
        };
        let mut matrix = Matrix::new(SIZE);
        let truth: Vec<Complex> = (0..SIZE).map(|i| Complex::new(i as f64 * 0.1 - 3.0, 1.0 - i as f64 * 0.03)).collect();
        let mut side = vec![ZERO; SIZE];
        for (row, side) in side.iter_mut().enumerate() {
            for (column, truth) in truth.iter().enumerate() {
                matrix.set(row, column, cell(row, column));
                *side += cell(row, column) * *truth;
            }
        }
        matrix.solve(&mut side).expect("not singular");
        for (found, truth) in side.iter().zip(&truth) {
            assert!((*found - *truth).size() < 1e-9, "{found:?} {truth:?}");
        }
        assert!(Matrix::new(3).solve(&mut [ONE; 3]).is_none());
    }
}

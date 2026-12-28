//! Eigenvalues and eigenvectors of a real matrix: how a linear network falls to rest. Reduction to Hessenberg form, then the shifted QR
//! algorithm (Martin and Wilkinson, Handbook for Automatic Computation, vol. II, 1971: orthes and hqr2; laid out as in JAMA, public domain).
#![allow(clippy::many_single_char_names)] // the names of the published algorithm
use crate::dense::Matrix;

/// One way of falling to rest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    /// exp(rate·t)
    Real(f64),
    /// The first of two that belong together: exp(rate·t) times a turn by turn·t.
    Pair { rate: f64, turn: f64 },
    /// The second one of a pair.
    Second,
}

/// A = V·D·V⁻¹ with D made of the modes: a pair is the block [rate, turn; -turn, rate].
#[derive(Debug, Clone)]
pub struct Modes {
    pub modes: Vec<Mode>,
    pub vectors: Matrix,
}

struct Work {
    size: usize,
    real: Vec<f64>,
    imaginary: Vec<f64>,
    v: Vec<Vec<f64>>,
    h: Vec<Vec<f64>>,
}

/// `None` if it does not converge, which happens only with numbers that are not finite.
pub fn modes(matrix: &Matrix, size: usize) -> Option<Modes> {
    let h: Vec<Vec<f64>> = (0..size).map(|row| matrix.row(row).to_vec()).collect();
    if h.iter().flatten().any(|value| !value.is_finite()) {
        return None;
    }
    let identity = (0..size).map(|row| (0..size).map(|column| f64::from(u8::from(row == column))).collect()).collect();
    let mut work = Work { size, real: vec![0.0; size], imaginary: vec![0.0; size], v: identity, h };
    work.reduce();
    work.converge()?;
    let mut modes = Vec::with_capacity(size);
    for (rate, turn) in work.real.iter().zip(&work.imaginary) {
        modes.push(match *turn {
            0.0 => Mode::Real(*rate),
            turn if turn > 0.0 => Mode::Pair { rate: *rate, turn },
            _ => Mode::Second,
        });
    }
    let mut vectors = Matrix::new(size);
    for (row, values) in work.v.iter().enumerate() {
        vectors.row_mut(row).copy_from_slice(values);
    }
    Some(Modes { modes, vectors })
}

fn divide(xr: f64, xi: f64, yr: f64, yi: f64) -> (f64, f64) {
    if yr.abs() > yi.abs() {
        let r = yi / yr;
        let d = yr + r * yi;
        ((xr + r * xi) / d, (xi - r * xr) / d)
    } else {
        let r = yr / yi;
        let d = yi + r * yr;
        ((r * xr + xi) / d, (r * xi - xr) / d)
    }
}

impl Work {
    /// Householder reflections to a matrix that is zero below the first subdiagonal.
    fn reduce(&mut self) {
        let (n, high) = (self.size, self.size.saturating_sub(1));
        let mut ort = vec![0.0; n];
        for m in 1..high {
            let scale: f64 = (m..=high).map(|i| self.h[i][m - 1].abs()).sum();
            if scale == 0.0 {
                continue;
            }
            let mut square = 0.0;
            for i in (m..=high).rev() {
                ort[i] = self.h[i][m - 1] / scale;
                square += ort[i] * ort[i];
            }
            let g = if ort[m] > 0.0 { -square.sqrt() } else { square.sqrt() };
            square -= ort[m] * g;
            ort[m] -= g;
            for j in m..n {
                let f = (m..=high).rev().map(|i| ort[i] * self.h[i][j]).sum::<f64>() / square;
                (m..=high).for_each(|i| self.h[i][j] -= f * ort[i]);
            }
            for row in &mut self.h {
                let f = (m..=high).rev().map(|j| ort[j] * row[j]).sum::<f64>() / square;
                (m..=high).for_each(|j| row[j] -= f * ort[j]);
            }
            ort[m] *= scale;
            self.h[m][m - 1] = scale * g;
        }
        for m in (1..high).rev() {
            if self.h[m][m - 1] == 0.0 {
                continue;
            }
            for i in m + 1..=high {
                ort[i] = self.h[i][m - 1];
            }
            for j in m..=high {
                // two divisions avoid an underflow
                let g = (m..=high).map(|i| ort[i] * self.v[i][j]).sum::<f64>() / ort[m] / self.h[m][m - 1];
                (m..=high).for_each(|i| self.v[i][j] += g * ort[i]);
            }
        }
    }

    fn converge(&mut self) -> Option<()> {
        const MOST: usize = 100;
        let size = self.size;
        let norm: f64 =
            (0..size).flat_map(|i| (i.saturating_sub(1)..size).map(move |j| (i, j))).map(|(i, j)| self.h[i][j].abs()).sum();
        let mut shift = 0.0;
        let mut rounds = 0;
        // the eigenvalues are found from the last one upwards; `left` is how many are still to be found
        let mut left = size;
        while left > 0 {
            let n = left - 1;
            let mut l = n;
            while l > 0 {
                let mut s = self.h[l - 1][l - 1].abs() + self.h[l][l].abs();
                if s == 0.0 {
                    s = norm;
                }
                if self.h[l][l - 1].abs() < f64::EPSILON * s {
                    break;
                }
                l -= 1;
            }
            if l == n {
                self.h[n][n] += shift;
                self.real[n] = self.h[n][n];
                self.imaginary[n] = 0.0;
                left -= 1;
                rounds = 0;
            } else if l + 1 == n {
                self.pair(n, shift);
                left -= 2;
                rounds = 0;
            } else {
                rounds += 1;
                if rounds > MOST {
                    return None;
                }
                self.sweep(l, n, &mut shift, rounds);
            }
        }
        if norm > 0.0 {
            self.substitute(norm);
        }
        Some(())
    }

    /// The last two rows are a block of their own.
    fn pair(&mut self, n: usize, shift: f64) {
        let w = self.h[n][n - 1] * self.h[n - 1][n];
        let mut p = (self.h[n - 1][n - 1] - self.h[n][n]) / 2.0;
        let mut q = p * p + w;
        let mut z = q.abs().sqrt();
        self.h[n][n] += shift;
        self.h[n - 1][n - 1] += shift;
        let x = self.h[n][n];
        if q < 0.0 {
            self.real[n - 1] = x + p;
            self.real[n] = x + p;
            self.imaginary[n - 1] = z;
            self.imaginary[n] = -z;
            return;
        }
        z = if p >= 0.0 { p + z } else { p - z };
        self.real[n - 1] = x + z;
        self.real[n] = if z == 0.0 { x + z } else { x - w / z };
        self.imaginary[n - 1] = 0.0;
        self.imaginary[n] = 0.0;
        let x = self.h[n][n - 1];
        let s = x.abs() + z.abs();
        (p, q) = (x / s, z / s);
        let r = p.hypot(q);
        (p, q) = (p / r, q / r);
        for j in n - 1..self.size {
            let z = self.h[n - 1][j];
            self.h[n - 1][j] = q * z + p * self.h[n][j];
            self.h[n][j] = q * self.h[n][j] - p * z;
        }
        for row in self.h.iter_mut().take(n + 1).chain(&mut self.v) {
            let z = row[n - 1];
            row[n - 1] = q * z + p * row[n];
            row[n] = q * row[n] - p * z;
        }
    }

    /// A double step of the QR algorithm on rows l to n.
    fn sweep(&mut self, l: usize, n: usize, shift: &mut f64, rounds: usize) {
        let mut x = self.h[n][n];
        let mut y = self.h[n - 1][n - 1];
        let mut w = self.h[n][n - 1] * self.h[n - 1][n];
        if rounds == 10 {
            // Wilkinson's shift for matrices that go round in circles
            *shift += x;
            (0..=n).for_each(|i| self.h[i][i] -= x);
            let s = self.h[n][n - 1].abs() + self.h[n - 1][n - 2].abs();
            (x, y, w) = (0.75 * s, 0.75 * s, -0.4375 * s * s);
        }
        if rounds == 30 {
            let mut s = (y - x) / 2.0;
            s = s * s + w;
            if s > 0.0 {
                s = if y < x { -s.sqrt() } else { s.sqrt() };
                s = x - w / ((y - x) / 2.0 + s);
                (0..=n).for_each(|i| self.h[i][i] -= s);
                *shift += s;
                (x, y, w) = (0.964, 0.964, 0.964);
            }
        }
        let h = &self.h;
        let (mut p, mut q, mut r);
        let mut m = n - 2;
        loop {
            let z = h[m][m];
            let (from_x, from_y) = (x - z, y - z);
            p = (from_x * from_y - w) / h[m + 1][m] + h[m][m + 1];
            q = h[m + 1][m + 1] - z - from_x - from_y;
            r = h[m + 2][m + 1];
            let s = p.abs() + q.abs() + r.abs();
            if s > 0.0 {
                (p, q, r) = (p / s, q / s, r / s);
            }
            if m == l {
                break;
            }
            let small = p.abs() * (h[m - 1][m - 1].abs() + z.abs() + h[m + 1][m + 1].abs());
            if h[m][m - 1].abs() * (q.abs() + r.abs()) < f64::EPSILON * small {
                break;
            }
            m -= 1;
        }
        for i in m + 2..=n {
            self.h[i][i - 2] = 0.0;
            if i > m + 2 {
                self.h[i][i - 3] = 0.0;
            }
        }
        for k in m..n {
            let last = k + 1 == n;
            if k != m {
                p = self.h[k][k - 1];
                q = self.h[k + 1][k - 1];
                r = if last { 0.0 } else { self.h[k + 2][k - 1] };
                x = p.abs() + q.abs() + r.abs();
                if x == 0.0 {
                    continue;
                }
                (p, q, r) = (p / x, q / x, r / x);
            }
            let s = if p < 0.0 { -(p * p + q * q + r * r).sqrt() } else { (p * p + q * q + r * r).sqrt() };
            if s == 0.0 {
                continue;
            }
            if k != m {
                self.h[k][k - 1] = -s * x;
            } else if l != m {
                self.h[k][k - 1] = -self.h[k][k - 1];
            }
            p += s;
            x = p / s;
            y = q / s;
            let z = r / s;
            q /= p;
            r /= p;
            for j in k..self.size {
                let mut sum = self.h[k][j] + q * self.h[k + 1][j];
                if !last {
                    sum += r * self.h[k + 2][j];
                    self.h[k + 2][j] -= sum * z;
                }
                self.h[k][j] -= sum * x;
                self.h[k + 1][j] -= sum * y;
            }
            let rows = n.min(k + 3) + 1;
            for row in self.h.iter_mut().take(rows).chain(&mut self.v) {
                let mut sum = x * row[k] + y * row[k + 1];
                if !last {
                    sum += z * row[k + 2];
                    row[k + 2] -= sum * r;
                }
                row[k] -= sum;
                row[k + 1] -= sum * q;
            }
        }
    }

    /// Vectors of the triangular form, then of the matrix itself.
    fn substitute(&mut self, norm: f64) {
        let size = self.size;
        let h = &mut self.h;
        for n in (0..size).rev() {
            let (p, q) = (self.real[n], self.imaginary[n]);
            if q == 0.0 {
                let (mut l, mut z, mut s) = (n, 0.0, 0.0);
                h[n][n] = 1.0;
                for i in (0..n).rev() {
                    let w = h[i][i] - p;
                    let r: f64 = (l..=n).map(|j| h[i][j] * h[j][n]).sum();
                    if self.imaginary[i] < 0.0 {
                        (z, s) = (w, r);
                        continue;
                    }
                    l = i;
                    if self.imaginary[i] == 0.0 {
                        h[i][n] = if w == 0.0 { -r / (f64::EPSILON * norm) } else { -r / w };
                    } else {
                        let (x, y) = (h[i][i + 1], h[i + 1][i]);
                        let q = (self.real[i] - p).powi(2) + self.imaginary[i].powi(2);
                        let t = (x * s - z * r) / q;
                        h[i][n] = t;
                        h[i + 1][n] = if x.abs() > z.abs() { (-r - w * t) / x } else { (-s - y * t) / z };
                    }
                    let t = h[i][n].abs();
                    if f64::EPSILON * t * t > 1.0 {
                        (i..=n).for_each(|j| h[j][n] /= t);
                    }
                }
            } else if q < 0.0 {
                let mut l = n - 1;
                if h[n][n - 1].abs() > h[n - 1][n].abs() {
                    h[n - 1][n - 1] = q / h[n][n - 1];
                    h[n - 1][n] = -(h[n][n] - p) / h[n][n - 1];
                } else {
                    let (re, im) = divide(0.0, -h[n - 1][n], h[n - 1][n - 1] - p, q);
                    h[n - 1][n - 1] = re;
                    h[n - 1][n] = im;
                }
                h[n][n - 1] = 0.0;
                h[n][n] = 1.0;
                let (mut z, mut r, mut s) = (0.0, 0.0, 0.0);
                for i in (0..n.saturating_sub(1)).rev() {
                    let ra: f64 = (l..=n).map(|j| h[i][j] * h[j][n - 1]).sum();
                    let sa: f64 = (l..=n).map(|j| h[i][j] * h[j][n]).sum();
                    let w = h[i][i] - p;
                    if self.imaginary[i] < 0.0 {
                        (z, r, s) = (w, ra, sa);
                        continue;
                    }
                    l = i;
                    if self.imaginary[i] == 0.0 {
                        let (re, im) = divide(-ra, -sa, w, q);
                        h[i][n - 1] = re;
                        h[i][n] = im;
                    } else {
                        let (x, y) = (h[i][i + 1], h[i + 1][i]);
                        let mut vr = (self.real[i] - p).powi(2) + self.imaginary[i].powi(2) - q * q;
                        let vi = (self.real[i] - p) * 2.0 * q;
                        if vr == 0.0 && vi == 0.0 {
                            vr = f64::EPSILON * norm * (w.abs() + q.abs() + x.abs() + y.abs() + z.abs());
                        }
                        let (re, im) = divide(x * r - z * ra + q * sa, x * s - z * sa - q * ra, vr, vi);
                        h[i][n - 1] = re;
                        h[i][n] = im;
                        if x.abs() > z.abs() + q.abs() {
                            h[i + 1][n - 1] = (-ra - w * re + q * im) / x;
                            h[i + 1][n] = (-sa - w * im - q * re) / x;
                        } else {
                            let (re, im) = divide(-r - y * re, -s - y * im, z, q);
                            h[i + 1][n - 1] = re;
                            h[i + 1][n] = im;
                        }
                    }
                    let t = h[i][n - 1].abs().max(h[i][n].abs());
                    if f64::EPSILON * t * t > 1.0 {
                        for row in &mut h[i..=n] {
                            row[n - 1] /= t;
                            row[n] /= t;
                        }
                    }
                }
            }
        }
        for row in &mut self.v {
            for j in (0..size).rev() {
                row[j] = (0..=j).map(|k| row[k] * h[k][j]).sum();
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn matrix(rows: &[&[f64]]) -> Matrix {
        let mut matrix = Matrix::new(rows.len());
        rows.iter().enumerate().for_each(|(at, row)| matrix.row_mut(at).copy_from_slice(row));
        matrix
    }

    /// Largest entry of A·V - V·D.
    fn error(a: &Matrix, found: &Modes) -> f64 {
        let size = found.modes.len();
        let v = &found.vectors;
        let mut worst: f64 = 0.0;
        for row in 0..size {
            for column in 0..size {
                let left: f64 = (0..size).map(|k| a.row(row)[k] * v.row(k)[column]).sum();
                let right = match found.modes[column] {
                    Mode::Real(rate) => v.row(row)[column] * rate,
                    Mode::Pair { rate, turn } => v.row(row)[column] * rate - v.row(row)[column + 1] * turn,
                    Mode::Second => {
                        let Mode::Pair { rate, turn } = found.modes[column - 1] else { panic!("a second one without a first") };
                        v.row(row)[column - 1] * turn + v.row(row)[column] * rate
                    }
                };
                worst = worst.max((left - right).abs());
            }
        }
        worst
    }

    #[test]
    fn known_eigenvalues() {
        // companion matrix of (x+1)(x+2)(x²+2x+5): -1, -2, -1 ± 2j
        let a = matrix(&[&[-5.0, -13.0, -19.0, -10.0], &[1.0, 0.0, 0.0, 0.0], &[0.0, 1.0, 0.0, 0.0], &[0.0, 0.0, 1.0, 0.0]]);
        let found = modes(&a, 4).unwrap();
        assert!(error(&a, &found) < 1e-10);
        let mut reals: Vec<f64> =
            found.modes.iter().filter_map(|m| if let Mode::Real(rate) = m { Some(*rate) } else { None }).collect();
        reals.sort_by(f64::total_cmp);
        assert!((reals[0] + 2.0).abs() < 1e-10 && (reals[1] + 1.0).abs() < 1e-10);
        let pair =
            found.modes.iter().find_map(|m| if let Mode::Pair { rate, turn } = m { Some((*rate, *turn)) } else { None }).unwrap();
        assert!((pair.0 + 1.0).abs() < 1e-10 && (pair.1 - 2.0).abs() < 1e-10);
    }

    #[test]
    fn many_sizes_of_arbitrary_matrices() {
        let mut seed = 1_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / f64::from(1_u32 << 31) - 0.5
        };
        for size in [1, 2, 3, 5, 8, 20, 60] {
            let mut a = Matrix::new(size);
            (0..size).for_each(|row| a.row_mut(row).iter_mut().for_each(|cell| *cell = next()));
            let found = modes(&a, size).unwrap();
            assert!(error(&a, &found) < 1e-9, "{size}: {}", error(&a, &found));
        }
    }
}

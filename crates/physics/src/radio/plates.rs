//! Flat rectangles of copper and what they do to each other when nothing moves: the mean of one over the distance between all their points.

/// Sides along the axes, everything in metres. `z` counts from the front of the board to its back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plate {
    pub x: [f64; 2],
    pub y: [f64; 2],
    pub z: f64,
}

impl Plate {
    pub fn middle(&self) -> [f64; 3] {
        [f64::midpoint(self.x[0], self.x[1]), f64::midpoint(self.y[0], self.y[1]), self.z]
    }

    pub fn sides(&self) -> [f64; 2] {
        [self.x[1] - self.x[0], self.y[1] - self.y[0]]
    }

    /// Mean of the square of the distance between a point of this one and a point of the other.
    pub fn mean_square(&self, other: &Self) -> f64 {
        let (a, b) = (self.middle(), other.middle());
        let ([aw, ah], [bw, bh]) = (self.sides(), other.sides());
        let square = |x: f64| x * x;
        square(a[0] - b[0])
            + square(a[1] - b[1])
            + square(a[2] - b[2])
            + (square(aw) + square(ah) + square(bw) + square(bh)) / 12.0
    }

    /// Mean of one over the distance between a point of this one and a point of the other, their planes `apart`.
    /// The integral in closed form is that of Ruehli and Brennan, IEEE Trans. MTT 21 (1973) 76, eq. 14.
    pub fn mean_inverse(&self, other: &Self, apart: f64) -> f64 {
        const FAR: f64 = 5.0;
        let (a, b) = (self.middle(), other.middle());
        let ([aw, ah], [bw, bh]) = (self.sides(), other.sides());
        let (dx, dy) = ((a[0] - b[0]).abs(), (a[1] - b[1]).abs());
        let square = dx * dx + dy * dy + apart * apart;
        let largest = aw.max(ah).max(bw).max(bh);
        if square > (FAR * largest).powi(2) {
            // the next term of the series for points far away
            let (x, y) = (aw * aw + bw * bw, ah * ah + bh * bh);
            let bent = (x * (3.0 * dx * dx / square - 1.0) + y * (3.0 * dy * dy / square - 1.0)) / (24.0 * square);
            return (1.0 + bent) / square.sqrt();
        }
        let ends = |middle: f64, one: f64, other: f64| {
            let (half, less) = (f64::midpoint(one, other), (one - other) / 2.0);
            [middle - half, middle + less, middle + half, middle - less]
        };
        let (xs, ys) = (ends(dx, aw, bw), ends(dy, ah, bh));
        let c = apart;
        // logarithm of a sum that is zero where its factor is zero too
        let log = |sum: f64| if sum > 0.0 { sum.ln() } else { 0.0 };
        let mut sum = 0.0;
        for (i, x) in xs.into_iter().enumerate() {
            for (j, y) in ys.into_iter().enumerate() {
                let r = (x * x + y * y + c * c).sqrt();
                // ln(x + r) loses its figures for a negative x; ln(y² + c²) - ln(r - x) is the same
                let safe = |x: f64, y: f64| {
                    if x >= 0.0 { log(x + r) } else { log(y * y + c * c) - log(r - x) }
                };
                let corner = (y * y - c * c) / 2.0 * x * safe(x, y) + (x * x - c * c) / 2.0 * y * safe(y, x)
                    - (y * y - 2.0 * c * c + x * x) * r / 6.0
                    - if c == 0.0 { 0.0 } else { y * c * x * (x * y).atan2(r * c) };
                sum += if (i + j) % 2 == 0 { corner } else { -corner };
            }
        }
        sum / (aw * ah * bw * bh)
    }
}

/// The same for two straight round wires side by side, their middles `shift` apart along them and `apart` across;
/// a wire with itself has its radius across.
pub fn wires_inverse(one: f64, other: f64, shift: f64, apart: f64) -> f64 {
    let part = |u: f64| u * (u / apart).asinh() - u.hypot(apart);
    let half = f64::midpoint(one, other);
    let less = (one - other) / 2.0;
    (part(shift + half) + part(shift - half) - part(shift + less) - part(shift - less)) / (one * other)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn by_sums(a: &Plate, b: &Plate, apart: f64) -> f64 {
        const N: usize = 24;
        let at = |range: [f64; 2], i: usize| range[0] + (range[1] - range[0]) * (i as f64 + 0.5) / N as f64;
        let mut sum = 0.0;
        for i in 0..N {
            for j in 0..N {
                for k in 0..N {
                    for l in 0..N {
                        let (dx, dy) = (at(a.x, i) - at(b.x, k), at(a.y, j) - at(b.y, l));
                        sum += 1.0 / (dx * dx + dy * dy + apart * apart).sqrt();
                    }
                }
            }
        }
        sum / (N as f64).powi(4)
    }

    #[test]
    fn the_closed_form_is_the_sum_over_all_points() {
        let plate = |x: [f64; 2], y: [f64; 2]| Plate { x, y, z: 0.0 };
        let one = plate([0.0, 1.0], [0.0, 3.0]);
        for (other, apart) in [
            (plate([1.5, 2.0], [0.0, 1.0]), 0.0),
            (plate([-4.0, -1.0], [2.0, 6.0]), 0.7),
            (plate([0.0, 1.0], [0.0, 3.0]), 0.8),
            (plate([20.0, 23.0], [5.0, 6.0]), 0.0),
        ] {
            let (exact, summed) = (one.mean_inverse(&other, apart), by_sums(&one, &other, apart));
            assert!((exact / summed - 1.0).abs() < 2e-3, "{exact} {summed}");
        }
        // a square with itself: 4 ln(1 + √2) - 4 (√2 - 1) / 3, over the side (Durand, Électrostatique I)
        let square = plate([0.0, 2.0], [0.0, 2.0]);
        let known = (4.0 * (1.0 + 2f64.sqrt()).ln() - 4.0 * (2f64.sqrt() - 1.0) / 3.0) / 2.0;
        assert!((square.mean_inverse(&square, 0.0) / known - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_wire_has_the_inductance_of_the_books() {
        // Grover, Inductance Calculations, eq. 7 without the field inside: 2 l (ln(2 l / r) - 1) nH and cm, for a thin wire
        let (length, radius) = (0.1, 0.0001);
        let henry = 1e-7 * length * length * wires_inverse(length, length, 0.0, radius);
        let known = 2e-7 * length * ((2.0 * length / radius).ln() - 1.0);
        assert!((henry / known - 1.0).abs() < 2e-3, "{henry} {known}");
    }
}

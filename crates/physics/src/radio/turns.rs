//! How the current crowds in lines that run beside each other in the same direction, as the turns of a coil do.
use super::plates::wires_inverse;
use crate::complex::{Complex, Matrix, ONE, ZERO};
use crate::matter::{COPPER, MU_0};
use std::f64::consts::{PI, TAU};

/// Resistance at a frequency over that at direct current, for lines side by side that all carry the same current: each cut into threads that share
/// the current as their inductance and resistance tell them (Weeks et al., IBM J. Res. Dev. 23 (1979) 652). Positions of the middles, widths and
/// thickness in metres.
pub fn crowding(lines: &[(f64, f64)], thickness: f64, hertz: f64) -> Option<f64> {
    const MOST_LINES: usize = 10;
    const MOST_ACROSS: f64 = 24.0;
    let lines = &lines[..lines.len().min(MOST_LINES)];
    let omega = TAU * hertz;
    let skin = (COPPER / (PI * hertz * MU_0)).sqrt();
    let down = (thickness / skin * 1.5).ceil().clamp(3.0, 8.0) as usize;
    let high = thickness / down as f64;
    // line, x, y, width of the thread
    let mut threads: Vec<(usize, f64, f64, f64)> = Vec::new();
    for (line, (middle, width)) in lines.iter().enumerate() {
        let across = (width / high).clamp(3.0, MOST_ACROSS).ceil();
        let wide = width / across;
        for i in 0..across as usize {
            let x = middle - width / 2.0 + (i as f64 + 0.5) * wide;
            threads.extend((0..down).map(|j| (line, x, j as f64 * high, wide)));
        }
    }
    let size = threads.len() + lines.len();
    let mut system = Matrix::new(size);
    let ohms = |wide: f64| COPPER / (wide * high);
    for (i, one) in threads.iter().enumerate() {
        for (j, other) in threads.iter().enumerate() {
            // mean distance of a rectangle to itself (Grover, table 3)
            let apart = if i == j { 0.2235 * (one.3 + high) } else { (one.1 - other.1).hypot(one.2 - other.2) };
            let resistance = if i == j { ohms(one.3) } else { 0.0 };
            system.set(i, j, Complex::new(resistance, -omega * MU_0 / TAU * apart.ln()));
        }
        // the voltage along a line is the same for all its threads, and their currents make its current
        system.set(i, threads.len() + one.0, -ONE);
        system.set(threads.len() + one.0, i, ONE);
    }
    let mut amps = vec![ZERO; size];
    amps[threads.len()..].fill(ONE);
    system.solve(&mut amps)?;
    let heat: f64 = threads.iter().zip(&amps).map(|((.., wide), amps)| ohms(*wide) * amps.size().powi(2)).sum();
    let direct: f64 = lines.iter().map(|(_, width)| COPPER / (width * thickness)).sum();
    Some(heat / direct)
}

/// A straight piece of line in space, metres.
#[derive(Debug, Clone, Copy)]
pub struct Piece {
    pub from: [f64; 3],
    pub to: [f64; 3],
    /// Mean distance of the cross-section to itself.
    pub thick: f64,
}

pub fn minus(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Piece {
    pub fn vector(&self) -> [f64; 3] {
        minus(self.to, self.from)
    }

    pub fn length(&self) -> f64 {
        dot(self.vector(), self.vector()).sqrt()
    }

    /// Sum over the piece of one over the distance to a point.
    pub fn inverse(&self, p: [f64; 3]) -> f64 {
        let (length, way) = (self.length(), self.vector());
        if length == 0.0 {
            return 0.0;
        }
        let off = minus(p, self.from);
        let along = dot(off, way) / length;
        let aside = (dot(off, off) - along * along).max(0.0) + self.thick * self.thick;
        let aside = aside.sqrt();
        ((length - along) / aside).asinh() + (along / aside).asinh()
    }
}

/// Inductance of pieces that carry the same current one after the other (Neumann; Grover, Inductance Calculations, 1946).
pub fn inductance(pieces: &[Piece]) -> f64 {
    /// Points and weights of Gauss on a piece.
    const GAUSS: [(f64, f64); 3] = [(0.112_701_665, 5.0 / 18.0), (0.5, 8.0 / 18.0), (0.887_298_335, 5.0 / 18.0)];
    let mut sum = 0.0;
    for (i, one) in pieces.iter().enumerate() {
        let (way, length) = (one.vector(), one.length());
        if length == 0.0 {
            continue;
        }
        sum += length * length * wires_inverse(length, length, 0.0, one.thick);
        for other in &pieces[..i] {
            let along = dot(way, other.vector());
            if along == 0.0 {
                continue;
            }
            let at = |share: f64| [0, 1, 2].map(|axis| one.from[axis] + way[axis] * share);
            let mean: f64 = GAUSS.iter().map(|(share, weight)| weight * other.inverse(at(*share))).sum();
            sum += 2.0 * along * mean / other.length().max(1e-12);
        }
    }
    sum * MU_0 / (2.0 * TAU)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn ring(radius: f64, thick: f64, z: f64, count: usize) -> Vec<Piece> {
        let at = |i: usize| {
            let angle = TAU * i as f64 / count as f64;
            [radius * angle.cos(), radius * angle.sin(), z]
        };
        (0..count).map(|i| Piece { from: at(i), to: at(i + 1), thick }).collect()
    }

    #[test]
    fn a_ring_has_the_inductance_of_the_books() {
        // Grover, eq. 119a without the field inside the wire: µ0 a (ln(8 a / r) - 2)
        let (radius, wire) = (0.02, 0.0001);
        let known = MU_0 * radius * ((8.0 * radius / wire).ln() - 2.0);
        let found = inductance(&ring(radius, wire, 0.0, 180));
        assert!((found / known - 1.0).abs() < 2e-3, "{found} {known}");
    }

    #[test]
    fn skin_and_neighbours_raise_the_resistance() {
        // a wide thin line alone at a depth of skin far above its thickness is as at direct current
        let slow = crowding(&[(0.0, 0.3e-3)], 35e-6, 1e3).unwrap();
        assert!((slow - 1.0).abs() < 1e-3, "{slow}");
        // a round wire is known in closed form; a square of the same section comes near it (Terman, Radio Engineers' Handbook, 1943, p. 30-36):
        // at 100 kHz a square copper bar of 1 mm has its edge at 4.8 depths of skin
        let depth = (COPPER / (std::f64::consts::PI * 1e5 * MU_0)).sqrt();
        let round = {
            let radius: f64 = 1e-3 / std::f64::consts::PI.sqrt();
            // for a wire that is thick against the depth: a / (2 d) + 1/4 + 3 d / (32 a)
            radius / (2.0 * depth) + 0.25 + 3.0 * depth / (32.0 * radius)
        };
        let square = crowding(&[(0.0, 1e-3)], 1e-3, 1e5).unwrap();
        // the corners carry a little more of it than the round wire
        assert!((square / round - 1.0).abs() < 0.15, "{square} {round}");
        // eight lines side by side: more than one alone
        let row: Vec<(f64, f64)> = (0..8).map(|i| (f64::from(i) * 0.3e-3, 0.15e-3)).collect();
        let (one, all) = (crowding(&row[..1], 35e-6, 13.56e6).unwrap(), crowding(&row, 35e-6, 13.56e6).unwrap());
        assert!((1.08..1.6).contains(&one) && all > one * 1.04 && all < 3.0, "one {one}, eight {all}");
    }
}

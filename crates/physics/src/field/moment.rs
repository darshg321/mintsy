//! Charges on the strips. Dielectrics are replaced by the charge they show at their surfaces, so that everything stands in
//! air; a plane is replaced by the mirror image (Wei, Harrington, Mautz and Sarkar 1984).
use super::TWO_PI_EPS;
use super::section::{Mesh, Strip, Surface};
use crate::dense::Matrix;

/// Charge density of every strip, free and bound, with one signal at 1 V and all other copper at 0 V, for each signal in turn.
/// In units of 2πε₀ · V per length.
pub struct Charges<'a> {
    mesh: &'a Mesh,
    densities: Vec<Vec<f64>>,
    /// Permittivity the loss tangent was turned into, see `solve`.
    step: f64,
}

struct Local {
    /// Position of the point along the strip, from its start and from its end, and beside it (left is positive).
    from_start: f64,
    from_end: f64,
    beside: f64,
    /// Direction of the strip.
    along: (f64, f64),
}

impl Local {
    fn new(strip: &Strip, point: (f64, f64)) -> Self {
        let (dx, dy) = (strip.end.0 - strip.start.0, strip.end.1 - strip.start.1);
        let length = dx.hypot(dy);
        let along = (dx / length, dy / length);
        let (x, y) = (point.0 - strip.start.0, point.1 - strip.start.1);
        let from_start = x * along.0 + y * along.1;
        Self { from_start, from_end: from_start - length, beside: y * along.0 - x * along.1, along }
    }

    fn angle(&self) -> f64 {
        if self.beside.abs() < 1e-12 {
            0.0
        } else {
            (self.from_start / self.beside).atan() - (self.from_end / self.beside).atan()
        }
    }

    /// Integral of ln r over the strip.
    fn logarithm(&self) -> f64 {
        let part = |u: f64| {
            let square = u * u + self.beside * self.beside;
            if square > 0.0 { u * square.ln() / 2.0 } else { 0.0 }
        };
        part(self.from_start) - part(self.from_end) - (self.from_start - self.from_end) + self.beside * self.angle()
    }

    /// Gradient of that integral.
    fn gradient(&self) -> (f64, f64) {
        let square = |u: f64| u * u + self.beside * self.beside;
        let along = (square(self.from_start) / square(self.from_end)).ln() / 2.0;
        let across = self.angle();
        (along * self.along.0 - across * self.along.1, along * self.along.1 + across * self.along.0)
    }
}

fn mirrored(strip: &Strip) -> Strip {
    Strip { start: (strip.start.0, -strip.start.1), end: (strip.end.0, -strip.end.1), ..*strip }
}

fn middle(strip: &Strip) -> (f64, f64) {
    (f64::midpoint(strip.start.0, strip.end.0), f64::midpoint(strip.start.1, strip.end.1))
}

fn length(strip: &Strip) -> f64 {
    (strip.end.0 - strip.start.0).hypot(strip.end.1 - strip.start.1)
}

impl<'a> Charges<'a> {
    /// With `step` the permittivities grow by that part of their loss tangent.
    pub fn solve(mesh: &'a Mesh, step: f64) -> Option<Self> {
        let count = mesh.strips.len();
        // without a plane the charges must add up to nothing, and the potential has a constant to be found
        let size = count + usize::from(!mesh.plane);
        let mut matrix = Matrix::new(size);
        for (row, target) in mesh.strips.iter().enumerate() {
            let point = middle(target);
            let cells = matrix.row_mut(row);
            match target.surface {
                Surface::Conductor(..) => {
                    for (cell, source) in cells.iter_mut().zip(&mesh.strips) {
                        let image = if mesh.plane { Local::new(&mirrored(source), point).logarithm() } else { 0.0 };
                        *cell = image - Local::new(source, point).logarithm();
                    }
                    if !mesh.plane {
                        cells[count] = 1.0;
                    }
                }
                Surface::Boundary(left, right) => {
                    let (left, right) = (left.er * (1.0 + step * left.loss), right.er * (1.0 + step * right.loss));
                    let size = length(target);
                    let normal = ((target.start.1 - target.end.1) / size, (target.end.0 - target.start.0) / size);
                    for (at, (cell, source)) in cells.iter_mut().zip(&mesh.strips).enumerate() {
                        let mut field = (0.0, 0.0);
                        if at != row {
                            field = Local::new(source, point).gradient();
                        }
                        if mesh.plane {
                            let image = Local::new(&mirrored(source), point).gradient();
                            field = (field.0 - image.0, field.1 - image.1);
                        }
                        *cell = (left - right) * (field.0 * normal.0 + field.1 * normal.1);
                    }
                    // the strip's own field jumps by its charge: half of it on each side
                    cells[row] += (left + right) * std::f64::consts::PI;
                }
            }
        }
        if !mesh.plane {
            for (cell, strip) in matrix.row_mut(count).iter_mut().zip(&mesh.strips) {
                *cell = length(strip);
            }
        }
        let signals = mesh.signals.iter().flatten().count();
        let voltage = |driven: usize, strip: &Strip| match strip.surface {
            Surface::Conductor(index, _) if mesh.signals[index] == Some(driven) => 1.0,
            _ => 0.0,
        };
        let mut densities: Vec<Vec<f64>> = (0..signals)
            .map(|driven| mesh.strips.iter().map(|strip| voltage(driven, strip)).chain((count..size).map(|_| 0.0)).collect())
            .collect();
        matrix.solve(&mut densities)?;
        Some(Self { mesh, densities, step })
    }

    /// F/m: free charge on each signal for a volt on each signal.
    pub fn capacitance(&self) -> Matrix {
        let mut result = Matrix::new(self.densities.len());
        for (driven, densities) in self.densities.iter().enumerate() {
            for (strip, density) in self.mesh.strips.iter().zip(densities) {
                if let Surface::Conductor(index, medium) = strip.surface
                    && let Some(signal) = self.mesh.signals[index]
                {
                    let er = medium.er * (1.0 + self.step * medium.loss);
                    result.row_mut(signal)[driven] += er * density * length(strip) * TWO_PI_EPS;
                }
            }
        }
        result
    }

    /// For a line in air: the integral of the current density squared over all copper, divided by the current squared, in
    /// 1/m. Current flows where charge would sit.
    pub fn crowding(&self, driven: usize) -> f64 {
        const PER_METRE: f64 = 1000.0;
        let densities = &self.densities[driven];
        let (mut total, mut squares) = (0.0, 0.0);
        let (mut left, mut right, mut top) = (f64::INFINITY, f64::NEG_INFINITY, 0.0_f64);
        for (strip, density) in self.mesh.strips.iter().zip(densities) {
            let Surface::Conductor(index, _) = strip.surface else { continue };
            squares += density * density * length(strip);
            if self.mesh.signals[index] == Some(driven) {
                total += density * length(strip);
                left = left.min(strip.start.0).min(strip.end.0);
                right = right.max(strip.start.0).max(strip.end.0);
                top = top.max(strip.start.1);
            }
        }
        if self.mesh.plane {
            const POINTS: usize = 200;
            let (from, to) = (left - 10.0 * top, right + 10.0 * top);
            let step = (to - from) / POINTS as f64;
            for at in 0..POINTS {
                let point = (from + (at as f64 + 0.5) * step, 0.0);
                let field: f64 =
                    self.mesh.strips.iter().zip(densities).map(|(s, d)| 2.0 * d * Local::new(s, point).gradient().1).sum();
                // Gauss: the field of a charge q per area is 2π q in these units
                let density = field / (2.0 * std::f64::consts::PI);
                squares += density * density * step;
            }
        }
        squares / (total * total) * PER_METRE
    }
}

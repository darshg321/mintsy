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

fn mirrored(strip: &Strip) -> Strip {
    Strip { start: (strip.start.0, -strip.start.1), end: (strip.end.0, -strip.end.1), ..*strip }
}

fn middle(strip: &Strip) -> (f64, f64) {
    (f64::midpoint(strip.start.0, strip.end.0), f64::midpoint(strip.start.1, strip.end.1))
}

fn length(strip: &Strip) -> f64 {
    (strip.end.0 - strip.start.0).hypot(strip.end.1 - strip.start.1)
}

/// The strips as the inner loop wants them: start, direction and length of each and of its mirror image.
struct Sources {
    strips: Vec<Source>,
}

#[derive(Clone, Copy)]
struct Source {
    start: (f64, f64),
    along: (f64, f64),
    length: f64,
    /// It starts where the one before it ends.
    goes_on: bool,
}

/// What a strip does at a point: ln r² at its ends, the angle under which it is seen, and where the point lies beside it.
#[derive(Clone, Copy)]
struct Sight {
    logs: (f64, f64),
    angle: f64,
    from_start: f64,
    from_end: f64,
    beside: f64,
}

impl Sources {
    fn new(strips: impl Iterator<Item = Strip>) -> Self {
        let mut end = None;
        let strips = strips.map(|strip| {
            let size = length(&strip);
            let along = ((strip.end.0 - strip.start.0) / size, (strip.end.1 - strip.start.1) / size);
            let goes_on = end == Some(strip.start);
            end = Some(strip.end);
            Source { start: strip.start, along, length: size, goes_on }
        });
        Self { strips: strips.collect() }
    }

    /// Goes through all strips as a point sees them. The logarithm at a corner is worked out once for the two strips that meet there.
    fn seen_from(&self, point: (f64, f64), mut visit: impl FnMut(usize, &Source, Sight)) {
        let log = |square: f64| if square > 0.0 { square.ln() } else { 0.0 };
        let mut last = 0.0;
        for (index, source) in self.strips.iter().enumerate() {
            let (x, y) = (point.0 - source.start.0, point.1 - source.start.1);
            let from_start = x * source.along.0 + y * source.along.1;
            let from_end = from_start - source.length;
            let beside = y * source.along.0 - x * source.along.1;
            let square = beside * beside;
            let first = if source.goes_on { last } else { log(from_start * from_start + square) };
            last = log(from_end * from_end + square);
            let angle = if beside.abs() < 1e-12 { 0.0 } else { (beside * source.length).atan2(square + from_start * from_end) };
            visit(index, source, Sight { logs: (first, last), angle, from_start, from_end, beside });
        }
    }
}

impl Sight {
    /// Integral of ln r over the strip.
    fn logarithm(&self) -> f64 {
        (self.from_start * self.logs.0 - self.from_end * self.logs.1) / 2.0 - (self.from_start - self.from_end)
            + self.beside * self.angle
    }

    /// Gradient of that integral.
    fn gradient(&self, source: &Source) -> (f64, f64) {
        let along = (self.logs.0 - self.logs.1) / 2.0;
        (along * source.along.0 - self.angle * source.along.1, along * source.along.1 + self.angle * source.along.0)
    }
}

impl<'a> Charges<'a> {
    /// With `step` the permittivities grow by that part of their loss tangent.
    pub fn solve(mesh: &'a Mesh, step: f64) -> Option<Self> {
        Self::from(mesh, step, Self::matrix(mesh, step))
    }

    /// The mesh with its dielectrics, and the same copper in air (`Mesh::emptied`), whose equations are a part of those of the first.
    pub fn both(mesh: &'a Mesh, bare: &'a Mesh) -> Option<(Self, Self)> {
        let full = Self::matrix(mesh, 0.0);
        let copper = |(index, strip): (usize, &Strip)| matches!(strip.surface, Surface::Conductor(..)).then_some(index);
        let mut kept: Vec<usize> = mesh.strips.iter().enumerate().filter_map(copper).collect();
        if !mesh.plane {
            kept.push(mesh.strips.len());
        }
        let mut part = Matrix::new(kept.len());
        for (row, from) in kept.iter().enumerate() {
            let cells = full.row(*from);
            part.row_mut(row).iter_mut().zip(&kept).for_each(|(cell, column)| *cell = cells[*column]);
        }
        Some((Self::from(mesh, 0.0, full)?, Self::from(bare, 0.0, part)?))
    }

    fn matrix(mesh: &Mesh, step: f64) -> Matrix {
        let count = mesh.strips.len();
        // without a plane the charges must add up to nothing, and the potential has a constant to be found
        let size = count + usize::from(!mesh.plane);
        let mut matrix = Matrix::new(size);
        let sources = Sources::new(mesh.strips.iter().copied());
        let images = Sources::new(mesh.strips.iter().filter(|_| mesh.plane).map(mirrored));
        for (row, target) in mesh.strips.iter().enumerate() {
            let point = middle(target);
            let cells = matrix.row_mut(row);
            match target.surface {
                Surface::Conductor(..) => {
                    sources.seen_from(point, |at, _, sight| cells[at] = -sight.logarithm());
                    images.seen_from(point, |at, _, sight| cells[at] += sight.logarithm());
                    if !mesh.plane {
                        cells[count] = 1.0;
                    }
                }
                Surface::Boundary(left, right) => {
                    let (left, right) = (left.er * (1.0 + step * left.loss), right.er * (1.0 + step * right.loss));
                    let size = length(target);
                    let normal = ((target.start.1 - target.end.1) / size, (target.end.0 - target.start.0) / size);
                    let across = |field: (f64, f64)| (left - right) * (field.0 * normal.0 + field.1 * normal.1);
                    sources.seen_from(point, |at, source, sight| {
                        cells[at] = if at == row { 0.0 } else { across(sight.gradient(source)) };
                    });
                    images.seen_from(point, |at, source, sight| cells[at] -= across(sight.gradient(source)));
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
        matrix
    }

    fn from(mesh: &'a Mesh, step: f64, matrix: Matrix) -> Option<Self> {
        let size = mesh.strips.len() + usize::from(!mesh.plane);
        let signals = mesh.signals.iter().flatten().count();
        let voltage = |driven: usize, strip: &Strip| match strip.surface {
            Surface::Conductor(index, _) if mesh.signals[index] == Some(driven) => 1.0,
            _ => 0.0,
        };
        let mut densities: Vec<Vec<f64>> = (0..signals)
            .map(|driven| {
                let known = mesh.strips.iter().map(|strip| voltage(driven, strip));
                known.chain((mesh.strips.len()..size).map(|_| 0.0)).collect()
            })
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
    pub fn crowding(&self, driven: usize, points: usize) -> f64 {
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
            let (from, to) = (left - 10.0 * top, right + 10.0 * top);
            let step = (to - from) / points as f64;
            let sources = Sources::new(self.mesh.strips.iter().copied());
            for at in 0..points {
                let point = (from + (at as f64 + 0.5) * step, 0.0);
                let mut field = 0.0;
                sources.seen_from(point, |at, source, sight| field += 2.0 * densities[at] * sight.gradient(source).1);
                // Gauss: the field of a charge q per area is 2π q in these units
                let density = field / (2.0 * std::f64::consts::PI);
                squares += density * density * step;
            }
        }
        squares / (total * total) * PER_METRE
    }
}

//! Thin copper in the air or on a board, driven at a gap: currents, impedance, losses and field in all directions.
//!
//! Mixed potential integral equation with partial elements (Ruehli, Antonini and Jiang, Circuit Oriented Electromagnetic Modeling Using
//! the PEEC Techniques, 2017): charge sits on plates, current flows from plate to plate, both with the full field, delay included.
//! The board acts on the charges as a wide sheet that is thin against a wave, by image charges.
use super::plates::{Plate, wires_inverse};
use crate::complex::{Complex, Matrix, ONE, ZERO};
use crate::matter::{COPPER, EPS_0, LIGHT, MU_0};
use std::f64::consts::{PI, TAU};

/// Where a current may flow between two plates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Way {
    /// Along x or y, spread evenly over a rectangle from middle to middle.
    X,
    Y,
    /// Through the board, in this many barrels of this radius in metres.
    Down {
        radius: f64,
        barrels: f64,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct Link {
    pub from: usize,
    pub to: usize,
    pub way: Way,
    /// The copper that the current uses; for a barrel its middle, without a size.
    pub plate: Plate,
    /// Metres in the direction of the current.
    pub length: f64,
    /// The source sits in it.
    pub driven: bool,
}

/// The board under or around the copper.
#[derive(Debug, Clone, Copy)]
pub struct Slab {
    /// Front and back in metres, on the axis of `Plate::z`.
    pub from: f64,
    pub to: f64,
    pub er: f64,
    pub loss: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Sheets {
    pub plates: Vec<Plate>,
    pub links: Vec<Link>,
    pub slab: Option<Slab>,
    /// Places in metres where the slab is not, with their area: beyond the edge of the board.
    pub gone: Vec<([f64; 2], f64)>,
}

/// What the copper does at one frequency.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct Driven {
    pub hertz: f64,
    pub impedance: Complex,
    /// Shares of the power that goes in: lost in copper and in the board.
    pub copper: f64,
    pub board: f64,
    /// Share that is found in the field far away. With the two losses it must make one.
    pub sent: f64,
    /// Strongest direction against the mean over all, as a factor of power.
    pub directivity: f64,
}

impl Driven {
    /// Power that leaves as waves, of the power that goes in.
    pub fn efficiency(&self) -> f64 {
        (1.0 - self.copper - self.board).clamp(0.0, 1.0)
    }
}

/// An image charge: strength, and how far its plane is from the point where it acts.
type Image = (Complex, f64);

impl Slab {
    /// Images of a charge at depth `a` for a point at depth `b`, both in or on the board; reflection at the two faces, again and again
    /// (Smythe, Static and Dynamic Electricity, 5.304).
    fn images(&self, a: f64, b: f64) -> Vec<Image> {
        const BOUNCES: i32 = 7;
        let er = Complex::new(self.er, -self.er * self.loss);
        let k = (er - ONE) / (er + ONE);
        let power = |n: i32| (0..n).fold(ONE, |product, _| product * k) / er;
        let (height, a, b) = (self.to - self.from, a - self.from, b - self.from);
        let mut images: Vec<Image> = Vec::new();
        let mut add = |strength: Complex, apart: f64| {
            let apart = apart.abs();
            match images.iter_mut().find(|(_, known)| (*known - apart).abs() < 1e-9) {
                Some((sum, _)) => *sum += strength,
                None => images.push((strength, apart)),
            }
        };
        for n in -BOUNCES..=BOUNCES {
            let shift = 2.0 * f64::from(n) * height;
            add(power(2 * n.abs()), b - shift - a);
            add(power(if n > 0 { 2 * n - 1 } else { 1 - 2 * n }), b - shift + a);
        }
        // from far away the board is too thin to be seen: all images together are the charge
        let sum = images.iter().fold(ZERO, |sum, (strength, _)| sum + *strength);
        if let Some(last) = images.iter_mut().max_by(|a, b| a.1.total_cmp(&b.1)) {
            last.0 += ONE - sum;
        }
        images
    }
}

/// What does not change with the frequency.
struct Still<'a> {
    sheets: &'a Sheets,
    /// Mean of one over the distance with the board, plate by plate.
    charge: Vec<Complex>,
    /// The same for the currents, without the board; 0 across.
    current: Vec<f64>,
}

impl Sheets {
    fn is_across(one: Way, other: Way) -> bool {
        !matches!((one, other), (Way::X, Way::X) | (Way::Y, Way::Y) | (Way::Down { .. }, Way::Down { .. }))
    }

    fn still(&self) -> Still<'_> {
        let mut depths: Vec<f64> = self.plates.iter().map(|plate| plate.z).collect();
        depths.sort_by(f64::total_cmp);
        depths.dedup();
        let level = |z: f64| depths.partition_point(|depth| *depth < z);
        let images: Vec<Vec<Image>> = depths
            .iter()
            .flat_map(|a| {
                depths.iter().map(move |b| self.slab.map_or_else(|| vec![(ONE, (a - b).abs())], |slab| slab.images(*a, *b)))
            })
            .collect();
        let count = self.plates.len();
        let mut charge = vec![ZERO; count * count];
        for (i, one) in self.plates.iter().enumerate() {
            for (j, other) in self.plates.iter().enumerate().take(i + 1) {
                let images = &images[level(one.z) * depths.len() + level(other.z)];
                let sum = images.iter().fold(ZERO, |sum, (strength, apart)| sum + *strength * one.mean_inverse(other, *apart));
                charge[i * count + j] = sum;
                charge[j * count + i] = sum;
            }
        }
        self.take_away(&mut charge);
        let count = self.links.len();
        let mut current = vec![0.0; count * count];
        for (i, one) in self.links.iter().enumerate() {
            for (j, other) in self.links.iter().enumerate().take(i + 1).filter(|(_, other)| !Self::is_across(one.way, other.way))
            {
                let mean = match (one.way, other.way) {
                    (Way::Down { radius, barrels }, Way::Down { .. }) => {
                        let (a, b) = (one.plate.middle(), other.plate.middle());
                        let apart = (a[0] - b[0]).hypot(a[1] - b[1]).max(radius);
                        let mean = wires_inverse(one.length, other.length, a[2] - b[2], apart);
                        if i == j { mean / barrels } else { mean }
                    }
                    _ => one.plate.mean_inverse(&other.plate, (one.plate.z - other.plate.z).abs()),
                };
                current[i * count + j] = mean;
                current[j * count + i] = mean;
            }
        }
        Still { sheets: self, charge, current }
    }

    /// The charges push less into a board that ends beside them. First order: the polarisation that is missing answers to the field of both
    /// charges, S / 4π · ∫ E·E over the places without board, S = (εr - 1) times its thickness. The rest of the board then carries more of the
    /// field, which a boundary element solution in two dimensions puts at a third more for εr 4.4, within a tenth for strips 0.2 to 2 mm
    /// from the edge and boards of 0.4 to 1.6 mm.
    fn take_away(&self, charge: &mut [Complex]) {
        const MORE: f64 = 0.094;
        const STEP: f64 = 0.6e-3;
        let Some(slab) = self.slab.filter(|_| !self.gone.is_empty()) else { return };
        let middle = f64::midpoint(slab.from, slab.to);
        let mut fields: Vec<Vec<[Complex; 2]>> = Vec::with_capacity(self.plates.len());
        let mut images: Vec<(f64, Vec<Image>)> = Vec::new();
        for plate in &self.plates {
            let at = images.iter().position(|(z, _)| *z == plate.z).unwrap_or_else(|| {
                images.push((plate.z, slab.images(plate.z, middle)));
                images.len() - 1
            });
            let [w, h] = plate.sides();
            let (across, down) = ((w / STEP).ceil().clamp(1.0, 5.0), (h / STEP).ceil().clamp(1.0, 5.0));
            let points: Vec<[f64; 2]> = (0..across as usize)
                .flat_map(|i| (0..down as usize).map(move |j| (i, j)))
                .map(|(i, j)| [plate.x[0] + w * (i as f64 + 0.5) / across, plate.y[0] + h * (j as f64 + 0.5) / down])
                .collect();
            let field = |place: &[f64; 2]| {
                let mut sum = [ZERO; 2];
                for from in &points {
                    let (x, y) = (place[0] - from[0], place[1] - from[1]);
                    let square = x * x + y * y;
                    let strength = images[at]
                        .1
                        .iter()
                        .fold(ZERO, |sum, (strength, apart)| sum + *strength * (square + apart * apart).powf(-1.5));
                    sum[0] += strength * x;
                    sum[1] += strength * y;
                }
                sum.map(|part| part * (1.0 / points.len() as f64))
            };
            fields.push(self.gone.iter().map(|(place, _)| field(place)).collect());
        }
        let less = Complex::new(slab.er, -slab.er * slab.loss) - ONE;
        let factor = less * ((slab.to - slab.from) * (1.0 + MORE * (slab.er - 1.0)) / (4.0 * PI));
        let count = self.plates.len();
        for i in 0..count {
            for j in 0..=i {
                let pairs = fields[i].iter().zip(&fields[j]).zip(&self.gone);
                let sum = pairs.fold(ZERO, |sum, ((a, b), (_, area))| sum + (a[0] * b[0] + a[1] * b[1]) * *area) * factor;
                charge[i * count + j] += sum;
                if i != j {
                    charge[j * count + i] += sum;
                }
            }
        }
    }

    /// Currents in all links for a voltage in each of them.
    pub fn currents(&self, hertz: f64, volts: &[Complex]) -> Option<Vec<Complex>> {
        let mut amps = volts.to_vec();
        self.still().system(hertz).solve(&mut amps)?;
        Some(amps)
    }

    /// The impedance at the gap, and where the power goes, at each frequency.
    pub fn sweep(&self, hertz: &[f64]) -> Vec<Option<Driven>> {
        const MOST_THREADS: usize = 6;
        let still = self.still();
        let threads = std::thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS);
        let mut results = vec![None; hertz.len()];
        let work = |results: &mut [Option<Driven>], hertz: &[f64]| {
            for (result, hertz) in results.iter_mut().zip(hertz) {
                *result = still.at(*hertz);
            }
        };
        let share = hertz.len().div_ceil(threads).max(1);
        std::thread::scope(|scope| {
            let mut own = None;
            for (results, hertz) in results.chunks_mut(share).zip(hertz.chunks(share)) {
                if own.is_none() {
                    own = Some((results, hertz));
                } else {
                    scope.spawn(move || work(results, hertz));
                }
            }
            if let Some((results, hertz)) = own {
                work(results, hertz);
            }
        });
        results
    }
}

/// The part of e^(-jkr)/r that is not 1/r.
fn delayed(k: f64, square: f64) -> Complex {
    let r = square.sqrt();
    if r < 1e-9 {
        return Complex::new(0.0, -k);
    }
    (Complex::turned(-k * r) - ONE) * (1.0 / r)
}

impl Still<'_> {
    /// The impedance of every link with every other one, their charges eliminated.
    fn system(&self, hertz: f64) -> Matrix {
        let (plates, links) = (&self.sheets.plates, &self.sheets.links);
        let omega = TAU * hertz;
        let k = omega / LIGHT;
        let count = plates.len();
        // volts per coulomb
        let mut push = self.charge.clone();
        for (i, one) in plates.iter().enumerate() {
            for (j, other) in plates.iter().enumerate().take(i + 1) {
                let late = delayed(k, one.mean_square(other));
                push[i * count + j] += late;
                if i != j {
                    push[j * count + i] += late;
                }
            }
        }
        // 1 / (j ω 4 π ε0) and j ω µ0 / (4 π)
        let by_charge = Complex::new(0.0, -1.0 / (omega * 4.0 * PI * EPS_0));
        let by_current = Complex::new(0.0, omega * MU_0 / (4.0 * PI));
        let size = links.len();
        let mut system = Matrix::new(size);
        for (i, one) in links.iter().enumerate() {
            let (from, to) = (&push[one.from * count..][..count], &push[one.to * count..][..count]);
            for (j, other) in links.iter().enumerate().take(i + 1) {
                let mut cell = (from[other.from] - from[other.to] - to[other.from] + to[other.to]) * by_charge;
                if !Sheets::is_across(one.way, other.way) {
                    let mean = Complex::from(self.current[i * size + j]) + delayed(k, one.plate.mean_square(&other.plate));
                    cell += mean * by_current * (one.length * other.length);
                }
                if i == j {
                    cell += Complex::from(one.ohms(hertz));
                }
                system.set(i, j, cell);
                system.set(j, i, cell);
            }
        }
        system
    }

    fn at(&self, hertz: f64) -> Option<Driven> {
        let links = &self.sheets.links;
        let count = self.sheets.plates.len();
        let omega = TAU * hertz;
        let mut current: Vec<Complex> = links.iter().map(|link| if link.driven { ONE } else { ZERO }).collect();
        self.system(hertz).solve(&mut current)?;
        let total = links.iter().zip(&current).filter(|(link, _)| link.driven).fold(ZERO, |sum, (_, amps)| sum + *amps);
        // peak values: half the product
        let sent = total.re / 2.0;
        let copper: f64 = links.iter().zip(&current).map(|(link, amps)| link.ohms(hertz) * amps.size().powi(2) / 2.0).sum();
        let mut charge = vec![ZERO; count];
        for (link, amps) in links.iter().zip(&current) {
            charge[link.from] = charge[link.from] - *amps;
            charge[link.to] += *amps;
        }
        // the charge is this over j ω; the part of the potential in phase with it does no work
        let mut board = 0.0;
        for (i, one) in charge.iter().enumerate() {
            let row = &self.charge[i * count..][..count];
            let volts = row.iter().zip(&charge).fold(ZERO, |sum, (mean, other)| sum + *other * mean.im);
            board += (volts * one.conjugate()).re;
        }
        board *= 1.0 / (2.0 * omega * 4.0 * PI * EPS_0);
        let (field, strongest) = self.field(omega / LIGHT, &current);
        Some(Driven {
            hertz,
            impedance: ONE / total,
            copper: copper / sent,
            board: board / sent,
            sent: field / sent,
            directivity: strongest,
        })
    }

    /// Power through a large sphere, and the strongest direction against the mean (Balanis, Antenna Theory, 3.6).
    fn field(&self, k: f64, current: &[Complex]) -> (f64, f64) {
        const RINGS: usize = 24;
        const SPOKES: usize = 24;
        const WAVE_OHMS: f64 = 376.730;
        let links: Vec<([f64; 3], usize, Complex)> = self
            .sheets
            .links
            .iter()
            .zip(current)
            .map(|(link, amps)| {
                let axis = match link.way {
                    Way::X => 0,
                    Way::Y => 1,
                    Way::Down { .. } => 2,
                };
                (link.plate.middle(), axis, *amps * link.length)
            })
            .collect();
        let (mut sum, mut strongest) = (0.0, 0.0f64);
        for ring in 0..RINGS {
            // rings of equal height have equal area
            let up = -1.0 + (ring as f64 + 0.5) * 2.0 / RINGS as f64;
            let out = (1.0 - up * up).sqrt();
            for spoke in 0..SPOKES {
                let (sin, cos) = (TAU * spoke as f64 / SPOKES as f64).sin_cos();
                let toward = [out * cos, out * sin, up];
                let mut moment = [ZERO; 3];
                for (at, axis, amps) in &links {
                    let ahead = at.iter().zip(&toward).map(|(a, b)| a * b).sum::<f64>();
                    moment[*axis] += *amps * Complex::turned(k * ahead);
                }
                let along = moment.iter().zip(&toward).fold(ZERO, |sum, (part, way)| sum + *part * *way);
                let all: f64 = moment.iter().map(|part| part.size().powi(2)).sum();
                let across = all - along.size().powi(2);
                sum += across;
                strongest = strongest.max(across);
            }
        }
        let mean = sum / (RINGS * SPOKES) as f64;
        (mean * WAVE_OHMS * k * k / (8.0 * PI), if mean > 0.0 { strongest / mean } else { 1.0 })
    }
}

impl Link {
    /// Skin effect on both faces, twice as much as an even current would lose: it crowds at the edges, and copper on a board is rough.
    fn ohms(&self, hertz: f64) -> f64 {
        const CROWDED_AND_ROUGH: f64 = 2.0;
        let surface = (PI * hertz * MU_0 * COPPER).sqrt();
        let squares = match self.way {
            Way::X => self.length / self.plate.sides()[1] / 2.0,
            Way::Y => self.length / self.plate.sides()[0] / 2.0,
            Way::Down { radius, barrels } => self.length / (TAU * radius) / barrels,
        };
        surface * squares * CROWDED_AND_ROUGH
    }
}

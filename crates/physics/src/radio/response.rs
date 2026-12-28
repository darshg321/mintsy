//! A drawn antenna with the board around it as a problem for the solver, and what comes out of it.
use super::find::{Antenna, Kind, Printed};
use super::mesh::{self, Barrel, Gap};
use super::network::{Load, reflection};
use super::sheets::{Driven, Sheets, Slab};
use crate::complex::Complex;
use crate::copper::{Copper, Raster};
use crate::matter::{LIGHT, MM};
use crate::method::Method;
use crate::value::{Unit, Value};
use kicad::layout::{Bounds, Point, Shape};
use serde::Serialize;

/// An antenna over frequency, seen from where it leaves the ground.
#[derive(Debug, Clone, Serialize)]
pub struct Response {
    /// Rising frequencies.
    pub points: Vec<Driven>,
    /// Pieces of copper that were counted.
    pub plates: usize,
}

/// The solver finds the resonance of the measured designs of makers (Texas Instruments DN023 and DN024, Cypress AN91445) 1 to 6 % too low, 3 % in the
/// mean. That much is taken out.
const TOO_LOW: f64 = 0.97;
/// What remains, as a part of the frequency.
const SHIFT: f64 = 0.04;

/// Cells of the raster for the antenna.
const OTHERS: usize = 0;
const OWN: usize = 1;

struct Scene<'a, 'b> {
    copper: &'a Copper<'b>,
    raster: Raster,
    /// The board is turned by this, so that the edges of the antenna run along the axes.
    degrees: f64,
    depths: Vec<f64>,
    barrels: Vec<Barrel>,
    /// Box of the antenna, turned.
    near: Bounds,
}

fn turned(p: Point, degrees: f64) -> Point {
    let (sin, cos) = degrees.to_radians().sin_cos();
    Point::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos)
}

fn turned_shape(shape: &Shape, degrees: f64) -> Shape {
    let points = shape.points().iter().map(|p| turned(*p, degrees)).collect();
    if shape.is_filled() { Shape::polygon(points, shape.radius()) } else { Shape::stroke(points, shape.radius()) }
}

/// The angle by which shapes must be turned so that most of their edges run along the axes.
fn skew(shapes: &[(usize, Shape)]) -> f64 {
    let mut weight = [0.0; 90];
    for (_, shape) in shapes {
        for pair in shape.points().windows(2) {
            let angle = (pair[1].y - pair[0].y).atan2(pair[1].x - pair[0].x).to_degrees().rem_euclid(90.0);
            weight[angle.round() as usize % 90] += pair[0].distance(pair[1]);
        }
    }
    let most = (0..90).max_by(|a, b| weight[*a].total_cmp(&weight[*b])).unwrap_or(0);
    -(most as f64)
}

impl<'a, 'b> Scene<'a, 'b> {
    fn new(copper: &'a Copper<'b>, antenna: &Antenna, printed: &Printed) -> Option<Self> {
        const PITCH_MM: f64 = 0.05;
        let layout = copper.layout;
        let degrees = skew(&printed.shapes);
        let foils = &copper.stack.foils;
        let (front, back) = (foils.first()?.depth_mm, foils.last()?.depth_mm);
        // what lies inside counts to the nearer face
        let face = |layer: usize| usize::from(foils.len() > 1 && foils[layer].depth_mm - front > back - foils[layer].depth_mm);
        let turn = |shape: &Shape| turned_shape(shape, degrees);
        let corners = layout.bounds().or_else(|| copper.areas.iter().map(|area| area.shape.bounds).reduce(Bounds::joined))?;
        let corners =
            [corners.min, corners.max, Point::new(corners.min.x, corners.max.y), Point::new(corners.max.x, corners.min.y)];
        let corners = corners.map(|p| turned(p, degrees)).map(|p| Bounds { min: p, max: p });
        let shapes: Vec<(usize, Shape)> = printed.shapes.iter().map(|(layer, shape)| (face(*layer), turn(shape))).collect();
        let near = shapes.iter().map(|(_, shape)| shape.bounds).reduce(Bounds::joined)?;
        let bounds = corners.into_iter().fold(near, Bounds::joined);
        let depths = if foils.len() > 1 { vec![front, back] } else { vec![front] };
        let mut raster = Raster::new(bounds, depths.len(), PITCH_MM);
        // the feed line ends where the antenna begins; only its copper is left away
        let is_other = |net: Option<usize>| net.is_none() || net != antenna.net;
        for area in copper.areas.iter().filter(|area| is_other(area.net)) {
            raster.fill(face(area.layer), &turn(&area.shape), OTHERS);
        }
        for track in layout.tracks.iter().filter(|track| is_other(track.net) && track.layer < foils.len()) {
            raster.fill(face(track.layer), &turn(&track.shape()), OTHERS);
        }
        for pad in layout.pads.iter().filter(|pad| is_other(pad.net) && pad.net.is_some()) {
            for layer in (0..foils.len()).filter(|layer| pad.is_on(*layer)) {
                pad.shapes.iter().for_each(|shape| raster.fill(face(layer), &turn(shape), OTHERS));
            }
        }
        for (face, shape) in &shapes {
            raster.fill(*face, shape, OWN);
        }
        let through =
            |at: Point, drill: f64| Barrel { at: turned(at, degrees), radius_mm: drill / 2.0, from: 0, to: depths.len() - 1 };
        let mut barrels: Vec<Barrel> = Vec::new();
        if depths.len() > 1 {
            let vias = layout.vias.iter().filter(|via| face(via.from) != face(via.to.min(foils.len() - 1)));
            barrels.extend(vias.map(|via| through(via.at, via.drill)));
            let holes = layout.pads.iter().filter(|pad| pad.net.is_some() && pad.hole.is_some_and(|hole| hole.plated));
            barrels.extend(holes.map(|pad| through(pad.at, pad.hole.map_or(0.5, |hole| hole.width()))));
        }
        Some(Self { copper, raster, degrees, depths, barrels, near })
    }

    fn cell(&self, face: usize, p: Point) -> Option<usize> {
        self.raster.net(face, p)
    }

    /// Lines where many edges of the copper near the antenna lie, along one axis.
    fn edges(&self, along_x: bool) -> Vec<f64> {
        const MARGIN_MM: f64 = 2.5;
        /// Lines are at least this far apart.
        const APART_MM: f64 = 0.24;
        const LEAST_MM: f64 = 0.4;
        let raster = &self.raster;
        let (from, to) = (self.near.min, self.near.max);
        let from = raster.place(Point::new((from.x - MARGIN_MM).max(raster.origin.x), (from.y - MARGIN_MM).max(raster.origin.y)));
        let last = raster.middle(raster.columns - 1, raster.rows - 1);
        let to = raster.place(Point::new((to.x + MARGIN_MM).min(last.x), (to.y + MARGIN_MM).min(last.y)));
        let (Some(from), Some(to)) = (from, to) else { return Vec::new() };
        let (range, aside) = if along_x { ((from.0, to.0), (from.1, to.1)) } else { ((from.1, to.1), (from.0, to.0)) };
        let at = |face: usize, a: usize, b: usize| {
            let (column, row) = if along_x { (a, b) } else { (b, a) };
            raster.layers[face][row * raster.columns + column] != 0
        };
        // millimetres of edge between each cell and the one before it
        let count = |a: usize| {
            let changes = |face: usize| (aside.0..=aside.1).filter(|b| at(face, a, *b) != at(face, a - 1, *b)).count();
            (0..self.depths.len()).map(changes).sum::<usize>() as f64 * raster.pitch
        };
        let single: Vec<f64> = (range.0.max(1)..=range.1).map(count).collect();
        let sum = |i: usize| single[i.saturating_sub(1)..(i + 2).min(single.len())].iter().sum::<f64>();
        let mut order: Vec<(f64, usize)> =
            (0..single.len()).map(|i| (sum(i) + single[i] * 0.01, i)).filter(|(sum, _)| *sum >= LEAST_MM).collect();
        order.sort_by(|a, b| b.0.total_cmp(&a.0));
        let origin = if along_x { raster.origin.x } else { raster.origin.y };
        let mut lines: Vec<f64> = Vec::new();
        for (_, i) in order {
            let place = origin + (i + range.0.max(1)) as f64 * raster.pitch;
            if lines.iter().all(|line| (line - place).abs() >= APART_MM) {
                lines.push(place);
            }
        }
        lines.sort_by(f64::total_cmp);
        lines
    }

    /// Places of areas near a point, nearest first; on the same face before the other one.
    fn ground_near(&self, face: usize, p: Point) -> Vec<(usize, Point)> {
        const REACH: i32 = 16;
        const STEP_MM: f64 = 0.25;
        let is_area = |place: Point| {
            let there = turned(place, -self.degrees);
            (0..self.copper.stack.foils.len()).any(|layer| self.copper.raster.net(layer, there).is_some())
        };
        let mut found: Vec<(f64, usize, Point)> = Vec::new();
        for (x, y) in (-REACH..=REACH).flat_map(|x| (-REACH..=REACH).map(move |y| (x, y))) {
            let place = Point::new(p.x + f64::from(x) * STEP_MM, p.y + f64::from(y) * STEP_MM);
            for other in 0..self.depths.len() {
                if self.cell(other, place) == Some(OTHERS) && is_area(place) {
                    let apart = p.distance(place) + if other == face { 0.0 } else { (self.depths[1] - self.depths[0]).abs() };
                    found.push((apart, other, place));
                }
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, face, place)| (face, place)).collect()
    }

    fn sheets(&self, port: (usize, Point), hertz: f64) -> Option<Sheets> {
        const MOST_PLATES: usize = 480;
        /// Enough of the antenna must be found again in the plates.
        const COVERED: f64 = 0.8;
        let near = self.near;
        let raster = &self.raster;
        let last = raster.middle(raster.columns - 1, raster.rows - 1);
        let wave = LIGHT / hertz / MM;
        let slab = (self.depths.len() > 1).then(|| {
            let (from, to) = (self.depths[0], self.depths[1]);
            let sheets = &self.copper.stack.sheets;
            let loss = sheets.iter().map(|sheet| sheet.loss * (sheet.to_mm - sheet.from_mm)).sum::<f64>()
                / sheets.iter().map(|sheet| sheet.to_mm - sheet.from_mm).sum::<f64>().max(1e-9);
            Slab { from: from * MM, to: to * MM, er: self.copper.stack.permittivity(from, to), loss }
        });
        let own_area =
            raster.layers.iter().flatten().filter(|cell| usize::from(**cell) == OWN + 1).count() as f64 * raster.pitch.powi(2);
        let (xs, ys) = (self.edges(true), self.edges(false));
        let own = turned(port.1, self.degrees);
        let grounds = self.ground_near(port.0, own);
        let own = self.own_near(port.0, own)?;
        for (fine, grows) in [(wave / 80.0, 0.6), (wave / 80.0, 1.2), (wave / 60.0, 2.0), (0.6, 1.0), (0.35, 1.5)] {
            let cut = |edges: &[f64], from: f64, to: f64, near: (f64, f64)| {
                let mut edges: Vec<f64> = edges.iter().copied().filter(|line| *line > from + 0.2 && *line < to - 0.2).collect();
                edges.insert(0, from);
                edges.push(to);
                mesh::Lines::divided(&edges, |at| (fine + grows * (near.0 - at).max(at - near.1).max(0.0)).min(wave / 12.0))
            };
            let start = raster.origin;
            let lines = mesh::Lines {
                x: cut(&xs, start.x + raster.pitch, last.x, (near.min.x, near.max.x)),
                y: cut(&ys, start.y + raster.pitch, last.y, (near.min.y, near.max.y)),
            };
            // away from the antenna the ground on both faces is as one sheet
            let is_far = |p: Point| !near.overlaps(&Bounds { min: p, max: p }, 5.0);
            let covers =
                |face: usize, p: Point| self.cell(face, p).is_some() && !(face == 1 && is_far(p) && self.cell(0, p).is_some());
            let found = grounds.iter().step_by(3).take(60).find_map(|ground| {
                mesh::sheets(&lines, &self.depths, covers, &self.barrels, &[Gap { from: *ground, to: (port.0, own) }], slab)
            });
            let Some(mut sheets) = found.filter(|sheets| sheets.plates.len() <= MOST_PLATES) else { continue };
            let covered = |plate: &super::plates::Plate| {
                let [x, y, z] = plate.middle();
                let face = usize::from(self.depths.len() > 1 && (z / MM - self.depths[1]).abs() < 1e-6);
                self.cell(face, Point::new(x / MM, y / MM)) == Some(OWN)
            };
            let area: f64 = sheets
                .plates
                .iter()
                .filter(|plate| covered(plate))
                .map(|plate| plate.sides()[0] * plate.sides()[1] / MM / MM)
                .sum();
            if area > COVERED * own_area {
                let edge: Vec<Shape> = self.copper.layout.outline.iter().map(|line| Shape::polygon(line.clone(), 0.0)).collect();
                // without a closed edge nobody knows where the board ends
                if let Some((edge, holes)) = edge.split_first() {
                    let is_board = |p: Point| {
                        let there = turned(p, -self.degrees);
                        edge.covers(there) && !holes.iter().any(|hole| hole.covers(there))
                    };
                    sheets.without_board(is_board, covered);
                }
                return Some(sheets);
            }
        }
        None
    }

    /// The nearest copper of the antenna.
    fn own_near(&self, face: usize, p: Point) -> Option<Point> {
        let around = (-20..=20).flat_map(|x| (-20..=20).map(move |y| (f64::from(x) * 0.1, f64::from(y) * 0.1)));
        around
            .map(|(x, y)| Point::new(p.x + x, p.y + y))
            .filter(|place| self.cell(face, *place) == Some(OWN))
            .min_by(|a, b| a.distance(p).total_cmp(&b.distance(p)))
    }
}

impl Copper<'_> {
    /// A drawn antenna at some frequencies. `None` for other kinds, and if its shape cannot be cut into few enough plates.
    pub fn response(&self, antenna: &Antenna, hertz: &[f64]) -> Option<Response> {
        let Kind::Printed(printed) = &antenna.kind else { return None };
        let scene = Scene::new(self, antenna, printed)?;
        let foils = &self.stack.foils;
        let far = |layer: usize| foils[layer].depth_mm - foils[0].depth_mm;
        let face = usize::from(foils.len() > 1 && far(printed.port.0) > far(foils.len() - 1) / 2.0);
        let middle = hertz.iter().sum::<f64>() / hertz.len().max(1) as f64;
        let sheets = scene.sheets((face, printed.port.1), middle)?;
        Response::of(&sheets, hertz)
    }
}

impl Response {
    pub(super) fn of(sheets: &Sheets, hertz: &[f64]) -> Option<Self> {
        let lower: Vec<f64> = hertz.iter().map(|hertz| hertz * TOO_LOW).collect();
        let points: Vec<Driven> = sheets.sweep(&lower).into_iter().collect::<Option<_>>()?;
        let points: Vec<Driven> = points.into_iter().zip(hertz).map(|(point, hertz)| Driven { hertz: *hertz, ..point }).collect();
        (!points.is_empty()).then_some(Self { points, plates: sheets.plates.len() })
    }

    /// Between two of the points, or at the nearest end.
    fn at(&self, hertz: f64) -> Driven {
        let next = self.points.partition_point(|point| point.hertz < hertz);
        let (Some(before), Some(after)) = (next.checked_sub(1).map(|i| self.points[i]), self.points.get(next)) else {
            return self.points[next.min(self.points.len() - 1)];
        };
        let share = (hertz - before.hertz) / (after.hertz - before.hertz);
        let mix = |a: f64, b: f64| a + (b - a) * share;
        // the reflection runs in a smooth curve where the impedance goes through a pole
        let bend = |z: Complex| (z - Complex::from(50.0)) / (z + Complex::from(50.0));
        let (a, b) = (bend(before.impedance), bend(after.impedance));
        let bent = Complex::new(mix(a.re, b.re), mix(a.im, b.im));
        let one = Complex::from(1.0);
        Driven {
            hertz,
            impedance: (one + bent) / (one - bent) * 50.0,
            copper: mix(before.copper, after.copper),
            board: mix(before.board, after.board),
            sent: mix(before.sent, after.sent),
            directivity: mix(before.directivity, after.directivity),
        }
    }

    /// The same between which the truth may lie: at a shifted frequency, and with more or less resistance. Boards that are small against the wave were
    /// measured with up to half as much again (DN024), because the cable of the measurement sends too.
    fn around(&self, hertz: f64) -> impl Iterator<Item = Driven> + '_ {
        let shifted = (-4..=4).map(move |i| self.at(hertz * (1.0 + SHIFT * f64::from(i) / 4.0)));
        shifted.flat_map(|driven| {
            [0.75, 1.0, 1.5]
                .map(|more| Driven { impedance: Complex::new(driven.impedance.re * more, driven.impedance.im), ..driven })
        })
    }

    pub fn impedance(&self, hertz: f64) -> Complex {
        self.at(hertz).impedance
    }

    /// As the end of a matching network.
    pub fn load(&self, hertz: f64) -> Load {
        let ohms = self.impedance(hertz);
        let off = self.around(hertz).map(|other| (other.impedance - ohms).size()).fold(0.0, f64::max);
        Load { ohms, doubt: (off / ohms.size()).max(0.1) }
    }

    /// How far below the sent wave the reflected one is, dB, for a line of this impedance.
    pub fn return_loss(&self, hertz: f64, line: f64) -> Value {
        let decibels = |driven: Driven| -20.0 * reflection(driven.impedance, line).max(1e-3).log10();
        let best = decibels(self.at(hertz));
        let (low, high) = self.around(hertz).map(decibels).fold((best, best), |(low, high), x| (low.min(x), high.max(x)));
        Value::between(best, low, high, Unit::Decibel, Method::AntennaWaves)
    }

    /// Share of the power taken in that leaves as waves.
    pub fn efficiency(&self, hertz: f64) -> Value {
        let share = self.at(hertz).efficiency();
        // the losses in the board are found up to four times too high, as compared with DN024
        let lost = 1.0 - share;
        Value::between(share, (1.0 - 2.0 * lost).max(share * 0.5), 1.0 - lost / 4.0, Unit::Ratio, Method::AntennaWaves)
    }

    /// In the strongest direction, with the losses in copper and board but without reflection, dBi.
    pub fn gain(&self, hertz: f64) -> Value {
        let decibels = |x: f64| 10.0 * x.max(1e-6).log10();
        let (here, efficiency) = (decibels(self.at(hertz).directivity), self.efficiency(hertz));
        let with = |share: f64| here + decibels(share);
        Value::between(
            with(efficiency.value),
            with(efficiency.low) - 1.0,
            with(efficiency.high) + 1.0,
            Unit::DecibelIsotropic,
            Method::AntennaWaves,
        )
    }

    /// The frequency with the least reflection at a line of this impedance.
    pub fn resonance(&self, line: f64) -> Option<Value> {
        let (first, last) = (self.points.first()?.hertz, self.points.last()?.hertz);
        let at = |i: i32| first + (last - first) * f64::from(i) / 400.0;
        let best = (0..=400).map(at).min_by(|a, b| {
            let size = |hertz: f64| reflection(self.impedance(hertz), line);
            size(*a).total_cmp(&size(*b))
        })?;
        Some(Value::between(best, best * (1.0 - SHIFT), best * (1.0 + SHIFT), Unit::Hertz, Method::AntennaWaves))
    }
}

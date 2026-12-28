//! Copper cut into plates along lines that follow its edges.
use super::plates::Plate;
use super::sheets::{Link, Sheets, Slab, Way};
use kicad::layout::{Bounds, Point};

/// Lines across the board where plates may end, in millimetres, rising.
#[derive(Debug, Clone, Default)]
pub struct Lines {
    pub x: Vec<f64>,
    pub y: Vec<f64>,
}

impl Lines {
    /// Lines between the edges so that no plate is wider than `size` allows at its place.
    pub fn divided(edges: &[f64], size: impl Fn(f64) -> f64) -> Vec<f64> {
        let mut lines = Vec::new();
        for pair in edges.windows(2) {
            let (from, to) = (pair[0], pair[1]);
            lines.push(from);
            // from both ends inwards, so that a wide piece has small plates only where they are needed
            let (mut left, mut right) = (from, to);
            let mut others = Vec::new();
            while right - left > size(left).min(size(right)) * 1.3 {
                let (a, b) = (size(left), size(right));
                if a <= b {
                    left = (left + a).min(f64::midpoint(left, right));
                    lines.push(left);
                } else {
                    right = (right - b).max(f64::midpoint(left, right));
                    others.push(right);
                }
            }
            lines.extend(others.into_iter().rev());
        }
        lines.extend(edges.last());
        lines
    }
}

/// A hole with copper from one layer to another.
#[derive(Debug, Clone, Copy)]
pub struct Barrel {
    pub at: Point,
    pub radius_mm: f64,
    /// Indexes into the layers of the mesh.
    pub from: usize,
    pub to: usize,
}

/// Where the source sits: between the copper at two points, each with its layer.
#[derive(Debug, Clone, Copy)]
pub struct Gap {
    pub from: (usize, Point),
    pub to: (usize, Point),
}

/// Cuts copper into plates. `covers` says whether there is copper at a point of a layer; `depths_mm` counts from the front.
/// `None` if a source has no copper at one of its ends.
pub fn sheets(
    lines: &Lines,
    depths_mm: &[f64],
    covers: impl Fn(usize, Point) -> bool,
    barrels: &[Barrel],
    gaps: &[Gap],
    slab: Option<Slab>,
) -> Option<Sheets> {
    const M: f64 = 1e-3;
    let (columns, rows) = (lines.x.len().checked_sub(1)?, lines.y.len().checked_sub(1)?);
    let mut sheets = Sheets { slab, ..Sheets::default() };
    let mut index = vec![None; depths_mm.len() * columns * rows];
    let place = |layer: usize, column: usize, row: usize| (layer * rows + row) * columns + column;
    for (layer, depth) in depths_mm.iter().enumerate() {
        for row in 0..rows {
            for column in 0..columns {
                let (x, y) = ([lines.x[column], lines.x[column + 1]], [lines.y[row], lines.y[row + 1]]);
                if share(x, y, |p| covers(layer, p)) < 0.5 {
                    continue;
                }
                index[place(layer, column, row)] = Some(sheets.plates.len());
                sheets.plates.push(Plate { x: x.map(|x| x * M), y: y.map(|y| y * M), z: depth * M });
            }
        }
    }
    for layer in 0..depths_mm.len() {
        for row in 0..rows {
            for column in 0..columns {
                let Some(from) = index[place(layer, column, row)] else { continue };
                let right = (column + 1 < columns).then(|| index[place(layer, column + 1, row)]).flatten();
                let below = (row + 1 < rows).then(|| index[place(layer, column, row + 1)]).flatten();
                for (to, way) in [(right, Way::X), (below, Way::Y)] {
                    let Some(to) = to else { continue };
                    let link = beside(&sheets.plates, from, to, way);
                    if is_whole(&link.plate, way, |p| covers(layer, p)) {
                        sheets.links.push(link);
                    }
                }
            }
        }
    }
    let find = |layer: usize, p: Point| {
        let column = lines.x.partition_point(|x| *x <= p.x).checked_sub(1)?;
        let row = lines.y.partition_point(|y| *y <= p.y).checked_sub(1)?;
        (column < columns && row < rows).then(|| index[place(layer, column, row)]).flatten()
    };
    let mut down: Vec<(usize, usize, f64, f64)> = Vec::new();
    for barrel in barrels {
        // only layers with copper at the place are joined
        let mut last = None;
        for layer in barrel.from..=barrel.to.min(depths_mm.len() - 1) {
            let Some(plate) = find(layer, barrel.at) else { continue };
            if let Some(last) = last {
                match down.iter_mut().find(|(from, to, ..)| (*from, *to) == (last, plate)) {
                    Some((_, _, _, count)) => *count += 1.0,
                    None => down.push((last, plate, barrel.radius_mm * M, 1.0)),
                }
            }
            last = Some(plate);
        }
    }
    for (from, to, radius, barrels) in down {
        let (a, b) = (sheets.plates[from], sheets.plates[to]);
        let [x, y, z] = a.middle();
        let plate = Plate { x: [x, x], y: [y, y], z: f64::midpoint(z, b.z) };
        let way = Way::Down { radius, barrels };
        sheets.links.push(Link { from, to, way, plate, length: b.z - z, driven: false });
    }
    for gap in gaps {
        let (from, to) = (find(gap.from.0, gap.from.1)?, find(gap.to.0, gap.to.1)?);
        sheets.links.push(source(&sheets.plates, from, to));
    }
    Some(sheets)
}

impl Sheets {
    /// Notes where there is no board around the plates that `is_own` picks: small squares near them, larger ones farther away. Points are in
    /// millimetres.
    pub fn without_board(&mut self, is_board: impl Fn(Point) -> bool, is_own: impl Fn(&Plate) -> bool) {
        const REACH_MM: f64 = 16.0;
        const LEAST_MM: f64 = 0.25;
        const M: f64 = 1e-3;
        let own: Vec<Point> = self
            .plates
            .iter()
            .filter(|plate| is_own(plate))
            .map(|plate| plate.middle())
            .map(|[x, y, _]| Point::new(x / M, y / M))
            .collect();
        let bounds = own.iter().map(|p| Bounds { min: *p, max: *p }).reduce(Bounds::joined);
        let Some(Bounds { min, max }) = bounds.filter(|_| self.slab.is_some()) else { return };
        let count = |from: f64, to: f64| ((to - from) / REACH_MM).ceil() as usize + 2;
        let mut open: Vec<(Point, f64)> = (0..count(min.x, max.x))
            .flat_map(|i| (0..count(min.y, max.y)).map(move |j| (i, j)))
            .map(|(i, j)| (Point::new(min.x + (i as f64 - 0.5) * REACH_MM, min.y + (j as f64 - 0.5) * REACH_MM), REACH_MM))
            .collect();
        while let Some((middle, size)) = open.pop() {
            let near = own.iter().map(|p| p.distance(middle)).fold(f64::INFINITY, f64::min);
            if near > REACH_MM + size {
                continue;
            }
            let quarter = size / 4.0;
            let parts = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
                .map(|(x, y)| Point::new(middle.x + x * quarter, middle.y + y * quarter));
            let on_board = parts.iter().filter(|p| is_board(**p)).count();
            if size > LEAST_MM && (size > 0.4 * near || on_board % 4 != 0) {
                open.extend(parts.map(|p| (p, size / 2.0)));
            } else if on_board < 2 {
                self.gone.push(([middle.x * M, middle.y * M], (size * M).powi(2)));
            }
        }
    }
}

/// A bridge with the source in it, as wide as the narrower of the two plates.
fn source(plates: &[Plate], from: usize, to: usize) -> Link {
    let (a, b) = (plates[from].middle(), plates[to].middle());
    let (dx, dy, dz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
    if dz.abs() > dx.abs().max(dy.abs()) {
        let plate = Plate { x: [a[0]; 2], y: [a[1]; 2], z: f64::midpoint(a[2], b[2]) };
        return Link { from, to, way: Way::Down { radius: 2e-4, barrels: 1.0 }, plate, length: dz, driven: true };
    }
    let way = if dx.abs() >= dy.abs() { Way::X } else { Way::Y };
    let link = beside(plates, from, to, way);
    // the direction of the current counts, the plate is the same both ways
    let length = if way == Way::X { dx } else { dy };
    let plate = Plate { z: f64::midpoint(a[2], b[2]), ..link.plate };
    Link { length, plate, driven: true, ..link }
}

fn beside(plates: &[Plate], from: usize, to: usize, way: Way) -> Link {
    let (one, other) = (plates[from], plates[to]);
    let (a, b) = (one.middle(), other.middle());
    let span = |a: f64, b: f64| [a.min(b), a.max(b)];
    // where both plates are; if they lie apart, the narrower one
    let common = |a: [f64; 2], b: [f64; 2]| {
        let both = [a[0].max(b[0]), a[1].min(b[1])];
        if both[1] > both[0] {
            both
        } else if a[1] - a[0] < b[1] - b[0] {
            a
        } else {
            b
        }
    };
    let (plate, length) = match way {
        Way::Y => (Plate { x: common(one.x, other.x), y: span(a[1], b[1]), z: one.z }, b[1] - a[1]),
        _ => (Plate { x: span(a[0], b[0]), y: common(one.y, other.y), z: one.z }, b[0] - a[0]),
    };
    Link { from, to, way, plate, length, driven: false }
}

/// How much of a rectangle is copper.
fn share(x: [f64; 2], y: [f64; 2], covers: impl Fn(Point) -> bool) -> f64 {
    let count = |range: [f64; 2]| (((range[1] - range[0]) / 0.1).ceil() as usize).clamp(3, 12);
    let (across, down) = (count(x), count(y));
    let at = |range: [f64; 2], i: usize, n: usize| range[0] + (range[1] - range[0]) * (i as f64 + 0.5) / n as f64;
    let points = (0..across).flat_map(|i| (0..down).map(move |j| (i, j)));
    points.filter(|(i, j)| covers(Point::new(at(x, *i, across), at(y, *j, down)))).count() as f64 / (across * down) as f64
}

/// Copper all the way between the middles of two plates, on at least one of three paths side by side.
fn is_whole(plate: &Plate, way: Way, covers: impl Fn(Point) -> bool) -> bool {
    let mm = |range: [f64; 2]| range.map(|m| m * 1e3);
    let (x, y) = (mm(plate.x), mm(plate.y));
    let (along, aside) = if way == Way::X { (x, y) } else { (y, x) };
    let steps = (((along[1] - along[0]) / 0.05).ceil() as usize).clamp(4, 100);
    [0.5, 0.2, 0.8].into_iter().any(|share| {
        let b = aside[0] + (aside[1] - aside[0]) * share;
        (0..=steps).all(|i| {
            let a = along[0] + (along[1] - along[0]) * i as f64 / steps as f64;
            covers(if way == Way::X { Point::new(a, b) } else { Point::new(b, a) })
        })
    })
}

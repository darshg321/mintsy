//! The way through copper from one place to another, along its middle: the course of a coil or of an antenna, however it was drawn.
use crate::copper::Raster;
use kicad::layout::{Bounds, Point, Shape};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// A point on the middle of the copper.
#[derive(Debug, Clone, Copy)]
pub struct Spot {
    pub at: Point,
    pub layer: usize,
    pub width_mm: f64,
}

/// Copper that belongs together.
#[derive(Debug, Clone, Default)]
pub struct Drawn<'a> {
    pub shapes: Vec<(usize, &'a Shape)>,
    /// Place, first and last layer.
    pub barrels: Vec<(Point, usize, usize)>,
}

/// Raster for a way, each cell with its distance to the edge of the copper in cells.
struct Ground {
    raster: Raster,
    depth: Vec<Vec<f32>>,
}

const STRAIGHT: f32 = 1.0;
const ASKEW: f32 = std::f32::consts::SQRT_2;

impl Ground {
    fn new(drawn: &Drawn, layers: usize) -> Option<Self> {
        const CELLS_ACROSS: f64 = 5.0;
        let bounds = drawn.shapes.iter().map(|(_, shape)| shape.bounds).reduce(Bounds::joined)?;
        let thinnest = drawn.shapes.iter().map(|(_, shape)| if shape.is_filled() { 0.25 } else { 2.0 * shape.radius() });
        let finest = (thinnest.fold(0.25, f64::min) / CELLS_ACROSS).max(0.02);
        let mut raster = Raster::new(bounds, layers, finest);
        for (layer, shape) in &drawn.shapes {
            if shape.is_filled() {
                raster.fill(*layer, shape, 0);
            } else {
                // piece by piece: the box of a long arc is large and mostly empty
                for pair in shape.points().windows(2) {
                    raster.fill(*layer, &Shape::stroke(pair.to_vec(), shape.radius().max(raster.pitch * 0.75)), 0);
                }
            }
        }
        let depth = raster.layers.iter().map(|cells| distances(cells, raster.columns)).collect();
        Some(Self { raster, depth })
    }

    /// The cell of the copper that is nearest to a point.
    fn nearest(&self, layer: usize, p: Point) -> Option<usize> {
        const REACH: isize = 12;
        let (column, row) = self.raster.place(p)?;
        let columns = self.raster.columns;
        let around = (-REACH..=REACH).flat_map(|y| (-REACH..=REACH).map(move |x| (x, y)));
        around
            .filter_map(|(x, y)| Some((x * x + y * y, column.checked_add_signed(x)?, row.checked_add_signed(y)?)))
            .filter(|(_, column, row)| *column < columns && *row < self.raster.rows)
            .filter(|(_, column, row)| self.depth[layer][row * columns + column] > 0.0)
            .min_by_key(|(far, ..)| *far)
            .map(|(_, column, row)| row * columns + column)
    }
}

/// Distance of each cell to the nearest empty one, in two passes over the raster (Borgefors, 1986).
fn distances(cells: &[u16], columns: usize) -> Vec<f32> {
    let mut depth: Vec<f32> = cells.iter().map(|cell| if *cell == 0 { 0.0 } else { 1e6 }).collect();
    let mut lower = |at: usize, others: [(usize, f32); 4]| {
        if depth[at] > 0.0 {
            depth[at] = others.iter().fold(depth[at], |least, (other, step)| least.min(depth[*other] + step));
        }
    };
    let inner = columns + 1..cells.len() - columns - 1;
    for at in inner.clone() {
        lower(at, [(at - 1, STRAIGHT), (at - columns, STRAIGHT), (at - columns - 1, ASKEW), (at - columns + 1, ASKEW)]);
    }
    for at in inner.rev() {
        lower(at, [(at + 1, STRAIGHT), (at + columns, STRAIGHT), (at + columns + 1, ASKEW), (at + columns - 1, ASKEW)]);
    }
    depth
}

impl Drawn<'_> {
    /// The way between two places, each a layer and a point. `None` if no copper leads there.
    pub fn course(&self, layers: usize, from: (usize, Point), to: (usize, Point)) -> Option<Vec<Spot>> {
        self.search(layers, from, Some(to))
    }

    /// The way from a place to the copper that is farthest from it.
    pub fn longest(&self, layers: usize, from: (usize, Point)) -> Option<Vec<Spot>> {
        self.search(layers, from, None)
    }

    fn search(&self, layers: usize, from: (usize, Point), to: Option<(usize, Point)>) -> Option<Vec<Spot>> {
        /// A step at the edge costs this many times more than one in the middle of a wide area.
        const EDGE: f32 = 6.0;
        /// Millimetres that a change of the layer counts.
        const DOWN_MM: f64 = 1.0;
        let ground = Ground::new(self, layers)?;
        let (columns, cells) = (ground.raster.columns, ground.raster.columns * ground.raster.rows);
        let start = from.0 * cells + ground.nearest(from.0, from.1)?;
        let goal = match to {
            Some((layer, at)) => Some(layer * cells + ground.nearest(layer, at)?),
            None => None,
        };
        let mut barrels: Vec<(usize, usize)> = Vec::new();
        for (at, first, last) in &self.barrels {
            let on = (*first..=*last).filter_map(|layer| Some(layer * cells + ground.nearest(layer, *at)?));
            let on: Vec<usize> = on.collect();
            barrels.extend(on.iter().flat_map(|a| on.iter().map(move |b| (*a, *b))).filter(|(a, b)| a != b));
        }
        barrels.sort_unstable();
        let down = (DOWN_MM / ground.raster.pitch) as f32;
        let mut best = vec![f32::INFINITY; cells * layers];
        let mut before = vec![u32::MAX; cells * layers];
        // whole numbers sort without a wrapper
        let mut open = BinaryHeap::from([(Reverse(0u64), start)]);
        best[start] = 0.0;
        while let Some((Reverse(cost), at)) = open.pop() {
            if Some(at) == goal {
                break;
            }
            if cost as f32 / 256.0 > best[at] + 0.01 {
                continue;
            }
            let (layer, cell) = (at / cells, at % cells);
            let depth = &ground.depth[layer];
            let mut reach = |next: usize, step: f32| {
                let sum = best[at] + step;
                if sum + 0.001 < best[next] {
                    best[next] = sum;
                    before[next] = at as u32;
                    open.push((Reverse((sum * 256.0) as u64), next));
                }
            };
            for (next, step) in [
                (cell - 1, STRAIGHT),
                (cell + 1, STRAIGHT),
                (cell - columns, STRAIGHT),
                (cell + columns, STRAIGHT),
                (cell - columns - 1, ASKEW),
                (cell - columns + 1, ASKEW),
                (cell + columns - 1, ASKEW),
                (cell + columns + 1, ASKEW),
            ] {
                if depth[next] > 0.0 {
                    reach(layer * cells + next, step * (1.0 + EDGE / depth[next]));
                }
            }
            let first = barrels.partition_point(|(a, _)| *a < at);
            for (_, next) in barrels[first..].iter().take_while(|(a, _)| *a == at) {
                reach(*next, down);
            }
        }
        let farthest = || (0..best.len()).filter(|at| best[*at].is_finite()).max_by(|a, b| best[*a].total_cmp(&best[*b]));
        let goal = goal.or_else(farthest).filter(|goal| best[*goal].is_finite())?;
        let mut way = vec![goal];
        while let Some(at) = way.last().map(|at| before[*at]).filter(|at| *at != u32::MAX) {
            way.push(at as usize);
        }
        way.reverse();
        let spots = way.into_iter().map(|at| {
            let (layer, cell) = (at / cells, at % cells);
            let at = ground.raster.middle(cell % columns, cell / columns);
            let width_mm = f64::from(ground.depth[layer][cell]).mul_add(2.0, -1.0).max(1.0) * ground.raster.pitch;
            self.exact(Spot { at, layer, width_mm })
        });
        Some(thinned(&spots.collect::<Vec<Spot>>(), ground.raster.pitch))
    }

    /// On the middle of the line that was drawn there, if it was a line.
    fn exact(&self, spot: Spot) -> Spot {
        let lines = self.shapes.iter().filter(|(layer, shape)| *layer == spot.layer && !shape.is_filled());
        let mut best: Option<(f64, Spot)> = None;
        for (_, shape) in lines {
            let near = shape.bounds.overlaps(&Bounds { min: spot.at, max: spot.at }, 0.0);
            for pair in shape.points().windows(2).filter(|_| near) {
                let at = foot(spot.at, pair[0], pair[1]);
                let far = at.distance(spot.at);
                if far <= shape.radius() && best.is_none_or(|(least, _)| far < least) {
                    best = Some((far, Spot { at, width_mm: 2.0 * shape.radius(), ..spot }));
                }
            }
        }
        best.map_or(spot, |(_, spot)| spot)
    }
}

/// The point of a line that is nearest to a point.
fn foot(p: Point, a: Point, b: Point) -> Point {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let square = dx * dx + dy * dy;
    let along = if square > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / square).clamp(0.0, 1.0) } else { 0.0 };
    Point::new(a.x + along * dx, a.y + along * dy)
}

/// Without the small steps of the raster: each point is the mean of those near it, and only every few are kept.
fn thinned(spots: &[Spot], pitch: f64) -> Vec<Spot> {
    let mut result: Vec<Spot> = Vec::new();
    let mut start = 0;
    while start < spots.len() {
        let layer = spots[start].layer;
        let end = start + spots[start..].iter().take_while(|spot| spot.layer == layer).count();
        let part = &spots[start..end];
        let mut last: Option<usize> = None;
        for (index, spot) in part.iter().enumerate() {
            let is_end = index == 0 || index + 1 == part.len();
            // as many steps as the copper is wide
            let reach = ((spot.width_mm / pitch / 2.0) as usize).clamp(1, 12);
            if !is_end && last.is_some_and(|last| index - last < reach.max(4)) {
                continue;
            }
            last = Some(index);
            let near = &part[index.saturating_sub(reach)..(index + reach + 1).min(part.len())];
            let mean = |pick: fn(&Spot) -> f64| near.iter().map(pick).sum::<f64>() / near.len() as f64;
            let at = if is_end { spot.at } else { Point::new(mean(|s| s.at.x), mean(|s| s.at.y)) };
            result.push(Spot { at, ..*spot });
        }
        start = end;
    }
    result
}

/// The same way with as few points as keep it within this distance (Ramer 1972, Douglas and Peucker 1973).
pub fn straightened(way: &[Spot], within_mm: f64) -> Vec<Spot> {
    let mut kept = vec![false; way.len()];
    let mut open = Vec::new();
    let mut start = 0;
    for index in 0..way.len() {
        if index + 1 == way.len() || way[index + 1].layer != way[index].layer {
            (kept[start], kept[index]) = (true, true);
            open.push((start, index));
            start = index + 1;
        }
    }
    while let Some((from, to)) = open.pop() {
        let off = |index: usize| foot(way[index].at, way[from].at, way[to].at).distance(way[index].at);
        let farthest = (from + 1..to).map(|index| (off(index), index)).max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, index)) = farthest.filter(|(off, _)| *off > within_mm) {
            kept[index] = true;
            open.extend([(from, index), (index, to)]);
        }
    }
    way.iter().zip(kept).filter(|(_, kept)| *kept).map(|(spot, _)| *spot).collect()
}

/// Times that a way goes around the middle of itself, positive or negative with its direction.
pub fn turns(way: &[Spot]) -> f64 {
    let bounds = way.iter().map(|spot| Bounds { min: spot.at, max: spot.at }).reduce(Bounds::joined);
    let Some(bounds) = bounds else { return 0.0 };
    let middle = bounds.min.middle(bounds.max);
    let angle = |p: Point| (p.y - middle.y).atan2(p.x - middle.x);
    let turn = std::f64::consts::TAU;
    let sum: f64 =
        way.windows(2).map(|pair| (angle(pair[1].at) - angle(pair[0].at) + turn * 1.5).rem_euclid(turn) - turn / 2.0).sum();
    sum / turn
}

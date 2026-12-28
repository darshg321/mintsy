//! What lies around an antenna on the board: quantities to hold against what its maker asks for.
use super::find::{Antenna, Kind};
use crate::copper::Copper;
use kicad::layout::{Bounds, Point, Shape};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Surroundings {
    /// The area that is looked at: what the antenna wants free, or else the box around it.
    pub width_mm: f64,
    pub height_mm: f64,
    /// Share of that area that lies beyond the edge of the board, 0 to 1.
    pub beyond_edge: f64,
    /// Share of it with copper of others on any layer.
    pub covered: f64,
    /// The nearest copper of others outside of it: gap, place and layer. Nothing within 30 mm if there is none.
    pub nearest: Option<Near>,
    /// From the area to the nearest edge of the board; 0 if it reaches over it.
    pub to_edge_mm: f64,
    /// Sides of the box around all large copper areas: what the antenna has as its other half.
    pub ground_mm: [f64; 2],
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Near {
    pub gap_mm: f64,
    pub x_mm: f64,
    pub y_mm: f64,
    pub layer: usize,
}

impl Copper<'_> {
    pub fn surroundings(&self, antenna: &Antenna) -> Surroundings {
        const REACH_MM: f64 = 30.0;
        const STEPS: usize = 24;
        let layout = self.layout;
        let areas: Vec<Shape> = if antenna.clear.is_empty() || matches!(antenna.kind, Kind::Printed(_) | Kind::Coil(_)) {
            let Bounds { min, max } = antenna.bounds;
            vec![Shape::polygon(vec![min, Point::new(max.x, min.y), max, Point::new(min.x, max.y)], 0.0)]
        } else {
            antenna.clear.clone()
        };
        let bounds = areas.iter().map(|shape| shape.bounds).reduce(Bounds::joined).unwrap_or(antenna.bounds);
        let (width, height) = (bounds.max.x - bounds.min.x, bounds.max.y - bounds.min.y);
        let board: Vec<Shape> = layout.outline.iter().map(|line| Shape::polygon(line.clone(), 0.0)).collect();
        // the first line is the edge, the others are holes in it
        let is_on_board =
            |p: Point| board.first().is_none_or(|edge| edge.covers(p)) && !board.iter().skip(1).any(|hole| hole.covers(p));
        let own_parts = [antenna.part];
        let own_nets: Vec<usize> = match &antenna.kind {
            Kind::Coil(winding) => vec![winding.nets.0, winding.nets.1],
            _ => antenna.net.into_iter().collect(),
        };
        let is_own = |net: Option<usize>| net.is_some_and(|net| own_nets.contains(&net));
        // tracks and pads near the area, so that the points below are quick
        let mut near: Vec<(usize, Shape)> = Vec::new();
        for track in layout.tracks.iter().filter(|track| !is_own(track.net)) {
            let shape = track.shape();
            if shape.bounds.overlaps(&bounds, REACH_MM) {
                near.push((track.layer, shape));
            }
        }
        for pad in layout.pads.iter().filter(|pad| !is_own(pad.net) && !own_parts.contains(&Some(pad.part))) {
            for layer in (0..layout.layers.len()).filter(|layer| pad.is_on(*layer)) {
                near.extend(
                    pad.shapes
                        .iter()
                        .filter(|shape| shape.bounds.overlaps(&bounds, REACH_MM))
                        .map(|shape| (layer, shape.clone())),
                );
            }
        }
        for area in self.areas.iter().filter(|area| !is_own(area.net) && area.shape.bounds.overlaps(&bounds, REACH_MM)) {
            near.push((area.layer, area.shape.clone()));
        }
        let (mut inside, mut beyond, mut covered) = (0usize, 0usize, 0usize);
        for (i, j) in (0..STEPS).flat_map(|i| (0..STEPS).map(move |j| (i, j))) {
            let share = |i: usize| (i as f64 + 0.5) / STEPS as f64;
            let p = Point::new(bounds.min.x + width * share(i), bounds.min.y + height * share(j));
            if !areas.iter().any(|area| area.covers(p)) {
                continue;
            }
            inside += 1;
            beyond += usize::from(!is_on_board(p));
            covered += usize::from(near.iter().any(|(_, shape)| shape.covers(p)));
        }
        let mut nearest: Option<Near> = None;
        for (layer, shape) in &near {
            for area in &areas {
                let within = nearest.map_or(REACH_MM, |near| near.gap_mm);
                if let Some((gap, at)) = area.gap(shape, within) {
                    if gap > 0.0 && gap < within {
                        nearest = Some(Near { gap_mm: gap, x_mm: at.x, y_mm: at.y, layer: *layer });
                    }
                }
            }
        }
        let to_edge = layout.outline.first().map_or(0.0, |line| {
            let closed: Vec<Point> = line.iter().chain(line.first()).copied().collect();
            let edge = Shape::stroke(closed, 0.0);
            let gaps = areas.iter().filter_map(|area| area.gap(&edge, 1000.0)).map(|(gap, _)| gap);
            gaps.fold(1000.0, f64::min).max(0.0)
        });
        let large = self.areas.iter().filter(|area| area.shape.area() > 50.0 && !is_own(area.net)).map(|area| area.shape.bounds);
        let ground = large.reduce(Bounds::joined);
        let share = |count: usize| count as f64 / inside.max(1) as f64;
        Surroundings {
            width_mm: width,
            height_mm: height,
            beyond_edge: share(beyond),
            covered: share(covered),
            nearest,
            to_edge_mm: to_edge,
            ground_mm: ground.map_or([0.0; 2], |b| [b.max.x - b.min.x, b.max.y - b.min.y]),
        }
    }
}

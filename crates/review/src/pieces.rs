//! All copper of a board by layer and place, so that neighbours are found without comparing everything with everything.
use kicad::layout::{Bounds, Layout, NetId, Point, Shape, Sheet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// Indexes into the lists of `Layout`.
    Track(usize),
    Via(usize),
    Pad(usize),
    Zone(usize),
    Drawing(usize),
}

#[derive(Debug)]
pub struct Piece {
    pub what: What,
    pub layer: usize,
    pub net: Option<NetId>,
    pub shape: Shape,
}

/// Side of a cell in millimetres: about the distance between parts.
const CELL: f64 = 1.0;
/// A shape over more cells than this is kept in a list of its own.
const LARGE: usize = 4096;

/// Shapes sorted into the squares of a grid.
#[derive(Debug, Default)]
pub struct Grid {
    origin: Point,
    columns: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
    large: Vec<u32>,
    bounds: Vec<Bounds>,
}

impl Grid {
    pub fn new(bounds: Vec<Bounds>) -> Self {
        let Some(all) = bounds.iter().copied().reduce(Bounds::joined) else { return Self::default() };
        let count = |from: f64, to: f64| ((to - from) / CELL).ceil().clamp(1.0, 4000.0) as usize;
        let (columns, rows) = (count(all.min.x, all.max.x), count(all.min.y, all.max.y));
        let mut grid = Self {
            origin: all.min,
            columns,
            rows,
            cells: vec![Vec::new(); columns * rows],
            large: Vec::new(),
            bounds: Vec::new(),
        };
        for (index, own) in bounds.iter().enumerate() {
            let (xs, ys) = grid.range(own, 0.0);
            if xs.clone().count() * ys.clone().count() > LARGE {
                grid.large.push(index as u32);
                continue;
            }
            for y in ys {
                for x in xs.clone() {
                    grid.cells[y * columns + x].push(index as u32);
                }
            }
        }
        grid.bounds = bounds;
        grid
    }

    fn range(&self, bounds: &Bounds, margin: f64) -> (std::ops::RangeInclusive<usize>, std::ops::RangeInclusive<usize>) {
        let cell = |value: f64, origin: f64, count: usize| ((value - origin) / CELL).clamp(0.0, count as f64 - 1.0) as usize;
        let x = |value| cell(value, self.origin.x, self.columns);
        let y = |value| cell(value, self.origin.y, self.rows);
        (x(bounds.min.x - margin)..=x(bounds.max.x + margin), y(bounds.min.y - margin)..=y(bounds.max.y + margin))
    }

    /// Everything whose box comes within `margin`, each once and in order.
    pub fn near(&self, bounds: &Bounds, margin: f64) -> Vec<usize> {
        if self.bounds.is_empty() {
            return Vec::new();
        }
        let (xs, ys) = self.range(bounds, margin);
        let cells = ys.flat_map(|y| xs.clone().map(move |x| y * self.columns + x)).flat_map(|cell| &self.cells[cell]);
        let is_near = |index: &usize| self.bounds[*index].overlaps(bounds, margin);
        let mut found: Vec<usize> = cells.chain(&self.large).map(|index| *index as usize).filter(is_near).collect();
        found.sort_unstable();
        found.dedup();
        found
    }
}

#[derive(Debug, Default)]
pub struct Pieces {
    pub all: Vec<Piece>,
    /// For each layer the indexes into `all` and their grid.
    layers: Vec<(Vec<usize>, Grid)>,
}

impl Pieces {
    pub fn new(layout: &Layout) -> Self {
        let mut all = Vec::new();
        for (index, track) in layout.tracks.iter().enumerate() {
            all.push(Piece { what: What::Track(index), layer: track.layer, net: track.net, shape: track.shape() });
        }
        for (index, via) in layout.vias.iter().enumerate() {
            for layer in via.from..=via.to {
                // rings inside that nothing needs are not made
                if via.bare_inside && layer != via.from && layer != via.to {
                    continue;
                }
                all.push(Piece { what: What::Via(index), layer, net: via.net, shape: via.shape() });
            }
        }
        for (index, pad) in layout.pads.iter().enumerate() {
            for layer in (0..layout.layers.len()).filter(|layer| pad.is_on(*layer)) {
                let pieces =
                    pad.shapes.iter().map(|shape| Piece { what: What::Pad(index), layer, net: pad.net, shape: shape.clone() });
                all.extend(pieces);
            }
        }
        for (index, zone) in layout.zones.iter().enumerate() {
            let areas = zone.filled.iter();
            all.extend(areas.map(|(layer, shape)| Piece {
                what: What::Zone(index),
                layer: *layer,
                net: zone.net,
                shape: shape.clone(),
            }));
        }
        for (index, drawn) in layout.drawings.iter().enumerate() {
            if let Sheet::Copper(layer) = drawn.on {
                all.push(Piece { what: What::Drawing(index), layer, net: drawn.net, shape: drawn.shape.clone() });
            }
        }
        all.retain(|piece| !piece.shape.is_empty());
        let mut layers: Vec<(Vec<usize>, Grid)> = Vec::new();
        for layer in 0..layout.layers.len() {
            let own: Vec<usize> = (0..all.len()).filter(|index| all[*index].layer == layer).collect();
            let grid = Grid::new(own.iter().map(|index| all[*index].shape.bounds).collect());
            layers.push((own, grid));
        }
        Self { all, layers }
    }

    /// Indexes of the copper on a layer whose box comes within `margin` of this box.
    pub fn near(&self, layer: usize, bounds: &Bounds, margin: f64) -> impl Iterator<Item = usize> {
        let (own, grid) = &self.layers[layer];
        grid.near(bounds, margin).into_iter().map(|index| own[index])
    }
}

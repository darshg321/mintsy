//! All copper of a board by layer and place, so that neighbours are found without comparing everything with everything.
use kicad::layout::{Bounds, Grid, Layout, NetId, Shape, Sheet};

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

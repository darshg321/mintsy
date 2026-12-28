//! The copper of a board, sorted so that questions can be answered quickly.
mod graph;
mod raster;
mod under;

pub use graph::{Graph, Joint, Kind, Piece, Touch};
pub use raster::{Beside, Cell, Raster};
pub use under::{Break, Broken, Company, Neighbour, Plane, Stretch};

use crate::stack::{Assumption, Stack};
use kicad::layout::{Bounds, Point, Shape};
use kicad::layout::{Layout, NetId, Sheet};
use raster::Edges;

/// Copper of one net, as indexes into the layout.
#[derive(Debug, Clone, Default)]
pub struct Net {
    pub name: String,
    pub tracks: Vec<usize>,
    pub vias: Vec<usize>,
    pub pads: Vec<usize>,
    /// Indexes into `Copper::areas`.
    pub areas: Vec<usize>,
}

/// A filled piece of a zone, or a copper drawing with an inside.
#[derive(Debug, Clone)]
pub struct Area {
    pub net: Option<NetId>,
    pub layer: usize,
    pub shape: Shape,
}

#[derive(Debug)]
pub struct Copper<'a> {
    pub layout: &'a Layout,
    pub stack: Stack,
    pub nets: Vec<Net>,
    pub areas: Vec<Area>,
    pub raster: Raster,
    edges: Vec<Edges>,
}

impl<'a> Copper<'a> {
    pub fn new(layout: &'a Layout) -> Self {
        Self::with(layout, Stack::new(layout))
    }

    /// With the layers of a maker instead of those in the file. There must be as many as the board has.
    pub fn with(layout: &'a Layout, stack: Stack) -> Self {
        let layers = layout.layers.len();
        let shapes = layout.zones.iter().flat_map(|zone| zone.filled.iter().map(|(layer, shape)| (zone.net, *layer, shape)));
        let drawn = layout.drawings.iter().filter_map(|drawn| match drawn.on {
            Sheet::Copper(layer) if drawn.shape.is_filled() => Some((drawn.net, layer, &drawn.shape)),
            _ => None,
        });
        let areas: Vec<Area> = shapes
            .chain(drawn)
            .filter(|(_, layer, shape)| *layer < layers && !shape.is_empty())
            .map(|(net, layer, shape)| Area { net, layer, shape: shape.clone() })
            .collect();
        let bounds = bounds(layout, &areas);
        let mut nets: Vec<Net> = layout.nets.iter().map(|name| Net { name: name.clone(), ..Net::default() }).collect();
        let mut sort = |net: Option<NetId>, index: usize, list: fn(&mut Net) -> &mut Vec<usize>| {
            if let Some(net) = net.and_then(|net| nets.get_mut(net)) {
                list(net).push(index);
            }
        };
        let (mut raster, mut edges) = (Raster::new(bounds, layers, finest(layout)), vec![Edges::new(bounds); layers]);
        for (index, area) in areas.iter().enumerate() {
            sort(area.net, index, |net| &mut net.areas);
            edges[area.layer].add(&area.shape, area.net, Beside::Area, None);
            if let Some(net) = area.net {
                raster.fill(area.layer, &area.shape, net);
            }
        }
        for (index, track) in layout.tracks.iter().enumerate().filter(|(_, track)| track.layer < layers) {
            sort(track.net, index, |net| &mut net.tracks);
            edges[track.layer].add(&track.shape(), track.net, Beside::Track, Some(index));
        }
        for (index, via) in layout.vias.iter().enumerate() {
            sort(via.net, index, |net| &mut net.vias);
            let shape = via.shape();
            edges[via.from..=via.to.min(layers - 1)].iter_mut().for_each(|edges| edges.add(&shape, via.net, Beside::Via, None));
        }
        for (index, pad) in layout.pads.iter().enumerate() {
            sort(pad.net, index, |net| &mut net.pads);
            for (layer, edges) in edges.iter_mut().enumerate().filter(|(layer, _)| pad.is_on(*layer)) {
                let _ = layer;
                pad.shapes.iter().for_each(|shape| edges.add(shape, pad.net, Beside::Pad, None));
            }
        }
        Self { layout, stack, nets, areas, raster, edges }
    }

    /// What the board file does not say and what was taken instead.
    pub fn assumed(&self) -> &[Assumption] {
        &self.stack.assumed
    }

    pub fn net(&self, name: &str) -> Option<NetId> {
        self.layout.nets.iter().position(|net| net == name)
    }

    /// The pad as "U1.3".
    pub fn pad_name(&self, pad: usize) -> String {
        let pad = &self.layout.pads[pad];
        format!("{}.{}", self.layout.part_of(pad).reference, pad.number)
    }

    /// Finds a pad by reference and number; the first one if several have the number.
    pub fn pad(&self, reference: &str, number: &str) -> Option<usize> {
        let part = self.layout.parts.iter().find(|part| part.reference == reference)?;
        part.pad_range().find(|pad| self.layout.pads[*pad].number == number)
    }

    /// Height of the barrel between two layers, from the middle of one foil to that of the other.
    pub fn barrel_mm(&self, one: usize, other: usize) -> f64 {
        let middle = |layer: usize| self.stack.foils.get(layer).map_or(0.0, |foil| foil.depth_mm + foil.thickness_mm / 2.0);
        (middle(one) - middle(other)).abs()
    }
}

/// Cells of 0.1 mm show areas well enough, unless their spokes are thinner than two of them.
fn finest(layout: &Layout) -> f64 {
    let zones = layout.zones.iter().filter(|zone| !zone.filled.is_empty() && !zone.is_teardrop);
    let thin = zones.map(|zone| zone.thermal_bridge).filter(|mm| *mm > 0.0).fold(f64::INFINITY, f64::min);
    if thin < 0.2 { 0.05 } else { 0.1 }
}

fn bounds(layout: &Layout, areas: &[Area]) -> Bounds {
    let tracks = layout.tracks.iter().map(|track| track.shape().bounds);
    let pads = layout.pads.iter().flat_map(|pad| &pad.shapes).filter(|shape| !shape.is_empty()).map(|shape| shape.bounds);
    let vias = layout.vias.iter().map(|via| via.shape().bounds);
    let all = tracks.chain(pads).chain(vias).chain(areas.iter().map(|area| area.shape.bounds));
    let origin = Point::new(0.0, 0.0);
    all.reduce(Bounds::joined).unwrap_or(Bounds { min: origin, max: origin })
}

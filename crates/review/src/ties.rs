//! Footprints that join their own pads with copper on purpose: net ties, solder jumpers that are closed when the board is made.
use crate::circuit::{Circuit, Class};
use crate::pieces::{Piece, What};
use kicad::layout::{Bounds, Layout, NetId, Point, Shape, Sheet};
use std::collections::BTreeSet;

/// A footprint with more pads than this and without `KiCad`'s mark of a net tie is a chip or a connector: copper across its pads is
/// a mistake. The same number as where the wiring is read.
const PADS: usize = 3;

#[derive(Debug)]
pub struct Tie {
    part: usize,
    nets: BTreeSet<NetId>,
    bounds: Bounds,
}

impl Tie {
    pub fn is_for(&self, piece: &Piece, nets: &BTreeSet<NetId>, layout: &Layout) -> bool {
        part_of(piece, layout) == Some(self.part) && nets.is_subset(&self.nets)
    }

    /// Within the tie its nets are one. Elsewhere on the board they are two, and a gap between them counts.
    pub fn joins(&self, one: &Piece, other: &Piece, at: Point, layout: &Layout) -> bool {
        let is_own = |piece: &Piece| part_of(piece, layout) == Some(self.part);
        let is_inside = || self.bounds.overlaps(&Bounds { min: at, max: at }, 0.0);
        let has = |piece: &Piece| piece.net.is_some_and(|net| self.nets.contains(&net));
        has(one) && has(other) && (is_own(one) || is_own(other) || is_inside())
    }
}

fn part_of(piece: &Piece, layout: &Layout) -> Option<usize> {
    match piece.what {
        What::Pad(pad) => Some(layout.pads[pad].part),
        What::Drawing(drawing) => layout.drawings[drawing].part,
        _ => None,
    }
}

pub fn find(layout: &Layout, circuit: &Circuit) -> Vec<Tie> {
    let mut found = Vec::new();
    for (index, part) in layout.parts.iter().enumerate() {
        let pads = layout.pads_of(index);
        let numbers: BTreeSet<&str> = pads.iter().map(|pad| pad.number.as_str()).collect();
        let nets: BTreeSet<NetId> = pads.iter().filter_map(|pad| pad.net).collect();
        // copper across a resistor is a short, whatever it was meant for
        let is_plain = matches!(circuit.classes[index], Class::Other | Class::Connector | Class::Switch | Class::TestPoint);
        if nets.len() < 2 || !part.is_net_tie && (numbers.len() > PADS || !is_plain) {
            continue;
        }
        let drawn = layout.drawings.iter().filter(|drawn| drawn.part == Some(index));
        let drawn: Vec<(usize, &Shape)> = drawn
            .filter_map(|drawn| if let Sheet::Copper(layer) = drawn.on { Some((layer, &drawn.shape)) } else { None })
            .collect();
        // every shape with its layer and net; those that touch hang together
        let own = pads.iter().flat_map(|pad| {
            let layers = (0..layout.layers.len()).filter(move |layer| pad.is_on(*layer));
            layers.flat_map(move |layer| pad.shapes.iter().map(move |shape| (layer, shape, pad.net)))
        });
        let shapes: Vec<(usize, &Shape, Option<NetId>)> =
            own.chain(drawn.into_iter().map(|(layer, shape)| (layer, shape, None))).collect();
        let mut group: Vec<usize> = (0..shapes.len()).collect();
        for a in 0..shapes.len() {
            for b in a + 1..shapes.len() {
                if shapes[a].0 == shapes[b].0 && shapes[a].1.touches(shapes[b].1, 0.001) {
                    let (keep, drop) = (group[a].min(group[b]), group[a].max(group[b]));
                    group.iter_mut().filter(|own| **own == drop).for_each(|own| *own = keep);
                }
            }
        }
        for root in 0..group.len() {
            let members = || shapes.iter().zip(&group).filter(|(_, own)| **own == root).map(|(shape, _)| shape);
            let nets: BTreeSet<NetId> = members().filter_map(|(.., net)| *net).collect();
            if let Some(bounds) = members().map(|(_, shape, _)| shape.bounds).reduce(Bounds::joined).filter(|_| nets.len() > 1) {
                found.push(Tie { part: index, nets, bounds });
            }
        }
    }
    found
}

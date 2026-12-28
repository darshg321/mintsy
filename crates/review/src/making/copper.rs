//! Widths of copper and gaps between nets.
use super::{Check, Sample};
use crate::maker::Of;
use crate::pieces::{Piece, What};
use crate::{Area, Place, Remark, Sure, Verdict};
use kicad::layout::{Point, Shape};

pub fn look(check: &mut Check) {
    let tracks = tracks(check);
    check.judge(Of::Track, tracks);
    let (gaps, pads, touching) = gaps(check);
    check.judge(Of::Gap, gaps);
    check.judge(Of::SmdGap, pads);
    if !touching.is_empty() {
        let remark = Remark::new(
            "nets-touch",
            Area::Making,
            Verdict::Serious,
            "Copper of different nets touches",
            "The board would have a short here; KiCad's own check (DRC) shows it too.",
        );
        let remark = remark.sure(Sure::Likely, crate::Basis::Drawing).source("the board file").places(touching);
        check.out.push(remark);
    }
    let edge = edge(check);
    check.judge(Of::Edge, edge);
}

fn tracks(check: &Check) -> Vec<Sample> {
    let board = check.board;
    let place = |index: usize| {
        let track = &board.tracks()[index];
        let middle = track.start.middle(track.end);
        let nets = board.net(track.net).into_iter().collect();
        Place { layer: board.layer_name(track.layer), nets, ..Place::at(track.mid.unwrap_or(middle)) }
    };
    let tracks = board.tracks().iter().enumerate();
    tracks.map(|(index, track)| Sample { value: track.width, place: place(index), case: check.case(track.layer) }).collect()
}

/// What a piece of copper belongs to, for a person.
fn owner(check: &Check, piece: &Piece) -> Vec<String> {
    match piece.what {
        What::Pad(pad) => vec![check.board.pad_name(&check.board.layout.pads[pad])],
        _ => Vec::new(),
    }
}

pub(super) fn between(check: &Check, one: &Piece, other: &Piece, at: Point) -> Place {
    let nets = [one, other].into_iter().filter_map(|piece| check.board.net(piece.net)).collect();
    let mut parts = owner(check, one);
    parts.extend(owner(check, other));
    Place { layer: check.board.layer_name(one.layer), nets, parts, ..Place::at(at) }
}

/// Gaps between nets, those between soldered pads, and places where two nets touch.
fn gaps(check: &Check) -> (Vec<Sample>, Vec<Sample>, Vec<Place>) {
    let (mut gaps, mut pads, mut touching) = (Vec::new(), Vec::new(), Vec::new());
    let board = check.board;
    let pieces = &board.pieces;
    let is_tie = |piece: &Piece| match piece.what {
        What::Pad(pad) => board.is_net_tie(&board.layout.pads[pad]),
        What::Drawing(index) => {
            let part = board.layout.drawings[index].part.and_then(|part| board.layout.parts.get(part));
            // copper drawn without a net belongs to whatever it touches
            piece.net.is_none() || part.is_some_and(|part| part.is_net_tie)
        }
        _ => false,
    };
    let is_smd = |piece: &Piece| matches!(piece.what, What::Pad(pad) if board.layout.pads[pad].is_smd);
    for layer in 0..board.layers() {
        let case = check.case(layer);
        let Some(reach) = check.reach(Of::Gap, &case) else { continue };
        let wide = check.reach(Of::SmdGap, &case).unwrap_or(0.0).max(reach);
        for (index, one) in pieces.all.iter().enumerate().filter(|(_, piece)| piece.layer == layer) {
            for other_index in pieces.near(layer, &one.shape.bounds, wide).filter(|other| *other > index) {
                let other = &pieces.all[other_index];
                if one.net == other.net || one.what == other.what || is_tie(one) || is_tie(other) {
                    continue;
                }
                let are_pads = is_smd(one) && is_smd(other);
                let Some((gap, at)) = one.shape.gap(&other.shape, if are_pads { wide } else { reach }) else { continue };
                let place = between(check, one, other, at);
                if gap <= 0.0 {
                    if one.net.is_some() && other.net.is_some() {
                        touching.push(place);
                    }
                    continue;
                }
                if are_pads {
                    pads.push(Sample { value: gap, place: place.clone(), case });
                }
                gaps.push(Sample { value: gap, place, case });
            }
        }
    }
    (gaps, pads, touching)
}

/// Copper to the edge of the board. Pads that reach over the edge are meant to: half holes and edge connectors.
fn edge(check: &Check) -> Vec<Sample> {
    let board = check.board;
    let mut samples = Vec::new();
    for line in &board.layout.outline {
        let edge = Shape::stroke(line.clone(), 0.0);
        for layer in 0..board.layers() {
            let case = check.case(layer);
            let Some(reach) = check.reach(Of::Edge, &case) else { continue };
            for index in board.pieces.near(layer, &edge.bounds, reach) {
                let piece = &board.pieces.all[index];
                let is_part_of_edge = matches!(piece.what, What::Pad(pad) if is_at_edge(check, pad, &edge));
                let Some((gap, at)) = piece.shape.gap(&edge, reach).filter(|_| !is_part_of_edge) else { continue };
                let nets = board.net(piece.net).into_iter().collect();
                let parts = owner(check, piece);
                samples.push(Sample {
                    value: gap,
                    place: Place { layer: board.layer_name(layer), nets, parts, ..Place::at(at) },
                    case,
                });
            }
        }
    }
    samples
}

fn is_at_edge(check: &Check, pad: usize, edge: &Shape) -> bool {
    let pad = &check.board.layout.pads[pad];
    pad.is_castellated || pad.shapes.iter().any(|shape| shape.touches(edge, 0.0))
}

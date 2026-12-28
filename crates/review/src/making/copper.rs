//! Widths of copper and gaps between nets.
use super::{Check, GIVEN, STAYS, Sample};
use crate::circuit::Role;
use crate::maker::{Of, Standing};
use crate::pieces::{Piece, What};
use crate::{Area, Place, Remark, Sure, Verdict};
use kicad::layout::{Bounds, NetId, Point, Shape};
use std::collections::{BTreeMap, BTreeSet};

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
    not_connected(check);
    let (edge, areas) = edge(check);
    check.judge(Of::Edge, edge);
    if let Some((gap, _)) = areas.first() {
        let title = format!("Copper areas and ground come closer to the edge than {} asks", check.maker.name);
        let why = "Makers take areas back from the edge themselves. Where an area is narrow there, look at what is left of it.";
        let remark =
            Remark::new("area-edge", Area::Making, Verdict::Minor, title, why).found("nearest area", super::round(*gap), "mm");
        let remark = remark.improve("Set the clearance to the edge in Board Setup and fill the zones again.");
        check.out.push(remark.places(areas.into_iter().map(|(_, place)| place).collect()));
    }
}

/// What the schematic joins and the copper does not.
fn not_connected(check: &mut Check) {
    let open = &check.board.in_pieces;
    let Some((_, words)) = open.first() else { return };
    // an area without its filling in the file is filled when the files for the maker are written
    let is_unfilled =
        check.board.layout.zones.iter().any(|own| own.keepout.is_none() && own.layers != 0 && own.filled.is_empty());
    let mut why = format!("{words}.");
    if is_unfilled {
        why += " Some areas have no filling in the file, so it may be only that: fill them (B) and look again.";
    }
    let places = open.iter().map(|(net, _)| Place { nets: vec![net.clone()], ..Place::default() }).collect();
    let verdict = if is_unfilled { Verdict::Worth } else { Verdict::Serious };
    let title = format!("Nets that the copper does not join: {}", open.len());
    let remark = Remark::new("not-connected", Area::Making, verdict, title, why)
        .improve("Draw what is missing: KiCad's DRC lists it as unconnected items.");
    check.out.push(remark.source("the board file against the schematic").places(places));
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
    tracks.map(|(index, track)| Sample::new(track.width, place(index), check.case(track.layer))).collect()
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
    // copper drawn without a net belongs to whatever it touches
    let is_loose = |piece: &Piece| matches!(piece.what, What::Drawing(_)) && piece.net.is_none();
    let is_smd = |piece: &Piece| matches!(piece.what, What::Pad(pad) if board.layout.pads[pad].is_smd);
    // which nets a piece of copper without one touches
    let mut joins: BTreeMap<usize, Vec<(NetId, Place)>> = BTreeMap::new();
    for layer in 0..board.layers() {
        let case = check.case(layer);
        let Some(reach) = check.reach(Of::Gap, &case) else { continue };
        let wide = check.reach(Of::SmdGap, &case).unwrap_or(0.0).max(reach);
        for (index, one) in pieces.all.iter().enumerate().filter(|(_, piece)| piece.layer == layer) {
            for other_index in pieces.near(layer, &one.shape.bounds, wide).filter(|other| *other > index) {
                let other = &pieces.all[other_index];
                if one.net == other.net || one.what == other.what || is_loose(one) && is_loose(other) {
                    continue;
                }
                if is_loose(one) || is_loose(other) {
                    let (own, theirs) = if is_loose(one) { (index, other) } else { (other_index, one) };
                    if let (Some((gap, at)), Some(net)) = (one.shape.gap(&other.shape, 0.001), theirs.net)
                        && gap <= 0.0
                    {
                        joins.entry(own).or_default().push((net, between(check, one, other, at)));
                    }
                    continue;
                }
                let are_pads = is_smd(one) && is_smd(other);
                let Some((gap, at)) = one.shape.gap(&other.shape, if are_pads { wide } else { reach }) else { continue };
                if board.is_joined(one, other, at) {
                    continue;
                }
                let place = between(check, one, other, at);
                if gap <= 0.0 {
                    if one.net.is_some() && other.net.is_some() {
                        touching.push(place);
                    }
                    continue;
                }
                if are_pads {
                    pads.push(Sample::new(gap, place.clone(), case));
                }
                gaps.push(Sample::new(gap, place, case));
            }
        }
    }
    for (own, joined) in joins {
        let nets: BTreeSet<NetId> = joined.iter().map(|(net, _)| *net).collect();
        if nets.len() > 1 && !board.is_tie(&pieces.all[own], &nets) {
            // the places where it meets the first and another net
            let first = joined[0].0;
            let mut place = joined[0].1.clone();
            place.nets.extend(joined.iter().find(|(net, _)| *net != first).and_then(|(net, _)| board.net(Some(*net))));
            touching.push(place);
        }
    }
    (gaps, pads, touching)
}

/// Copper to the edge of the board. Pads that reach over the edge are meant to: half holes and edge connectors.
/// Areas are apart, because a maker can move their border.
fn edge(check: &Check) -> (Vec<Sample>, Vec<(f64, Place)>) {
    let board = check.board;
    let (mut samples, mut areas) = (Vec::new(), Vec::new());
    for line in &board.layout.outline {
        let edge = Shape::stroke(line.clone(), 0.0);
        for layer in 0..board.layers() {
            let case = check.case(layer);
            let Some(reach) = check.reach(Of::Edge, &case) else { continue };
            let back = check.limit(Of::Edge, &case).and_then(|limit| limit.least).unwrap_or(reach);
            for index in board.pieces.near(layer, &edge.bounds, reach) {
                let piece = &board.pieces.all[index];
                let is_part_of_edge = matches!(piece.what, What::Pad(pad) if is_at_edge(check, pad, &edge));
                let Some((gap, at)) = piece.shape.gap(&edge, reach).filter(|_| !is_part_of_edge) else { continue };
                let nets = board.net(piece.net).into_iter().collect();
                let parts = owner(check, piece);
                let place = Place { layer: board.layer_name(layer), nets, parts, ..Place::at(at) };
                // a burr of ground at the edge, or of a logo, joins nothing that matters
                let is_harmless = matches!(piece.what, What::Zone(_))
                    || board.circuit.role(piece.net) == Some(Role::Ground)
                    || piece.net.is_none() && matches!(piece.what, What::Drawing(_));
                if !is_harmless {
                    // a socket that is let into the edge has its pads there
                    let is_given =
                        matches!(piece.what, What::Pad(pad) if sits_at_edge(check, board.layout.pads[pad].part, &edge));
                    let can_be_cut = stays(check, piece, back - gap);
                    // the mill holds 0.2 mm; nearer than half of that it cuts for certain
                    let eased = is_given.then_some(GIVEN).or((can_be_cut && gap >= back / 2.0 - 0.0005).then_some(STAYS));
                    samples.push(Sample { eased, can_be_cut, ..Sample::new(gap, place, case) });
                } else if check.limit(Of::Edge, &case).is_some_and(|limit| limit.judge(gap).0 >= Standing::Risky) {
                    areas.push((gap, Place { value: Some(super::round(gap)), ..place }));
                }
            }
        }
    }
    areas.sort_by(|a, b| a.0.total_cmp(&b.0));
    (samples, areas)
}

/// Whether enough of this copper is left if so much of its side is cut away.
pub(super) fn stays(check: &Check, piece: &Piece, cut: f64) -> bool {
    /// About what any maker can etch.
    const LEAST: f64 = 0.1;
    match piece.what {
        What::Track(track) => {
            let width = check.board.tracks()[track].width;
            width - cut >= LEAST.max(width / 2.0) - 1e-6
        }
        // enough of the ring to hold on to
        What::Via(via) => check.board.vias()[via].ring() - cut >= LEAST / 2.0,
        What::Pad(pad) => {
            let pad = &check.board.layout.pads[pad];
            pad.hole.is_none_or(|hole| super::holes::ring(pad, &hole) - cut >= LEAST / 2.0)
        }
        What::Zone(_) | What::Drawing(_) => true,
    }
}

fn is_at_edge(check: &Check, pad: usize, edge: &Shape) -> bool {
    let pad = &check.board.layout.pads[pad];
    pad.is_castellated || pad.shapes.iter().any(|shape| shape.touches(edge, 0.0))
}

/// Whether the edge runs through the part.
fn sits_at_edge(check: &Check, part: usize, edge: &Shape) -> bool {
    let layout = &check.board.layout;
    // a socket that sits in a cutout has its pads beside it and its body over it
    let body = layout.parts[part].courtyard.iter().flatten().flatten().map(|at| Bounds { min: *at, max: *at });
    let boxes = layout.pads_of(part).iter().filter_map(kicad::layout::Pad::bounds).chain(body);
    let Some(bounds) = boxes.reduce(Bounds::joined) else { return false };
    let (a, b) = (bounds.min, bounds.max);
    Shape::polygon(vec![a, Point::new(b.x, a.y), b, Point::new(a.x, b.y)], 0.0).touches(edge, 0.0)
}

//! Holes: their size, the copper around them, and what is next to them.
use super::{CUT, Check, GIVEN, ONE_NET, Sample, copper};
use crate::maker::{Case, Of, Standing};
use crate::pieces::{Grid, Piece, What};
use crate::{Area, Board, Place, Remark, Verdict};
use kicad::layout::{Bounds, Hole, Layers, NetId, Pad, Point, Shape};

/// A hole of a via or a pad.
struct Drilled {
    hole: Hole,
    /// A via, or a hole in a larger pad that does what a via does.
    is_via: bool,
    shape: Shape,
    /// Index of the pad; `None` for a via.
    pad: Option<usize>,
    net: Option<NetId>,
    /// Copper layers it goes through.
    layers: Layers,
    place: Place,
}

pub fn look(check: &mut Check) {
    let holes = all(check.board);
    sizes(check, &holes);
    rings(check);
    next_to_each_other(check, &holes);
    next_to_copper(check, &holes);
    half_holes(check);
    density(check, holes.len());
}

fn all(board: &Board) -> Vec<Drilled> {
    let through = (0..board.layers()).fold(0, |set, layer| set | 1 << layer);
    let vias = board.vias().iter().filter(|via| via.drill > 0.0).map(|via| {
        let hole = Hole { at: via.at, size: [via.drill; 2], degrees: 0.0, plated: true };
        let nets = board.net(via.net).into_iter().collect();
        Drilled {
            hole,
            is_via: true,
            shape: hole.shape(),
            pad: None,
            net: via.net,
            layers: via.layers(),
            place: Place { nets, ..Place::at(via.at) },
        }
    });
    let pads = board.layout.pads.iter().enumerate().filter_map(|(index, pad)| {
        let hole = pad.hole.map(|hole| Hole { plated: hole.plated && !is_without_copper(pad, &hole), ..hole })?;
        let nets = board.net(pad.net).into_iter().collect();
        let place = Place { nets, parts: vec![board.pad_name(pad)], ..Place::at(hole.at) };
        let larger = larger_pad(board, index).filter(|_| hole.plated);
        let is_via = larger.is_some();
        Some(Drilled {
            hole,
            is_via,
            shape: hole.shape(),
            pad: Some(index),
            net: pad.net.or(larger.and_then(|own| own.net)),
            layers: through,
            place,
        })
    });
    vias.chain(pads).collect()
}

/// A hole "with plating" and no copper around it to speak of, on no net: a peg of a connector, drawn carelessly.
fn is_without_copper(pad: &Pad, hole: &Hole) -> bool {
    // a ring that a drill within its tolerance can cut open; with a number it is meant to be soldered
    let least = if pad.number.is_empty() { 0.075 } else { 0.005 };
    hole.plated && pad.net.is_none() && ring(pad, hole) < least
}

/// Vias below a chip or round a screw, drawn as pads with the number of the large pad they are in.
fn larger_pad(board: &Board, index: usize) -> Option<&Pad> {
    let pad = &board.layout.pads[index];
    let own = pad.size[0].max(pad.size[1]);
    let others = board.layout.pads_of(pad.part).iter().filter(|other| other.number == pad.number && !pad.number.is_empty());
    let mut others = others.filter(|other| other.size[0].min(other.size[1]) > own);
    others.find(|other| other.shapes.iter().any(|shape| shape.covers(pad.at)))
}

fn case(check: &Check, drill: f64) -> Case {
    Case { drill, ..check.case(0) }
}

fn sizes(check: &mut Check, holes: &[Drilled]) {
    let sample = |hole: &Drilled, value: f64| Sample::new(value, hole.place.clone(), case(check, hole.hole.width()));
    let some = |wanted: fn(&Hole) -> bool, value: fn(&Hole) -> f64| -> Vec<Sample> {
        holes.iter().filter(|hole| wanted(&hole.hole)).map(|hole| sample(hole, value(&hole.hole))).collect()
    };
    let drills = some(|hole| hole.plated && !hole.is_slot(), Hole::width);
    let bare = some(|hole| !hole.plated && !hole.is_slot(), Hole::width);
    let plated_slots = some(|hole| hole.plated && hole.is_slot(), Hole::width);
    // a peg of a connector
    let bare_slots = some(|hole| !hole.plated && hole.is_slot(), Hole::width);
    let bare_slots = bare_slots.into_iter().map(|slot| Sample { eased: Some(GIVEN), ..slot }).collect();
    let ratios = some(Hole::is_slot, |hole| hole.size[0].max(hole.size[1]) / hole.width());
    let depth = check.board.thickness();
    let deep: Vec<Sample> =
        holes.iter().filter(|hole| hole.hole.plated).map(|hole| sample(hole, depth / hole.hole.width())).collect();
    let vias = check.board.vias().iter().map(|via| {
        Sample::new(
            via.size,
            Place { nets: check.board.net(via.net).into_iter().collect(), ..Place::at(via.at) },
            case(check, via.drill),
        )
    });
    let vias: Vec<Sample> = vias.collect();
    check.judge(Of::Drill, drills);
    check.judge(Of::DrillBare, bare);
    check.judge(Of::SlotPlated, plated_slots);
    check.judge(Of::SlotBare, bare_slots);
    check.judge(Of::SlotRatio, ratios);
    check.judge(Of::HoleRatio, deep);
    check.judge(Of::Via, vias);
}

/// Least copper between the hole and the edge of the pad.
pub(super) fn ring(pad: &Pad, hole: &Hole) -> f64 {
    let half = (hole.size[0] - hole.size[1]) / 2.0;
    let along = if half > 0.0 { Point::new(half, 0.0) } else { Point::new(0.0, half) };
    // round the hole, or round both ends of a slot
    let around = (0..24).flat_map(|step| {
        let from = f64::from(step) * std::f64::consts::TAU / 24.0;
        let rim = Point::new(from.cos() * hole.width() / 2.0, from.sin() * hole.width() / 2.0);
        [along, Point::new(-along.x, -along.y)].map(|end| rim.offset(end).rotated(hole.degrees).offset(hole.at))
    });
    let depth = |p: Point| pad.shapes.iter().map(|shape| shape.depth(p)).fold(f64::NEG_INFINITY, f64::max);
    around.map(depth).fold(f64::INFINITY, f64::min)
}

fn rings(check: &mut Check) {
    let board = check.board;
    let vias = board.vias().iter().filter(|via| via.drill > 0.0).map(|via| {
        Sample::new(
            via.ring(),
            Place { nets: board.net(via.net).into_iter().collect(), ..Place::at(via.at) },
            Case { drill: via.drill, ..check.case(via.from) },
        )
    });
    let vias: Vec<Sample> = vias.collect();
    let (mut plated, mut bare, mut careless) = (Vec::new(), Vec::new(), Vec::new());
    let pads = board.layout.pads.iter().enumerate().filter(|(_, pad)| pad.layers != 0 && !pad.is_castellated);
    for (index, pad) in pads {
        let Some(hole) = pad.hole else { continue };
        let ring = ring(pad, &hole);
        let place = Place { parts: vec![board.pad_name(pad)], ..Place::at(hole.at) };
        if is_without_copper(pad, &hole) {
            careless.push(place);
            continue;
        }
        // a small negative number is rounding: the hole is as large as the pad
        let sample = Sample::new(ring.max(0.0), place, case(check, hole.width()));
        if hole.plated && larger_pad(board, index).is_some() {
            continue;
        }
        if hole.plated {
            plated.push(sample);
        } else if ring > 0.01 {
            bare.push(sample);
        }
    }
    check.judge(Of::RingVia, vias);
    check.judge(Of::RingPad, plated);
    check.judge(Of::RingBare, bare);
    if !careless.is_empty() {
        let title = format!("Holes marked as plated, but without copper around them: {}", careless.len());
        let why = "They are in the drill file for plated holes. Makers make them bare, or ask what is meant.";
        let remark = Remark::new("hole-without-copper", Area::Making, Verdict::Minor, title, why);
        check.out.push(remark.improve("Set these pads to \"NPTH, mechanical\" in the footprint.").places(careless));
    }
}

fn next_to_each_other(check: &mut Check, holes: &[Drilled]) {
    let grid = Grid::new(holes.iter().map(|hole| hole.shape.bounds).collect());
    let general = case(check, 0.0);
    let reach = |of: Of| check.reach(of, &general).unwrap_or(0.0);
    let far = reach(Of::HolesVia).max(reach(Of::HolesPad));
    let (mut vias, mut pads, mut merged, mut cut) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (index, one) in holes.iter().enumerate() {
        for other in grid.near(&one.shape.bounds, far).into_iter().filter(|other| *other > index).map(|other| &holes[other]) {
            if one.layers & other.layers == 0 {
                continue;
            }
            // holes of one pad that run into each other are a slot drawn the old way
            let is_one_part = one.pad.zip(other.pad).is_some_and(|(a, b)| {
                let pads = &check.board.layout.pads;
                pads[a].part == pads[b].part && pads[a].number == pads[b].number
            });
            let Some((gap, at)) = one.shape.gap(&other.shape, far) else { continue };
            if gap <= 0.0 && is_one_part {
                continue;
            }
            let mut place = Place { nets: one.place.nets.clone(), ..Place::at(at) };
            place.parts = one.place.parts.iter().chain(&other.place.parts).cloned().collect();
            place.nets.extend(other.place.nets.iter().filter(|net| !one.place.nets.contains(net)).cloned());
            if gap <= 0.0 {
                if one.net == other.net { &mut merged } else { &mut cut }.push(place);
                continue;
            }
            // the wider wall is asked for where pins are soldered in
            let are_pins = [one, other].iter().all(|own| own.hole.plated && !own.is_via);
            let list = if are_pins { &mut pads } else { &mut vias };
            let is_one_part = one.pad.zip(other.pad).is_some_and(|(a, b)| {
                let pads = &check.board.layout.pads;
                pads[a].part == pads[b].part
            });
            let eased = (one.net.is_some() && one.net == other.net).then_some(ONE_NET).or(is_one_part.then_some(GIVEN));
            list.push(Sample { eased, ..Sample::new(gap, place, general) });
        }
    }
    check.judge(Of::HolesVia, vias);
    check.judge(Of::HolesPad, pads);
    for (places, verdict, why) in [
        (cut, Verdict::Serious, "Drilled into each other, they join two nets and can break the drill."),
        (
            merged,
            Verdict::Minor,
            "They are on one net, so nothing is lost, but the second hole can break the drill; some makers ask.",
        ),
    ] {
        if !places.is_empty() {
            let title = format!("Holes that run into each other: {}", places.len());
            let remark = Remark::new("holes-overlap", Area::Making, verdict, title, why);
            check.out.push(remark.improve("Remove one of each pair.").places(places));
        }
    }
}

/// The wall of a hole to copper of other nets. Outside, the ring usually keeps them apart.
fn next_to_copper(check: &mut Check, holes: &[Drilled]) {
    let (mut vias, mut pads, mut bare, mut in_areas) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let pieces = &check.board.pieces;
    for hole in holes {
        let (of, list) = match hole.pad {
            _ if !hole.hole.plated => (Of::HoleCopperBare, &mut bare),
            Some(_) if !hole.is_via => (Of::HoleCopperPad, &mut pads),
            _ => (Of::HoleCopperVia, &mut vias),
        };
        for layer in (0..check.board.layers()).filter(|layer| hole.layers & 1 << layer != 0) {
            let case = check.case(layer);
            let Some(reach) = check.reach(of, &case) else { continue };
            let back = check.limit(of, &case).and_then(|limit| limit.least).unwrap_or(reach);
            let mut nearest: Option<(f64, Point, &Piece)> = None;
            let mut eased = None;
            let own_part = hole.pad.map(|pad| check.board.layout.pads[pad].part);
            for piece in pieces.near(layer, &hole.shape.bounds, reach).map(|index| &pieces.all[index]) {
                let is_own = match piece.what {
                    What::Pad(pad) => {
                        let is_ring = !hole.hole.plated && own_part == Some(check.board.layout.pads[pad].part);
                        is_same_pad(check.board, hole.pad, pad) || is_ring && piece.shape.touches(&hole.shape, 0.01)
                    }
                    // drawn copper without a net is part of a logo or of an antenna
                    What::Drawing(_) => piece.net.is_none(),
                    _ => false,
                };
                if is_own || hole.hole.plated && piece.net == hole.net {
                    continue;
                }
                let within = nearest.map_or(reach, |(gap, ..)| gap);
                let Some((gap, at)) = hole.shape.gap(&piece.shape, within) else { continue };
                // a maker keeps the areas off his bare holes himself, and only them
                // copper that has lost its net is on the net of what it touches
                if (hole.net.is_none() || piece.net.is_none()) && hole.hole.plated && gap <= 0.0 {
                    continue;
                }
                if !hole.hole.plated && matches!(piece.what, What::Zone(_)) {
                    in_areas.push(hole.place.clone());
                    continue;
                }
                // what lies within one part is the choice of who made it, as long as it can be made
                let is_one_part = matches!(piece.what, What::Pad(pad) if own_part == Some(check.board.layout.pads[pad].part));
                if is_one_part && check.limit(of, &case).is_some_and(|limit| limit.judge(gap).0 <= Standing::Near) {
                    continue;
                }
                nearest = Some((gap, at, piece));
                eased = is_one_part.then_some(GIVEN);
            }
            if let Some((gap, at, piece)) = nearest {
                let place = copper::between(check, piece, piece, at);
                let mut nets = hole.place.nets.clone();
                nets.extend(place.nets.into_iter().take(1));
                let mut parts = hole.place.parts.clone();
                parts.extend(place.parts.into_iter().take(1));
                // he takes the copper back from a bare hole, which only a narrow track does not survive
                let can_be_cut = !hole.hole.plated && copper::stays(check, piece, back - gap);
                list.push(Sample {
                    eased: eased.or(can_be_cut.then_some(CUT)),
                    can_be_cut,
                    ..Sample::new(gap, Place { layer: place.layer, parts, nets, ..Place::at(at) }, case)
                });
            }
        }
    }
    check.judge(Of::HoleCopperVia, vias);
    check.judge(Of::HoleCopperPad, pads);
    check.judge(Of::HoleCopperBare, bare);
    in_areas.dedup();
    if !in_areas.is_empty() {
        let title = format!("Bare holes with a copper area close to them: {}", in_areas.len());
        let why = "A bare hole must stay free of copper while the others are plated. Makers take the copper back themselves, by about 0.2 mm.";
        let remark = Remark::new("bare-hole-area", Area::Making, Verdict::Minor, title, why);
        check
            .out
            .push(remark.improve("Set the hole clearance in Board Setup to 0.25 mm and fill the zones again.").places(in_areas));
    }
}

/// Pads of one part with one number are one pin: a thermal pad with its holes.
fn is_same_pad(board: &Board, one: Option<usize>, other: usize) -> bool {
    let pads = &board.layout.pads;
    one.is_some_and(|one| pads[one].part == pads[other].part && pads[one].number == pads[other].number)
}

/// Plated holes that the edge of the board cuts through.
pub(super) fn half(board: &Board) -> Vec<(&Pad, Hole)> {
    let edges: Vec<Shape> = board.layout.outline.iter().map(|line| Shape::stroke(line.clone(), 0.0)).collect();
    let is_cut = |hole: &Hole| edges.iter().any(|edge| edge.touches(&hole.shape(), 0.0));
    let holes = board.layout.pads.iter().filter_map(|pad| Some((pad, pad.hole?)));
    holes.filter(|(pad, hole)| hole.plated && (pad.is_castellated || is_cut(hole))).collect()
}

fn half_holes(check: &mut Check) {
    let holes = half(check.board);
    let general = case(check, 0.0);
    let place = |pad: &Pad, hole: &Hole| Place { parts: vec![check.board.pad_name(pad)], ..Place::at(hole.at) };
    let sizes = holes.iter().map(|(pad, hole)| Sample::new(hole.width(), place(pad, hole), general));
    let sizes: Vec<Sample> = sizes.collect();
    let bounds: Vec<Bounds> = holes.iter().map(|(_, hole)| hole.shape().bounds).collect();
    let grid = Grid::new(bounds.clone());
    let mut gaps = Vec::new();
    for (index, (pad, hole)) in holes.iter().enumerate() {
        for other in grid.near(&bounds[index], 1.0).into_iter().filter(|other| *other > index) {
            if let Some((gap, _)) = hole.shape().gap(&holes[other].1.shape(), 1.0).filter(|(gap, _)| *gap > 0.0) {
                gaps.push(Sample::new(gap, place(pad, hole), general));
            }
        }
    }
    check.judge(Of::CastellatedDrill, sizes);
    check.judge(Of::CastellatedGap, gaps);
}

fn density(check: &mut Check, holes: usize) {
    let area: f64 = check.board.layout.outline.first().map_or(0.0, |line| Shape::polygon(line.clone(), 0.0).area());
    if area > 0.0 {
        let sample = Sample::new(holes as f64 / area * 1e6, Place::default(), case(check, 0.0));
        check.judge(Of::HolesPerM2, vec![sample]);
    }
}

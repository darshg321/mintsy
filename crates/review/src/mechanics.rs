//! What a hand, a screw or a crash does to the board, and how somebody measures and repairs it.
use crate::circuit::{Class, Role};
use crate::{Area, Basis, Board, Place, Remark, Sure, Verdict};
use kicad::layout::{Bounds, Pad, Point, Shape};
use std::collections::BTreeSet;

pub fn look(board: &Board, out: &mut Vec<Remark>) {
    capacitors_at_the_edge(board, out);
    screws(board, out);
    programming(board, out);
    probes(board, out);
}

/// Ceramic breaks when the board bends, and it bends most where it is broken out of its panel and where it hits something.
fn capacitors_at_the_edge(board: &Board, out: &mut Vec<Remark>) {
    /// As near as this to the edge a chip bends with it.
    const NEAR: f64 = 1.0;
    let Some(line) = board.layout.outline.first() else { return };
    let edge = Shape::stroke(line.clone(), 0.0);
    let mut found: Vec<(f64, bool, Place)> = Vec::new();
    for (index, part) in board.fitted().filter(|(index, _)| board.circuit.classes[*index] == Class::Capacitor) {
        // small chips are stiff enough: makers warn from 0805 on
        if crate::making::chip(part).is_none_or(|size| size < 4) {
            continue;
        }
        let pads = board.layout.pads_of(index);
        let nearest = pads.iter().flat_map(|pad| &pad.shapes).filter_map(|shape| shape.gap(&edge, NEAR));
        let Some((gap, _)) = nearest.min_by(|a, b| a.0.total_cmp(&b.0)) else { continue };
        let is_supply = pads.iter().any(|pad| board.circuit.role(pad.net) == Some(Role::Supply));
        let nets = pads.iter().filter_map(|pad| board.net(pad.net)).collect();
        let place = Place { value: Some((gap * 100.0).round() / 100.0), nets, ..crate::making::place(board, index) };
        found.push((gap, is_supply, place));
    }
    if found.is_empty() {
        return;
    }
    found.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.total_cmp(&b.0)));
    let (gap, is_supply, _) = found[0];
    let why = if is_supply {
        "Large ceramic chips crack when the board bends, most of all at its edge, and a cracked one across a supply is a short."
    } else {
        "Large ceramic chips crack when the board bends, most of all at its edge."
    };
    let verdict = if is_supply { Verdict::Worth } else { Verdict::Minor };
    let title = format!("Large ceramic capacitors at the edge: {}", found.len());
    out.push(
        Remark::new("capacitor-edge", Area::Mechanics, verdict, title, why)
            .found("pad to the edge, the nearest", (gap * 100.0).round() / 100.0, "mm")
            .counts("bending reaches chips of 0805 and larger up to", NEAR, "mm")
            .improve("Move them inwards, turn them so that they lie along the edge, or use smaller cases or ones with soft ends.")
            .sure(Sure::Likely, Basis::Drawing)
            .source("Murata, FAQ on cracks of ceramic capacitors by board bending")
            .places(found.into_iter().map(|(.., place)| place).collect()),
    );
}

/// The head of a screw presses on what is next to its hole.
fn screws(board: &Board, out: &mut Vec<Remark>) {
    let mut under = Vec::new();
    let mut worst = 0.0_f64;
    for (index, pad) in board.layout.pads.iter().enumerate() {
        let part = board.layout.part_of(pad);
        let Some(hole) = pad.hole.filter(|hole| !hole.is_slot() && (2.0..=6.5).contains(&hole.width())) else { continue };
        // a hole for a screw stands alone; pegs of connectors come with pins
        if part.pads > 9 || board.layout.pads_of(pad.part).iter().filter(|own| own.net.is_some()).any(|own| own.net != pad.net) {
            continue;
        }
        let is_mount =
            part.footprint.to_uppercase().contains("HOLE") || part.reference.starts_with('H') || part.reference.starts_with("MH");
        if !is_mount {
            continue;
        }
        // a spacer that is soldered to the board holds the screw on its other end
        if board.layout.pads_of(pad.part).iter().any(|own| own.paste.contains(&true)) {
            continue;
        }
        // ISO 7045: the head of a screw is 1.75 to 1.9 times as wide as the hole it goes through
        let head = Shape::stroke(vec![hole.at], hole.width() * 1.9 / 2.0);
        for side in [0, 1] {
            let layer = board.side_layer(side);
            for piece in board.pieces.near(layer, &head.bounds, 0.0).map(|index| &board.pieces.all[index]) {
                let crate::pieces::What::Pad(other) = piece.what else { continue };
                let other_pad = &board.layout.pads[other];
                // a mark for the machine may be covered
                let is_used = other_pad.net.is_some_and(|net| board.circuit.nets[net].pads.len() > 1);
                if other == index || other_pad.part == pad.part || !is_used || !piece.shape.touches(&head, 0.0) {
                    continue;
                }
                worst = worst.max(hole.width() * 1.9);
                let place = Place {
                    layer: board.layer_name(layer),
                    parts: vec![board.pad_name(other_pad), board.part_name(part)],
                    nets: board.net(other_pad.net).into_iter().collect(),
                    ..Place::at(other_pad.at)
                };
                under.push(place);
            }
        }
    }
    if under.is_empty() {
        return;
    }
    let title = format!("Pads under the head of a screw: {}", under.len());
    let why = "The screw or its washer presses on the part, or joins its pad to the housing.";
    out.push(
        Remark::new("screw-head", Area::Mechanics, Verdict::Worth, title, why)
            .found("width of the head", (worst * 10.0).round() / 10.0, "mm")
            .improve("Move the parts away from the hole, or use a screw with a small head and a plastic washer.")
            .sure(Sure::Likely, Basis::Drawing)
            .source("ISO 7045 (pan head screws): M3 has a head of 5.6 mm in a hole of 3.2 mm")
            .places(under),
    );
}

/// Pads that a cable or a needle reaches.
fn is_reachable(board: &Board, pad: &Pad) -> bool {
    let class = board.circuit.classes[pad.part];
    matches!(class, Class::Connector | Class::TestPoint) || pad.is_test_point || pad.hole.is_some_and(|hole| hole.plated)
}

/// Pins by which a processor gets its first program or shows what it does.
fn programming(board: &Board, out: &mut Vec<Remark>) {
    let usb = crate::protection::usb_lines(board);
    const WIRES: [&str; 12] =
        ["SWDIO", "SWCLK", "SWDCLK", "SWCLKTCK", "SWDIOTMS", "PA13", "PA14", "TCK", "TMS", "UPDI", "JTCK", "JTMS"];
    let mut hidden = Vec::new();
    for (index, part) in board.fitted().filter(|(index, _)| board.circuit.classes[*index] == Class::Processor) {
        let pads = board.layout.pads_of(index);
        let is_wire = |pad: &&Pad| pad.function.split(['/', '_', '-']).any(|name| WIRES.contains(&name.to_uppercase().as_str()));
        let wires: Vec<&Pad> = pads.iter().filter(is_wire).collect();
        if wires.is_empty() {
            continue;
        }
        let reaches = |pad: &Pad| {
            let net = board.circuit.net(pad.net);
            net.is_some_and(|net| net.pads.iter().any(|other| is_reachable(board, &board.layout.pads[*other])))
        };
        // a USB socket at the processor is another way in
        let has_usb = pads.iter().any(|pad| {
            let nets = board.circuit.net(pad.net).filter(|net| net.role == Role::Signal);
            nets.is_some_and(|net| {
                net.pads.iter().any(|other| {
                    let other = &board.layout.pads[*other];
                    let is_usb = board.layout.part_of(other).footprint.to_uppercase().contains("USB");
                    (is_usb || pad.net.is_some_and(|net| usb[net])) && board.circuit.classes[other.part] == Class::Connector
                })
            })
        });
        if !wires.iter().all(|pad| reaches(pad)) {
            hidden.push((
                has_usb,
                Place { nets: wires.iter().filter_map(|pad| board.net(pad.net)).collect(), ..crate::making::place(board, index) },
            ));
            let _ = part;
        }
    }
    if hidden.is_empty() {
        return;
    }
    let only_usb = hidden.iter().all(|(has_usb, _)| *has_usb);
    let (verdict, why) = if only_usb {
        (
            Verdict::Minor,
            "It can be loaded over USB. If a program ever locks that way, or to look inside while it runs, there is nothing to connect to.",
        )
    } else {
        (
            Verdict::Worth,
            "Its debug pins reach no connector, test point or hole, so nothing can be loaded or looked at once it is soldered.",
        )
    };
    out.push(
        Remark::new("debug-pins", Area::Test, verdict, "The debug pins of a processor cannot be reached", why)
            .improve("Give each of them a bare pad of 1 mm or a pin.")
            .places(hidden.into_iter().map(|(_, place)| place).collect()),
    );
}

/// Whether each supply has a place for the tip of a meter.
fn probes(board: &Board, out: &mut Vec<Remark>) {
    /// A tip rests on a pad of this width without slipping to the next one.
    const TIP: f64 = 0.8;
    let fits = |pad: &Pad| {
        let bounds: Option<Bounds> = pad.bounds();
        let width = bounds.map_or(0.0, |own| (own.max.x - own.min.x).min(own.max.y - own.min.y));
        width >= TIP && board.circuit.classes[pad.part] != Class::Processor || is_reachable(board, pad)
    };
    let mut without = Vec::new();
    let mut supplies = BTreeSet::new();
    for (id, net) in board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role == Role::Supply && net.pads.len() > 2) {
        supplies.insert(id);
        if !net.pads.iter().any(|pad| fits(&board.layout.pads[*pad])) {
            let at = net.pads.first().map_or(Point::default(), |pad| board.layout.pads[*pad].at);
            without.push(Place { nets: vec![board.layout.nets[id].clone()], ..Place::at(at) });
        }
    }
    let has_points = board.layout.pads.iter().any(|pad| pad.is_test_point || board.circuit.classes[pad.part] == Class::TestPoint);
    if !without.is_empty() {
        let title = format!("Supplies without a place for a probe: {}", without.len());
        let why = "All their pads are narrower than the tip of a meter, so measuring them means risking a short.";
        out.push(
            Remark::new("supply-probe", Area::Test, Verdict::Minor, title, why)
                .counts("a tip needs a pad of", TIP, "mm")
                .improve("Give each of them a bare round pad of 1 mm.")
                .places(without),
        );
    } else if !has_points && !supplies.is_empty() {
        let why = "Every supply has a pin, a hole or a pad wide enough for the tip of a meter. Test points of their own pay off when many \
                   boards are tested by a machine.";
        out.push(Remark::new("test-points", Area::Test, Verdict::NotHere, "The board has no test points", why).counts(
            "a tip needs a pad of",
            TIP,
            "mm",
        ));
    }
}

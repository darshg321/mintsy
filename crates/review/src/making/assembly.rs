//! Putting the parts on: which service of the maker can do it, marks for its machines, vias that drink the solder.
use super::{Check, parts, round, whole};
use crate::maker::{Assembly, Cost, Special, Standing};
use crate::pieces::What;
use crate::{Area, Basis, Board, Place, Remark, Sure, Verdict};
use kicad::layout::{Pad, Shape};
use std::collections::BTreeMap;

/// Thickness of a usual stencil in millimetres.
const STENCIL: f64 = 0.12;

/// What the parts ask of whoever solders them. Each with the part that asks most.
struct Needs {
    smallest: Option<(usize, usize)>,
    pin_pitch: Option<(f64, usize)>,
    ball_pitch: Option<(f64, usize)>,
    /// Parts without holes, front and back.
    sides: [usize; 2],
}

pub fn look(check: &mut Check) {
    if check.board.fitted().next().is_none() {
        return;
    }
    let needs = needs(check.board);
    services(check, &needs);
    fiducials(check, &needs);
    vias_in_pads(check);
    parts::look(check);
}

/// Least distance between the middles of two soldered pads of a part.
fn pitch(pads: &[Pad]) -> Option<f64> {
    let soldered: Vec<&Pad> = pads.iter().filter(|pad| pad.is_smd && pad.layers != 0 && !pad.number.is_empty()).collect();
    if soldered.len() < 4 {
        return None;
    }
    let mut least = f64::INFINITY;
    for (index, one) in soldered.iter().enumerate() {
        for other in soldered[index + 1..].iter().filter(|other| other.number != one.number) {
            least = least.min(one.at.distance(other.at));
        }
    }
    least.is_finite().then(|| round(least))
}

fn needs(board: &Board) -> Needs {
    let mut needs = Needs { smallest: None, pin_pitch: None, ball_pitch: None, sides: [0; 2] };
    for (index, part) in board.fitted() {
        if part.is_smd {
            needs.sides[usize::from(part.back)] += 1;
        }
        if let Some(size) = parts::chip(part).filter(|size| needs.smallest.is_none_or(|(least, _)| *size < least)) {
            needs.smallest = Some((size, index));
        }
        let Some(pitch) = pitch(board.layout.pads_of(index)) else { continue };
        let kind = if parts::is_ball_grid(board, index) { &mut needs.ball_pitch } else { &mut needs.pin_pitch };
        if kind.is_none_or(|(least, _)| pitch < least) {
            *kind = Some((pitch, index));
        }
    }
    needs
}

/// Why a service cannot do this board; empty if it can.
fn obstacles(board: &Board, service: &Assembly, needs: &Needs) -> Vec<String> {
    let name = |index: usize| board.part_name(&board.layout.parts[index]);
    let mut why = Vec::new();
    let layers = board.layers();
    if !(service.layers[0]..=service.layers[1]).contains(&layers) {
        why.push(format!("{layers} layers"));
    }
    if service.sides < 2 && needs.sides[0] > 0 && needs.sides[1] > 0 {
        why.push(format!("parts on both sides ({} and {})", needs.sides[0], needs.sides[1]));
    }
    let thickness = board.thickness();
    if service.thickness.is_some_and(|[least, most]| thickness < least || thickness > most) {
        why.push(format!("{thickness} mm thick"));
    }
    if let Some([short, long]) = board.sides() {
        // services that add rails take small boards as a panel
        let least = service.board_least[0];
        if short < least && !service.needs_rails {
            why.push(format!("only {short:.1} mm wide, at least {least} mm are needed"));
        }
        let [a, b] = service.board_most;
        if short > a.min(b) || long > a.max(b) {
            why.push(format!("{short:.0} by {long:.0} mm large"));
        }
    }
    let least_chip = parts::CHIPS.iter().position(|size| *size == service.smallest_chip).unwrap_or(0);
    if let Some((size, part)) = needs.smallest.filter(|(size, _)| *size < least_chip) {
        why.push(format!("chips of size {} ({})", parts::CHIPS[size], name(part)));
    }
    if let Some((pitch, part)) = needs.pin_pitch.filter(|(pitch, _)| *pitch < service.pin_pitch - 0.005) {
        why.push(format!("pins {pitch} mm apart ({})", name(part)));
    }
    if let Some((pitch, part)) = needs.ball_pitch.filter(|(pitch, _)| *pitch < service.bga_pitch - 0.005) {
        why.push(format!("balls {pitch} mm apart ({})", name(part)));
    }
    if !service.castellated && !super::holes::half(board).is_empty() {
        why.push("half holes at the edge".into());
    }
    if !service.blind_vias && board.has_blind_vias() {
        why.push("a stackup with blind vias".into());
    }
    why
}

fn services(check: &mut Check, needs: &Needs) {
    let maker = &check.maker.name;
    let services = check.maker.assembly.iter();
    let tried: Vec<(&Assembly, Vec<String>)> =
        services.map(|service| (service, obstacles(check.board, service, needs))).collect();
    let Some((first, _)) = tried.first() else { return };
    let failed = tried.iter().take_while(|(_, why)| !why.is_empty());
    let failed: Vec<String> =
        failed.map(|(service, why)| format!("{} does not take it: {}", service.name, why.join(", "))).collect();
    let (standing, verdict, title, why) = match tried.iter().position(|(_, why)| why.is_empty()) {
        Some(0) => (
            Standing::Fine,
            Verdict::Fine,
            format!("{} can solder it", first.name),
            format!("The parts, their sizes and the board are within what {maker} states for its first service."),
        ),
        Some(index) => (
            Standing::Extra,
            Verdict::Minor,
            format!("It needs {}, which costs more", tried[index].0.name),
            format!("{}. {}", failed.join(". "), tried[index].0.note),
        ),
        None => (
            Standing::Refused,
            Verdict::Worth,
            format!("{maker} does not solder this board as it is"),
            format!("{}. It can still be made, and soldered elsewhere or by hand.", failed.join(". ")),
        ),
    };
    let worst = [needs.smallest.map(|own| own.1), needs.pin_pitch.map(|own| own.1), needs.ball_pitch.map(|own| own.1)];
    let mut places: Vec<Place> = worst.into_iter().flatten().map(|index| parts::place(check.board, index)).collect();
    places.dedup();
    let source = check.maker.source(&first.page);
    let mut remark = Remark::new("assembly-service", Area::Assembly, verdict, title, why.trim()).source(source).places(places);
    remark.standing = Some(standing);
    check.out.push(remark);
}

/// Below this pitch a machine wants marks near the part.
const FINE: f64 = 0.5;

/// Marks by which the machine finds the board. They matter for fine pins only.
fn fiducials(check: &mut Check, needs: &Needs) {
    let board = check.board;
    let used: Vec<usize> = (0..2).filter(|side| needs.sides[*side] > 0).collect();
    if used.is_empty() {
        return;
    }
    let mut marks = [0; 2];
    for pad in board.layout.pads.iter().filter(|pad| pad.hole.is_none() && pad.layers != 0) {
        if pad.is_fiducial || board.layout.part_of(pad).footprint.to_lowercase().contains("fiducial") {
            marks[usize::from(!pad.is_on(0))] += 1;
        }
    }
    let finest = [needs.pin_pitch, needs.ball_pitch].into_iter().flatten().map(|own| own.0).fold(f64::INFINITY, f64::min);
    let adds_marks = check.maker.assembly.iter().any(|service| service.needs_rails);
    let maker = &check.maker.name;
    let missing = used.iter().any(|side| marks[*side] < 2);
    let (verdict, title, why) = if !missing {
        (Verdict::Fine, "Marks for the machines are there", "Each side with parts has two or more.".to_owned())
    } else if finest > FINE {
        let why = if finest.is_finite() {
            format!("The finest pins are {finest} mm apart; pads and holes are enough to aim at.")
        } else {
            "No part has pins fine enough to need them.".to_owned()
        };
        (Verdict::NotHere, "Marks for the machines (fiducials) are missing", why)
    } else if adds_marks {
        let why = format!(
            "The finest pins are {finest} mm apart. {maker} puts marks on the rails it adds, which is enough for a single \
             board; on a panel they are far from the part."
        );
        (Verdict::Minor, "The board has no marks of its own for the machines", why)
    } else {
        let why = format!("The finest pins are {finest} mm apart, and the machine has nothing on this board to aim at.");
        (Verdict::Worth, "Marks for the machines are missing", why)
    };
    let source = check.maker.fiducial.as_ref();
    let source = source.map_or_else(String::new, |own| format!("{}: \"{}\"", check.maker.source(&own.page), own.quote));
    let mut remark = Remark::new("fiducials", Area::Assembly, verdict, title, why).source(source);
    if finest.is_finite() {
        remark = remark.found("finest pitch", finest, "mm").counts("marks matter from here down", FINE, "mm");
    }
    if matches!(verdict, Verdict::Worth | Verdict::Minor) {
        remark = remark.improve("Put three round pads of 1 mm with a mask opening of 2 mm near the corners.");
    }
    check.out.push(remark);
}

/// Open holes in pads drink the solder. How much they can take, against how much is printed, decides.
fn vias_in_pads(check: &mut Check) {
    /// A joint that misses more than this share of its solder can be seen to lack it.
    const LACK: f64 = 0.33;
    let board = check.board;
    let mut places = drinking(board);
    let Some(worst) = places.first().and_then(|place| place.value) else { return };
    let short = places.iter().filter(|place| place.value.is_some_and(|share| share > LACK)).count();
    let cost = check.maker.process(Special::ViaInPad, &check.case(0)).map(|process| process.cost);
    if short > 0 && cost == Some(Cost::None) {
        let title = format!("{} soldered pads have vias in them", places.len());
        whole::work(check, Special::ViaInPad, "via-in-pad", &title, places);
        return;
    }
    let (verdict, title, why) = if short > 0 {
        places.truncate(short);
        let why = "The holes can take more than a third of the solder printed on the pad, and the joint is left with too little.";
        (Verdict::Worth, format!("{short} soldered pads have open vias in them"), why)
    } else {
        (Verdict::NotHere, "Vias in soldered pads".to_owned(), "The holes are small against the solder on these pads.")
    };
    let mut remark = Remark::new("via-in-pad", Area::Assembly, verdict, title, why)
        .found("volume of the holes over the solder on the pad", worst, "")
        .counts("more than this is missed in the joint", LACK, "")
        .sure(Sure::Likely, Basis::Computed)
        .source("volumes from drill, board thickness and a stencil of 0.12 mm; half of the paste is metal")
        .places(places);
    if short > 0 {
        remark = remark.improve("Move the vias beside the pads, or order them filled and capped.");
    }
    check.out.push(remark);
}

/// Pads with open vias in them, with the share of their solder that the holes can take, worst first.
fn drinking(board: &Board) -> Vec<Place> {
    let mut volumes: BTreeMap<usize, f64> = BTreeMap::new();
    for via in board.vias().iter().filter(|via| !(via.filled && via.capped)) {
        let hole = Shape::stroke(vec![via.at], via.drill / 2.0);
        for side in [0, 1] {
            let layer = board.side_layer(side);
            if via.from != layer && via.to != layer {
                continue;
            }
            for piece in board.pieces.near(layer, &hole.bounds, 0.0).map(|index| &board.pieces.all[index]) {
                let What::Pad(index) = piece.what else { continue };
                let pad = &board.layout.pads[index];
                let is_soldered = pad.is_smd && pad.paste[side] && board.layout.part_of(pad).is_fitted;
                if is_soldered && piece.shape.covers(via.at) {
                    let area = std::f64::consts::PI / 4.0 * via.drill * via.drill;
                    *volumes.entry(index).or_default() += area * board.thickness();
                }
            }
        }
    }
    let share = |(index, volume): (&usize, &f64)| {
        let pad = &board.layout.pads[*index];
        let area: f64 = pad.shapes.iter().map(Shape::area).fold(0.0, f64::max);
        Place {
            layer: board.layer_name(if pad.is_on(0) { 0 } else { board.side_layer(1) }),
            parts: vec![board.pad_name(pad)],
            nets: board.net(pad.net).into_iter().collect(),
            // half of the paste is flux, which leaves
            value: Some(round(volume / (area * STENCIL * 0.5))),
            ..Place::at(pad.at)
        }
    };
    let mut places: Vec<Place> = volumes.iter().map(share).collect();
    places.sort_by(|a, b| b.value.unwrap_or(0.0).total_cmp(&a.value.unwrap_or(0.0)));
    places
}

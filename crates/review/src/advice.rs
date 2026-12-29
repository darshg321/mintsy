//! Common advice that the physics of the copper decides: distance of capacitors, beads, vias everywhere, what lies below crystals and
//! coils, equal lengths on buses.
use crate::circuit::{Class, Role, plain};
use crate::numbers::Numbers;
use crate::pieces::What;
use crate::signals::is_clock;
use crate::{Area, Basis, Place, Remark, Sure, Verdict};
use kicad::layout::{Bounds, NetId, Pad, Point, Shape};
use std::collections::BTreeMap;

pub fn supplies(numbers: &Numbers, out: &mut Vec<Remark>) {
    distance_of_capacitors(numbers, out);
    beads(numbers, out);
}

pub fn signals(numbers: &Numbers, out: &mut Vec<Remark>) {
    buses(numbers, out);
}

pub fn radiation(numbers: &Numbers, out: &mut Vec<Remark>) {
    stitching(numbers, out);
    below(numbers, out);
}

/// "A capacitor must stand as close as possible to every supply pin."
fn distance_of_capacitors(numbers: &Numbers, out: &mut Vec<Remark>) {
    /// Nearer than this nobody complains.
    const NEAR: f64 = 3.0;
    const LONELY: f64 = 25.0;
    let board = numbers.board;
    // whether distance matters has been answered by the dip: if chips keep their supply, it does not
    let keeps = out.iter().any(|remark| remark.rule == "supply-dip" && remark.verdict == Verdict::Fine);
    // the distance to the nearest, whether the current is known, and the pin
    let mut far: Vec<(f64, bool, Place)> = Vec::new();
    let mut none: Vec<Place> = Vec::new();
    // all of them at the input of a regulator, which gets by with the capacitors of what feeds it, if that is near
    let mut are_inputs = true;
    for (id, net) in board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role == Role::Supply) {
        let at = |pad: &usize| board.layout.pads[*pad].at;
        let capacitors: Vec<Point> = net.pads.iter().filter(|pad| numbers.class(**pad) == Class::Capacitor).map(at).collect();
        let demand = numbers.demand(id);
        let source = numbers.source(id).map(|source| board.layout.pads[source].part);
        let chips = demand.unknown.iter().chain(&demand.through).filter(|part| Some(**part) != source);
        let chips = chips.filter(|part| matches!(board.circuit.classes[**part], Class::Chip | Class::Processor));
        let unknown = chips.flat_map(|part| numbers.supply_pads(*part, id).into_iter().take(1));
        let pads: Vec<usize> = demand.loads.iter().map(|(pad, _)| *pad).chain(unknown).collect();
        // a module has its own
        let is_bare = |pad: &usize| {
            let part = board.layout.part_of(&board.layout.pads[*pad]);
            let known = board.circuit.known.get(&part.reference);
            let is_board = known.is_some_and(|known| known.category == "modules" || known.about.to_uppercase().contains("BOARD"));
            board.layout.pads[*pad].pin_type == "power_in" && !is_board
        };
        if capacitors.is_empty()
            && let Some(first) = pads.iter().find(|pad| is_bare(pad))
        {
            let mut parts: Vec<String> = pads
                .iter()
                .filter(|pad| is_bare(pad))
                .map(|pad| board.part_name(board.layout.part_of(&board.layout.pads[*pad])))
                .collect();
            parts.dedup();
            are_inputs &= pads.iter().all(|pad| {
                let part = board.layout.pads[*pad].part;
                let known = board.circuit.known.get(&board.layout.parts[part].reference);
                demand.through.contains(&part) || known.is_some_and(|known| known.category == "regulators")
            });
            none.push(Place { parts, nets: vec![board.layout.nets[id].clone()], ..Place::at(board.layout.pads[*first].at) });
        }
        for pad in pads {
            let own = &board.layout.pads[pad];
            let nearest = capacitors.iter().map(|other| other.distance(own.at)).fold(f64::INFINITY, f64::min);
            if nearest.is_finite() && nearest > NEAR {
                let place = Place {
                    parts: vec![board.pad_name(own)],
                    nets: vec![board.layout.nets[id].clone()],
                    value: Some((nearest * 10.0).round() / 10.0),
                    ..Place::at(own.at)
                };
                far.push((nearest, !demand.is_open() && numbers.is_held(id), place));
            }
        }
    }
    if !none.is_empty() {
        let title = format!("Supplies of chips without any capacitor: {}", none.len());
        let (verdict, why) = if are_inputs {
            let why = "Only regulators take from them. Their datasheets ask for a capacitor at the input, or the output can swing; a source close \
                       by with one of its own can do.";
            (Verdict::Minor, why)
        } else {
            let why = "Between the pins of a chip and its regulator lie some hundred nanohenries: without a capacitor on the board its supply \
                       breaks down with every jump of its current. Every datasheet asks for at least one.";
            (Verdict::Worth, why)
        };
        out.push(
            Remark::new("capacitor-none", Area::Supplies, verdict, title, why)
                .improve("Put at least 100 nF beside each chip, and 1 to 10 uF for the supply.")
                .sure(Sure::Certain, Basis::Drawing)
                .source("H. Ott, Electromagnetic Compatibility Engineering, 11.4; datasheets of the chips")
                .places(none),
        );
    }
    far.sort_by(|a, b| b.0.total_cmp(&a.0));
    // over this distance it is no longer the capacitor of this pin
    let lonely = far.iter().filter(|(mm, ..)| *mm > LONELY).count();
    if lonely > 0 {
        let why = "A chip draws its current from what is near, and a regulator needs a capacitor at its input to stay stable, whatever flows.";
        let title = format!("Supply pins without any capacitor near: {lonely}");
        out.push(
            Remark::new("capacitor-missing", Area::Supplies, Verdict::Minor, title, why)
                .found("to the nearest capacitor, the worst pin", far[0].0, "mm")
                .counts("no longer near from", LONELY, "mm")
                .improve("Put a capacitor of 1 uF or what the datasheet of the chip asks for beside it.")
                .sure(Sure::Likely, Basis::Drawing)
                .source("datasheets of regulators such as AMS1117 and MCP1700: input capacitor near the pin")
                .places(far.drain(..lonely).map(|(.., place)| place).collect()),
        );
    }
    // nothing good about pins whose current nobody knows
    far.retain(|(_, is_known, _)| *is_known && keeps);
    let Some((worst, ..)) = far.first() else { return };
    let why = format!(
        "The farthest has its nearest capacitor {worst:.1} mm away. Between areas of supply and ground a centimetre adds less inductance \
         than the capacitor and its own vias have, and the supplies were found to stay within their limits."
    );
    let title = format!("Supply pins without a capacitor right beside them: {}", far.len());
    out.push(
        Remark::new("capacitor-distance", Area::Supplies, Verdict::NotHere, title, why)
            .found("to the nearest capacitor, the worst pin", *worst, "mm")
            .counts("near enough for everybody", NEAR, "mm")
            .sure(Sure::Rough, Basis::Computed)
            .source("the dip of the supplies; Hubing et al., Power Bus Decoupling on Multilayer Printed Circuit Boards, IEEE Trans. EMC 1995")
            .places(far.into_iter().map(|(.., place)| place).collect()),
    );
}

/// A bead with a capacitor behind it is a filter that can swing.
fn beads(numbers: &Numbers, out: &mut Vec<Remark>) {
    /// Direct resistance of a usual small bead, in ohms.
    const OHMS: f64 = 0.2;
    /// Noise at the worst frequency becomes this many times larger.
    const SWINGS: f64 = 2.0;
    let board = numbers.board;
    let mut found: Vec<(f64, f64, Place)> = Vec::new();
    let mut is_bare = false;
    for (index, part) in board.fitted().filter(|(index, _)| board.circuit.classes[*index] == Class::Ferrite) {
        // "600R@100MHz": the first number that can be one is taken as ohms at 100 MHz
        let digits = part.value.split(|c: char| !c.is_ascii_digit()).filter_map(|word| word.parse::<f64>().ok());
        let ohms = digits.filter(|ohms| (10.0..=2500.0).contains(ohms)).find(|ohms| (ohms - 100.0).abs() > 0.5).unwrap_or(600.0);
        let henry = ohms / (std::f64::consts::TAU * 100e6);
        let farads = |net: NetId| -> f64 {
            let pads = board.circuit.nets[net].pads.iter().filter(|pad| numbers.class(**pad) == Class::Capacitor);
            pads.filter_map(|pad| board.circuit.value(board.layout.part_of(&board.layout.pads[*pad]), "farads")).sum()
        };
        // the quiet side is the one with less capacitance
        let nets = board.layout.pads_of(index).iter().filter_map(|pad| pad.net);
        let sides: Vec<f64> = nets.map(farads).collect();
        // without a capacitor behind it a bead filters nothing: no good word about the others then either
        is_bare |= sides.contains(&0.0)
            && board.layout.pads_of(index).iter().any(|pad| board.circuit.role(pad.net) == Some(Role::Supply));
        let Some(behind) = sides.into_iter().filter(|farads| *farads > 0.0).reduce(f64::min) else { continue };
        let quality = (henry / behind).sqrt() / OHMS;
        let hertz = 1.0 / (std::f64::consts::TAU * (henry * behind).sqrt());
        found.push((quality, hertz, crate::making::place(board, index)));
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let Some((quality, hertz, _)) = found.first() else { return };
    let matters = *quality > SWINGS;
    if is_bare && !matters {
        return;
    }
    let why = if matters {
        format!(
            "With the capacitor behind it the worst one swings at {:.0} kHz and makes noise there {quality:.1} times larger instead of \
             smaller. A bead only helps far above that.",
            hertz / 1e3
        )
    } else {
        "The capacitors behind them are large enough that none of them swings.".to_owned()
    };
    let verdict = if matters { Verdict::Minor } else { Verdict::Fine };
    let count = if matters { found.iter().filter(|(quality, ..)| *quality > SWINGS).count() } else { 1 };
    let mut remark =
        Remark::new("ferrite-beads", Area::Supplies, verdict, format!("Ferrite beads in the supplies: {}", found.len()), why)
            .found("noise at the worst frequency grows by", *quality, "")
            .counts("matters from", SWINGS, "")
            .sure(Sure::Rough, Basis::Computed)
            .source(
                "Analog Devices AN-1368, Ferrite Bead Demystified; a bead of 0.2 ohm, its inductance from its ohms at 100 MHz",
            )
            .places(found.into_iter().take(count).map(|(.., place)| place).collect());
    if matters {
        remark = remark.improve("Put a larger capacitor behind the bead (10 uF and more), or a resistor of an ohm in its place.");
    }
    out.push(remark);
}

/// "Lines of a bus must be equally long."
fn buses(numbers: &Numbers, out: &mut Vec<Remark>) {
    /// What a bus without its own strobe can lose: a tenth of a cycle of 100 MHz.
    const ROOM: f64 = 1e-9;
    let board = numbers.board;
    let mut buses: BTreeMap<String, Vec<(f64, NetId)>> = BTreeMap::new();
    for (id, name) in board.layout.nets.iter().enumerate().filter(|(id, _)| board.circuit.nets[*id].role == Role::Signal) {
        let short = plain(name);
        let stem = short.trim_end_matches(|c: char| c.is_ascii_digit());
        let is_bus =
            stem.len() < short.len() && !stem.is_empty() && !short.starts_with("Net-") && !short.starts_with("unconnected");
        // only lines from chip to chip have to arrive together
        let is_chip = |pad: &&usize| matches!(numbers.class(**pad), Class::Chip | Class::Processor);
        if !is_bus || board.circuit.nets[id].pads.iter().filter(is_chip).count() < 2 {
            continue;
        }
        let length: f64 = board.circuit.nets[id].tracks.iter().map(|track| board.layout.tracks[*track].length()).sum();
        buses.entry(stem.to_owned()).or_default().push((length, id));
    }
    let mut found: Vec<(f64, String, NetId)> = Vec::new();
    for (stem, mut lines) in buses.into_iter().filter(|(_, lines)| lines.len() >= 4) {
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (shortest, longest) = (lines[0], lines[lines.len() - 1]);
        found.push((longest.0 - shortest.0, stem, longest.1));
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let Some((mm, stem, longest)) = found.first().filter(|(mm, ..)| *mm > 3.0) else { return };
    // 6.5 ps for each millimetre in FR-4, between the outside (5.8) and the inside (7.1)
    let late = mm * 6.5e-12;
    let matters = late > ROOM;
    let why = format!(
        "The lines {stem}0 and on differ by {mm:.0} mm, so the last one comes {} after the first. A bus that is read a good part of a cycle \
         after it changes does not notice{}.",
        physics::readable(late, physics::Unit::Second),
        if matters { " only below some tens of megahertz" } else { "" }
    );
    let verdict = if matters { Verdict::Minor } else { Verdict::NotHere };
    let at = board.circuit.nets[*longest].pads.first().map_or(Point::default(), |pad| board.layout.pads[*pad].at);
    out.push(
        Remark::new(
            "bus-length",
            Area::Signals,
            verdict,
            format!("Buses whose lines are not equally long: {}", found.len()),
            why,
        )
        .found("the last line after the first", late * 1e12, "ps")
        .counts("a bus of 100 MHz has room for", ROOM * 1e12, "ps")
        .sure(Sure::Likely, Basis::Computed)
        .source("Johnson and Graham, High-Speed Digital Design, 1.3: delay in FR-4")
        .places(vec![Place { nets: vec![board.layout.nets[*longest].clone()], ..Place::at(at) }]),
    );
}

/// "Ground vias every few millimetres, all over the board."
fn stitching(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    let Some(ground) = numbers.ground else { return };
    let Some((away, at)) = farthest_from_a_via(numbers, ground) else { return };
    // knee frequency of the edges, and a tenth of its wave in the board
    let hertz = 0.35 / crate::folklore::FAST_EDGE;
    let wanted = 299.8e9 / hertz / 4.4_f64.sqrt() / 10.0;
    let megahertz = hertz / 1e6;
    let matters = away > wanted;
    let (verdict, why) = if matters {
        let why = format!(
            "At {megahertz:.0} MHz, as far as fast edges reach, two areas of ground that are joined only {away:.0} mm away swing against each \
             other and radiate at the edge."
        );
        (Verdict::Minor, why)
    } else {
        let why = format!(
            "No place with ground on two layers is farther than {away:.0} mm from one, and up to {megahertz:.0} MHz, as far as fast edges \
             reach, more of them change nothing. Where a fast line changes its layer a ground via beside it does."
        );
        (Verdict::NotHere, why)
    };
    let mut remark = Remark::new("ground-vias", Area::Radiation, verdict, "Ground vias all over the board (stitching)", why)
        .found("farthest place from a ground via", away, "mm")
        .counts("a tenth of the wave", wanted, "mm")
        .sure(Sure::Likely, Basis::Computed)
        .source("H. Ott, Electromagnetic Compatibility Engineering, 16.4; edges of 0.5 ns")
        .places(vec![Place { nets: vec![board.layout.nets[ground].clone()], ..Place::at(at) }]);
    if matters {
        remark = remark.improve("Join the ground areas there with a few vias, first of all along the edge.");
    }
    out.push(remark);
}

/// The place with ground on two layers that is farthest from anything that joins them.
fn farthest_from_a_via(numbers: &Numbers, ground: NetId) -> Option<(f64, Point)> {
    /// Distance of the points that are tried.
    const STEP: f64 = 2.0;
    let board = numbers.board;
    let bounds = board.layout.bounds()?;
    let own = &board.circuit.nets[ground];
    let vias = own.vias.iter().map(|via| board.layout.vias[*via].at);
    let pads = own.pads.iter().map(|pad| &board.layout.pads[*pad]);
    let holes = pads.filter(|pad| pad.hole.is_some_and(|hole| hole.plated)).map(|pad| pad.at);
    let joints: Vec<Point> = vias.chain(holes).collect();
    let zones = board.layout.zones.iter().filter(|zone| zone.net == Some(ground));
    let areas: Vec<&(usize, Shape)> = zones.flat_map(|zone| &zone.filled).collect();
    let layers =
        |p: Point| (0..board.layers()).filter(|layer| areas.iter().any(|(own, area)| own == layer && area.covers(p))).count();
    let steps = |from: f64, to: f64| ((to - from) / STEP).max(0.0) as usize;
    let mut worst: Option<(f64, Point)> = None;
    for column in 0..=steps(bounds.min.x, bounds.max.x) {
        for row in 0..=steps(bounds.min.y, bounds.max.y) {
            let p = Point::new(bounds.min.x + column as f64 * STEP, bounds.min.y + row as f64 * STEP);
            let nearest = joints.iter().map(|joint| joint.distance(p)).fold(f64::INFINITY, f64::min);
            if nearest.is_finite() && worst.is_none_or(|(most, _)| nearest > most) && layers(p) > 1 {
                worst = Some((nearest, p));
            }
        }
    }
    worst
}

/// "Nothing may run below crystals and coils."
fn below(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    let (mut harmful, mut harmless): (Vec<Place>, Vec<Place>) = (Vec::new(), Vec::new());
    for (index, _) in
        board.fitted().filter(|(index, _)| matches!(board.circuit.classes[*index], Class::Crystal | Class::Inductor))
    {
        let pads = board.layout.pads_of(index);
        let Some(bounds) = pads.iter().filter_map(Pad::bounds).reduce(Bounds::joined) else { continue };
        let is_crystal = board.circuit.classes[index] == Class::Crystal;
        let mut seen: Vec<Option<NetId>> = pads.iter().map(|pad| pad.net).collect();
        let side = board.side_layer(usize::from(board.layout.parts[index].back));
        for layer in 0..board.layers() {
            let is_covered =
                layer != side && numbers.ground.is_some_and(|ground| lies_between(numbers, ground, (side, layer), bounds));
            for piece in board.pieces.near(layer, &bounds, 0.0).map(|at| &board.pieces.all[at]) {
                let is_line = matches!(piece.what, What::Track(_)) && board.circuit.role(piece.net) == Some(Role::Signal);
                let Some(net) = piece.net.filter(|_| is_line && !seen.contains(&piece.net)) else { continue };
                seen.push(piece.net);
                let nets = vec![board.layout.nets[net].clone()];
                let place = Place { nets, layer: board.layer_name(layer), ..crate::making::place(board, index) };
                let is_harmful = is_crystal && !is_covered && is_clock(numbers, net);
                if is_harmful { &mut harmful } else { &mut harmless }.push(place);
            }
        }
    }
    if !harmful.is_empty() {
        let title = format!("Clocks right below crystals: {}", harmful.len());
        let why = "Nothing lies between, so each of their edges reaches the oscillator, whose own voltage is small; its edges then come a \
                   little early or late.";
        out.push(
            Remark::new("below-crystal", Area::Crystals, Verdict::Minor, title, why)
                .improve("Lead the clock round the crystal, or put ground between.")
                .sure(Sure::Likely, Basis::Drawing)
                .source("ST AN2867, Oscillator design guide: layout")
                .places(harmful),
        );
    }
    if !harmless.is_empty() {
        let title = format!("Lines below crystals and coils: {}", harmless.len());
        let why = "They are no clocks, or have ground between. A coil with a closed core keeps its field inside, and what a line that \
                   changes now and then gives to a crystal is far below its own swing.";
        out.push(
            Remark::new("below-parts", Area::Radiation, Verdict::NotHere, title, why)
                .sure(Sure::Likely, Basis::Drawing)
                .source("ST AN2867, Oscillator design guide: only fast lines near a crystal are named")
                .places(harmless),
        );
    }
}

/// Whether ground covers the middle of a place on a layer between two others.
fn lies_between(numbers: &Numbers, ground: NetId, (one, other): (usize, usize), bounds: Bounds) -> bool {
    let middle = bounds.min.middle(bounds.max);
    let between = one.min(other) + 1..one.max(other);
    let zones = numbers.board.layout.zones.iter().filter(|zone| zone.net == Some(ground));
    zones.flat_map(|zone| &zone.filled).any(|(layer, area)| between.contains(layer) && area.covers(middle))
}

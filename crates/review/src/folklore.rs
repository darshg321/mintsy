//! Advice that everybody gives. Each rule here knows the condition under which it matters and looks whether this board meets it.
//! Nothing is said about advice that the board follows anyway, or that has nothing to hold on to here.
use crate::circuit::{Class, Role};
use crate::{Area, Basis, Board, Place, Remark, Sure, Verdict};
use kicad::layout::{NetId, Pad, Point, Shape, Track, ZoneJoint};
use std::collections::BTreeMap;

/// The fastest edge that is taken for a board until a run or the library says better: fast 3.3 V logic, in seconds.
pub const FAST_EDGE: f64 = 0.5e-9;

pub fn look(board: &Board, out: &mut Vec<Remark>) {
    corners(board, out);
    twenty_h(board, out);
    teardrops(board, out);
    thermals(board, out);
    capacitor_values(board, out);
}

/// Where two tracks of a net meet, and the angle between them: 180 is straight on.
fn angles(board: &Board) -> Vec<(usize, Point, f64)> {
    let mut ends: BTreeMap<(usize, i64, i64), Vec<(usize, Point)>> = BTreeMap::new();
    let key = |track: &Track, p: Point| (track.layer, (p.x * 1e3).round() as i64, (p.y * 1e3).round() as i64);
    for (index, track) in board.tracks().iter().enumerate().filter(|(_, track)| track.mid.is_none()) {
        for (here, there) in [(track.start, track.end), (track.end, track.start)] {
            ends.entry(key(track, here)).or_default().push((index, there));
        }
    }
    let mut found = Vec::new();
    for ((layer, x, y), tracks) in ends {
        let [(one, a), (other, b)] = tracks[..] else { continue };
        let at = Point::new(x as f64 / 1e3, y as f64 / 1e3);
        // inside a pad or via a corner is hidden in wider copper
        let spot = Shape::stroke(vec![at], 0.0).bounds;
        let near = board.pieces.near(layer, &spot, 0.0).map(|index| &board.pieces.all[index]);
        let is_hidden = near
            .filter(|piece| matches!(piece.what, crate::pieces::What::Pad(_) | crate::pieces::What::Via(_)))
            .any(|piece| piece.shape.covers(at));
        if is_hidden || board.tracks()[one].net != board.tracks()[other].net || a.distance(at).min(b.distance(at)) < 1e-3 {
            continue;
        }
        let (u, v) = (Point::new(a.x - at.x, a.y - at.y), Point::new(b.x - at.x, b.y - at.y));
        let cosine = (u.x * v.x + u.y * v.y) / (a.distance(at) * b.distance(at));
        found.push((one, at, cosine.clamp(-1.0, 1.0).acos().to_degrees()));
    }
    found
}

fn corners(board: &Board, out: &mut Vec<Remark>) {
    /// Extra capacitance of a square corner for each millimetre of width: 0.012 pF at 8 mil (Johnson).
    const PER_MM: f64 = 0.06e-12;
    /// What a reflection may take of the noise margin before anybody notices.
    const NOTICED: f64 = 0.05;
    let place = |track: usize, at: Point| {
        let track = &board.tracks()[track];
        Place { layer: board.layer_name(track.layer), nets: board.net(track.net).into_iter().collect(), ..Place::at(at) }
    };
    let angles = angles(board);
    let square: Vec<&(usize, Point, f64)> = angles.iter().filter(|(.., angle)| (80.0..=95.0).contains(angle)).collect();
    if !square.is_empty() {
        // of all corners of one net together, as if they stood in one place
        let mut widths: BTreeMap<Option<NetId>, f64> = BTreeMap::new();
        for (track, ..) in &square {
            let track = &board.tracks()[*track];
            if board.circuit.role(track.net) == Some(Role::Signal) {
                *widths.entry(track.net).or_default() += track.width;
            }
        }
        let widest = widths.values().copied().fold(0.0, f64::max);
        // Johnson: a small capacitance on a line of 50 ohm reflects C Z / 2 t of an edge
        let share = PER_MM * widest * 50.0 / 2.0 / FAST_EDGE;
        let matters = share > NOTICED;
        let why = if matters {
            format!(
                "The corners of one net together reflect {:.1} % of an edge as fast as {:.1} ns.",
                share * 100.0,
                FAST_EDGE * 1e9
            )
        } else {
            format!(
                "All corners of the net with the most of them reflect {:.2} % of an edge of {:.1} ns, and a corner radiates no more \
                 than a straight piece.",
                share * 100.0,
                FAST_EDGE * 1e9
            )
        };
        let verdict = if matters { Verdict::Minor } else { Verdict::NotHere };
        let mut places: Vec<_> = square.iter().map(|(track, at, _)| (board.tracks()[*track].width, place(*track, *at))).collect();
        places.sort_by(|a, b| b.0.total_cmp(&a.0));
        out.push(
            Remark::new("right-angles", Area::Signals, verdict, format!("Corners of 90 degrees: {}", square.len()), why)
                .found("reflected by the corners of one net", share * 100.0, "%")
                .counts("noticed from", NOTICED * 100.0, "%")
                .sure(Sure::Likely, Basis::Computed)
                .source("H. Johnson, Who's Afraid of the Big Bad Bend?, EDN 2000; LearnEMC (T. Hubing), EMC Design Myths")
                .places(places.into_iter().map(|(_, place)| place).collect()),
        );
    }
    let mut acute: Vec<&(usize, Point, f64)> = angles.iter().filter(|(.., angle)| *angle < 80.0).collect();
    if !acute.is_empty() {
        acute.sort_by(|a, b| a.2.total_cmp(&b.2));
        let places = acute.iter().map(|(track, at, angle)| Place { value: Some(angle.round()), ..place(*track, *at) }).collect();
        let why = "The etchant that was said to stay in sharp corners is sprayed and rinsed off today; no maker read for this \
                   review sets a smallest angle. A gap that is too narrow shows up under the gaps.";
        out.push(
            Remark::new(
                "acid-traps",
                Area::Making,
                Verdict::NotHere,
                format!("Sharp corners (\"acid traps\"): {}", acute.len()),
                why,
            )
            .found("sharpest angle", acute[0].2.round(), "degrees")
            .source("LearnEMC (T. Hubing), EMC Design Myths; the capability pages of the makers")
            .places(places),
        );
    }
}

/// "The supply plane must end 20 times the layer distance before the ground plane."
fn twenty_h(board: &Board, out: &mut Vec<Remark>) {
    let edges: Vec<Shape> = board.layout.outline.iter().take(1).map(|line| Shape::stroke(line.clone(), 0.0)).collect();
    let Some(edge) = edges.first() else { return };
    let inner = 1..board.layers().saturating_sub(1);
    let mut nearest: Option<(f64, Place)> = None;
    for zone in board.layout.zones.iter().filter(|zone| board.circuit.role(zone.net) == Some(Role::Supply)) {
        for (layer, area) in zone.filled.iter().filter(|(layer, area)| inner.contains(layer) && area.area() > 100.0) {
            let place =
                |at| Place { layer: board.layer_name(*layer), nets: board.net(zone.net).into_iter().collect(), ..Place::at(at) };
            if let Some((gap, at)) = area.gap(edge, nearest.as_ref().map_or(4.0, |(gap, _)| *gap)) {
                nearest = Some((gap, place(at)));
            }
        }
    }
    let Some((gap, place)) = nearest else { return };
    let why = "Drawing the supply plane back does not lower what a pair of planes radiates, it only moves the resonance. \
               Vias between ground areas near the edge do more.";
    out.push(
        Remark::new("20h", Area::Radiation, Verdict::NotHere, "The supply plane reaches as far as the ground (20H rule)", why)
            .found("supply plane to the edge", gap, "mm")
            .source("Shim and Hubing, 20-H rule modeling and measurements, IEEE EMC 2001; LearnEMC, EMC Design Myths")
            .places(vec![place]),
    );
}

/// Teardrops hold a track to its ring when the drill wanders.
fn teardrops(board: &Board, out: &mut Vec<Remark>) {
    /// Holes sit where they should within this, says each maker read so far.
    const WANDER: f64 = 0.075;
    /// Copper that has to stay for the track to hold.
    const HOLD: f64 = 0.025;
    if board.vias().is_empty() || board.layout.zones.iter().any(|zone| zone.is_teardrop) {
        return;
    }
    let ringed = board.vias().iter().filter(|via| via.drill > 0.0);
    let Some(worst) = ringed.min_by(|a, b| a.ring().total_cmp(&b.ring())) else { return };
    let ring = worst.ring();
    let is_thin = ring - WANDER < HOLD;
    let (verdict, why) = if is_thin {
        (Verdict::Minor, "If the drill wanders as far as makers allow, it reaches the place where the track meets the ring.")
    } else {
        (Verdict::NotHere, "Even if the drill wanders as far as makers allow, enough of the ring stays where the track meets it.")
    };
    let mut remark = Remark::new("teardrops", Area::Making, verdict, "No teardrops at vias and pads", why)
        .found("narrowest ring of a via", (ring * 1000.0).round() / 1000.0, "mm")
        .counts("the drill may wander, and some copper must hold", WANDER + HOLD, "mm")
        .source("hole position tolerance of JLCPCB and PCBWay: ±0.075 mm");
    if is_thin {
        remark = remark.improve("Let KiCad add teardrops (Edit > Add Teardrops), or use larger vias.");
        remark = remark.places(vec![Place { nets: board.net(worst.net).into_iter().collect(), ..Place::at(worst.at) }]);
    }
    out.push(remark);
}

/// Pads that sit in a copper area without spokes.
fn thermals(board: &Board, out: &mut Vec<Remark>) {
    let (mut drilled, mut small, mut other) = (Vec::new(), Vec::new(), 0);
    for (index, part) in board.fitted() {
        let chip = crate::making::chip(part);
        for pad in board.layout.pads_of(index).iter().filter(|pad| pad.net.is_some() && pad.layers != 0) {
            let layers = solid_layers(board, pad);
            if layers == 0 {
                continue;
            }
            let place = Place {
                layer: board.side_name(usize::from(part.back)).into(),
                parts: vec![board.pad_name(pad)],
                nets: board.net(pad.net).into_iter().collect(),
                value: Some(f64::from(layers)),
                ..Place::at(pad.at)
            };
            if pad.hole.is_some_and(|hole| hole.plated) && !pad.is_smd {
                drilled.push(place);
            } else if chip.is_some_and(|size| size <= 2) {
                small.push(place);
            } else {
                other += 1;
            }
        }
    }
    if !drilled.is_empty() {
        let why = "Every layer of copper takes the heat of the iron away: with two and more of them these pins are hard to solder and \
                   harder to remove by hand. A wave or an oven does not mind.";
        drilled.sort_by(|a, b| b.value.unwrap_or(0.0).total_cmp(&a.value.unwrap_or(0.0)));
        let most = drilled[0].value.unwrap_or(1.0);
        let verdict = if most >= 2.0 { Verdict::Minor } else { Verdict::NotHere };
        let mut remark =
            Remark::new("pins-in-copper", Area::Test, verdict, format!("Pins in solid copper: {}", drilled.len()), why)
                .found("layers of solid copper at the worst pin", most, "")
                .counts("hard by hand from", 2.0, "")
                .source("IPC-2221, 9.1.3 (thermal relief in conductor planes)")
                .places(drilled);
        if verdict == Verdict::Minor {
            remark = remark.improve("Join them with spokes, unless they carry more than a few amperes.");
        }
        out.push(remark);
    }
    if small.len() + other > 0 {
        // the paste on both pads must melt together, or the chip stands up; the lighter the chip, the easier
        let title = format!("Soldered pads without spokes (thermal reliefs): {}", small.len() + other);
        let why = if small.is_empty() {
            "In an oven the whole board is hot, and these parts are heavy enough not to be pulled up by one side.".to_owned()
        } else {
            format!(
                "In an oven the whole board is hot. Only for the {} pads of chips of size 0402 and smaller can a pad that melts later pull \
                 the chip up, and then seldom.",
                small.len()
            )
        };
        let source = "IPC-7093 and Murata, notes on mounting chips (tombstoning)";
        out.push(Remark::new("smd-in-copper", Area::Assembly, Verdict::NotHere, title, why).source(source).places(small));
    }
}

/// On how many layers a zone holds this pad without spokes.
fn solid_layers(board: &Board, pad: &Pad) -> u32 {
    let mut layers = 0;
    for (layer, own) in (0..board.layers()).filter(|layer| pad.is_on(*layer)).map(|layer| (layer, pad)) {
        let is_solid = |joint: ZoneJoint| match own.zone_joint.unwrap_or(joint) {
            ZoneJoint::Solid => true,
            ZoneJoint::ThermalForHoles => own.is_smd,
            _ => false,
        };
        let zones = board.layout.zones.iter().filter(|zone| zone.net == pad.net && !zone.is_teardrop && is_solid(zone.joint));
        let mut areas = zones.flat_map(|zone| zone.filled.iter()).filter(|(on, area)| *on == layer && area.area() > 25.0);
        layers += u32::from(areas.any(|(_, area)| pad.shapes.iter().any(|shape| area.touches(shape, 0.0))));
    }
    layers
}

/// 100 nF, 10 nF and 1 nF side by side in cases of one size.
fn capacitor_values(board: &Board, out: &mut Vec<Remark>) {
    /// As near as this they stand at the same pin.
    const NEAR: f64 = 4.0;
    let mut groups: Vec<(Vec<f64>, Place)> = Vec::new();
    let is_grounded =
        |index: usize| board.layout.pads_of(index).iter().any(|pad| board.circuit.role(pad.net) == Some(Role::Ground));
    // supply pad, value and size of each capacitor between a supply and ground
    let mut capacitors: Vec<(&Pad, f64, usize)> = Vec::new();
    for (index, part) in board.fitted().filter(|(index, _)| board.circuit.classes[*index] == Class::Capacitor) {
        let supply = board.layout.pads_of(index).iter().find(|pad| board.circuit.role(pad.net) == Some(Role::Supply));
        let (Some(pad), Some(farads), Some(size)) = (supply, board.circuit.value(part, "farads"), crate::making::chip(part))
        else {
            continue;
        };
        // larger ones hold the energy for slower changes, that is another matter
        if is_grounded(index) && farads <= 1.1e-7 {
            capacitors.push((pad, farads, size));
        }
    }
    for (index, part) in
        board.fitted().filter(|(index, _)| matches!(board.circuit.classes[*index], Class::Chip | Class::Processor))
    {
        let mut seen: Vec<Option<NetId>> = Vec::new();
        for pin in board.layout.pads_of(index).iter().filter(|pad| board.circuit.role(pad.net) == Some(Role::Supply)) {
            if seen.contains(&pin.net) {
                continue;
            }
            seen.push(pin.net);
            let here = capacitors.iter().filter(|(pad, ..)| pad.net == pin.net && pad.at.distance(pin.at) < NEAR);
            let mut by_size: BTreeMap<usize, Vec<f64>> = BTreeMap::new();
            here.for_each(|(_, farads, size)| by_size.entry(*size).or_default().push(*farads));
            for mut values in by_size.into_values() {
                values.sort_by(|a, b| b.total_cmp(a));
                values.dedup_by(|a, b| (*a - *b).abs() < *b * 0.05);
                if values.len() > 1 {
                    let place = Place {
                        nets: board.net(pin.net).into_iter().collect(),
                        parts: vec![board.part_name(part)],
                        ..Place::at(pin.at)
                    };
                    groups.push((values, place));
                }
            }
        }
    }
    let Some((values, _)) = groups.iter().max_by_key(|(values, _)| values.len()) else { return };
    // 4.7 and 2.2 are no 5 and no 2
    let number = |value: f64| if value < 9.95 { format!("{}", (value * 10.0).round() / 10.0) } else { format!("{value:.0}") };
    let shown = |farads: &f64| if *farads < 1e-9 { number(farads * 1e12) + " pF" } else { number(farads * 1e9) + " nF" };
    let list = values.iter().map(shown).collect::<Vec<_>>().join(" + ");
    // 1 nH: a chip capacitor with short tracks and two vias
    let least = values.last().copied().unwrap_or(1e-9);
    let turns = 1.0 / (std::f64::consts::TAU * (1e-9 * least).sqrt()) / 1e6;
    let why = format!(
        "In cases of one size they have the same inductance, which is all that counts above {turns:.0} MHz; below it the largest \
         does the work alone. Several of the largest value do the same with one line in the parts list."
    );
    let title = format!("Capacitors of several values side by side ({list})");
    out.push(
        Remark::new("capacitor-values", Area::Supplies, Verdict::NotHere, title, why)
            .found("the smallest is an inductance from", turns.round(), "MHz")
            .sure(Sure::Likely, Basis::Computed)
            .source("Bogatin, Smith, Sandler, The Myth of Three Capacitor Values, Signal Integrity Journal 2020; 1 nH for a mounted chip")
            .places(groups.into_iter().map(|(_, place)| place).collect()),
    );
}

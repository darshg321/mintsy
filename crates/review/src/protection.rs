//! What comes in from outside: static discharge at connectors, and voltages that need distance.
use crate::circuit::{Class, Role, distance_for};
use crate::pieces::What;
use crate::{Area, Basis, Board, Place, Remark, Sure, Verdict};
use kicad::layout::{NetId, Part};
use std::collections::BTreeMap;

pub fn look(board: &Board, out: &mut Vec<Remark>) {
    discharge(board, out);
    distances(board, out);
}

/// Sockets that people plug cables into while they carry a charge. Headers inside a housing are not.
fn is_touched(part: &Part) -> bool {
    const SOCKETS: [&str; 14] =
        ["USB", "HDMI", "DVI", "DSUB", "D-SUB", "DISPLAYPORT", "RJ45", "RJ12", "RJ11", "JACK", "AUDIO", "ETHERNET", "BNC", "SMA"];
    let name = format!("{} {}", part.footprint, part.value).to_uppercase();
    SOCKETS.iter().any(|word| name.contains(word))
}

/// The net and those behind small resistors, beads and chokes in series: a discharge goes through them all.
fn reached(board: &Board, from: NetId) -> Vec<NetId> {
    /// Behind a kiloohm a pin gets some volts of it and a few milliamperes, which it stands.
    const LARGE: f64 = 1e3;
    let mut found = vec![from];
    let mut next = 0;
    while next < found.len() {
        for pad in &board.circuit.nets[found[next]].pads {
            let index = board.layout.pads[*pad].part;
            let part = &board.layout.parts[index];
            let is_series = match board.circuit.classes[index] {
                Class::Resistor => part.pads <= 2 && board.circuit.value(part, "ohms").is_none_or(|ohms| ohms < LARGE),
                Class::Ferrite | Class::Inductor => part.pads <= 4,
                _ => false,
            };
            if !is_series || !part.is_fitted {
                continue;
            }
            for other in board.layout.pads_of(index).iter().filter_map(|pad| pad.net) {
                if board.circuit.nets[other].role == Role::Signal && !found.contains(&other) {
                    found.push(other);
                }
            }
        }
        next += 1;
    }
    found
}

fn discharge(board: &Board, out: &mut Vec<Remark>) {
    let mut open: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut guarded = 0;
    for (index, part) in
        board.fitted().filter(|(index, part)| board.circuit.classes[*index] == Class::Connector && is_touched(part))
    {
        for pad in board.layout.pads_of(index) {
            let Some(net) = pad.net.filter(|net| board.circuit.nets[*net].role == Role::Signal) else { continue };
            let reached = reached(board, net);
            let classes = || {
                let pads = reached.iter().flat_map(|net| &board.circuit.nets[*net].pads);
                pads.map(|pad| board.circuit.classes[board.layout.pads[*pad].part])
            };
            if classes().any(|class| class == Class::Protector) {
                guarded += 1;
            } else if classes().any(|class| matches!(class, Class::Chip | Class::Processor)) {
                let names = open.entry(index).or_default();
                let name = board.net(pad.net).unwrap_or_default();
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        let _ = part;
    }
    let count: usize = open.values().map(Vec::len).sum();
    if count > 0 {
        let places = open.into_iter().map(|(index, nets)| Place { nets, ..crate::making::place(board, index) }).collect();
        let title = format!("Lines from sockets to chips without protection against static discharge: {count}");
        let why = "A hand can bring 8 kV to a socket. Pins of chips are made to survive 1 to 2 kV of a weaker kind, while they are \
                   handled. Many boards live without protection; the ones that get plugged often fail here first.";
        let mut remark = Remark::new("static-discharge", Area::Protection, Verdict::Minor, title, why)
            .found("discharge by contact at a socket", 8.0, "kV")
            .counts("usual rating of a pin", 2.0, "kV")
            .improve("Put a diode array for such lines right behind the socket.")
            .sure(Sure::Likely, Basis::Datasheet)
            .source("IEC 61000-4-2, level 4; JEDEC JS-001, class 2")
            .places(places);
        remark.count = count;
        out.push(remark);
    } else if guarded > 0 {
        let why = "Each has an array or diodes against static discharge on its net.";
        out.push(Remark::new("static-discharge", Area::Protection, Verdict::Fine, "The lines from sockets are protected", why));
    }
}

/// Below this voltage no distance is asked for that a maker could not make anyway.
const QUIET: f64 = 30.0;

/// Gaps between nets against the voltage between them.
fn distances(board: &Board, out: &mut Vec<Remark>) {
    let volts: Vec<Option<f64>> =
        board.circuit.nets.iter().map(|net| if net.role == Role::Ground { Some(0.0) } else { net.volts }).collect();
    let highest =
        volts.iter().enumerate().filter_map(|(id, volts)| Some((id, (*volts)?.abs()))).max_by(|a, b| a.1.total_cmp(&b.1));
    let Some((id, highest)) = highest.filter(|(_, volts)| *volts > 0.0) else { return };
    let name = board.layout.nets[id].clone();
    let source = "IPC-2221, table 6-1, columns B4 and A6";
    if highest <= QUIET {
        let asked = distance_for(highest, true);
        let why = format!(
            "The highest is {highest:.1} V ({name}), which asks for {asked} mm between bare pads; the maker's own limits are about that."
        );
        let remark = Remark::new("voltage-gap", Area::Voltage, Verdict::Fine, "The voltages are too low to need distance", why);
        out.push(remark.found("highest voltage", highest, "V").sure(Sure::Likely, Basis::Drawing).source(source));
        return;
    }
    let mut near: Vec<(f64, f64, f64, Place)> = Vec::new();
    for (index, one) in board.pieces.all.iter().enumerate() {
        let Some(own) = one.net.and_then(|net| volts[net]).filter(|volts| volts.abs() > QUIET) else { continue };
        let reach = distance_for(own * 2.0, true);
        for other in board.pieces.near(one.layer, &one.shape.bounds, reach).filter(|other| *other != index) {
            let other = &board.pieces.all[other];
            let Some(theirs) = other.net.and_then(|net| volts[net]).filter(|_| other.net != one.net) else { continue };
            let is_bare = matches!((one.what, other.what), (What::Pad(_), What::Pad(_)));
            let between = (own - theirs).abs();
            let asked = distance_for(between, is_bare);
            if let Some((gap, at)) = one.shape.gap(&other.shape, asked).filter(|(gap, _)| *gap > 0.0) {
                let nets = [one.net, other.net].into_iter().filter_map(|net| board.net(net)).collect();
                near.push((
                    gap,
                    asked,
                    between,
                    Place { nets, layer: board.layer_name(one.layer), value: Some(gap), ..Place::at(at) },
                ));
            }
        }
    }
    near.sort_by(|a, b| (a.0 / a.1).total_cmp(&(b.0 / b.1)));
    let remark = if let Some((gap, asked, between, _)) = near.first() {
        let title = format!("Gaps too narrow for the voltage across them: {}", near.len());
        let why = format!("At {between:.0} V the standard asks for {asked} mm; dirt and moisture make a path over less in time.");
        Remark::new("voltage-gap", Area::Voltage, if *between > 60.0 { Verdict::Serious } else { Verdict::Worth }, title, why)
            .found("the narrowest against what is asked", (gap * 1000.0).round() / 1000.0, "mm")
            .counts(format!("asked at {between:.0} V"), *asked, "mm")
            .improve("Move the copper apart, or cut a slot between.")
            .places(near.iter().map(|(.., place)| place.clone()).collect())
    } else {
        let why = format!("The highest voltage is {highest:.1} V ({name}), and every gap to it is as wide as the standard asks.");
        Remark::new("voltage-gap", Area::Voltage, Verdict::Fine, "The gaps are wide enough for the voltages", why).found(
            "highest voltage",
            highest,
            "V",
        )
    };
    out.push(remark.sure(Sure::Likely, Basis::Drawing).source(source));
}

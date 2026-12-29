//! What the running board showed beats what was computed for it.
use crate::numbers::Numbers;
use crate::{Area, Basis, Board, Open, Place, Remark, Seen, Sure, Verdict, few};
use physics::Unit;
use std::fmt::Write;

/// Corrects the remarks that a run with the copper in the circuit has answered, and adds what only it knows.
pub fn apply(numbers: &Numbers, open: &[Open], remarks: &mut Vec<Remark>) {
    let board = numbers.board;
    let Some(run) = &board.run else { return };
    let Some(seen) = run.seen.as_ref().filter(|_| run.with_programs) else { return };
    disturbed(board, seen, run.seconds, remarks);
    sags(numbers, seen, open.iter().any(|own| !own.is_plug), remarks);
    field(seen, remarks);
}

/// A board that the simulation could not bring to work is none to order, whatever its copper is like. Said once: what a rule has found
/// too stays with the rule, which knows more about it.
pub fn faults(board: &Board, remarks: &mut Vec<Remark>) {
    // the rule, and the words of the simulation about the same
    const SAME: [(&str, &str); 3] = [
        ("needed-capacitors", " data sheet "),
        ("needed-capacitors", " has no capacitor to ground"),
        ("capacitor-rating", " is rated for "),
    ];
    let part_of = |name: &String| name.split('.').next().unwrap_or(name).to_owned();
    for fault in board.run.iter().flat_map(|run| &run.faults) {
        let is_same = |old: &Remark| {
            SAME.iter().any(|(rule, words)| old.rule == *rule && fault.says.contains(words))
                && old.places.iter().flat_map(|place| &place.parts).any(|part| fault.parts.contains(&part_of(part)))
        };
        if remarks.iter().any(is_same) {
            continue;
        }
        let area = match fault.kind {
            "power" => Area::Supplies,
            "limits" => Area::Voltage,
            _ => Area::Signals,
        };
        let mut why = "The simulation of the board as it is drawn comes to this, whatever its layout is like".to_owned();
        if !fault.shows.is_empty() {
            let _ = write!(why, " ({})", fault.shows.join(", "));
        }
        why.push('.');
        let place = |name: &String| {
            let part = board.layout.parts.iter().find(|part| part.reference == *name)?;
            Some(Place { parts: vec![name.clone()], nets: fault.nets.clone(), ..Place::at(part.at) })
        };
        let mut places: Vec<Place> = fault.parts.iter().filter_map(place).collect();
        if places.is_empty() {
            places.push(Place { parts: fault.parts.clone(), nets: fault.nets.clone(), ..Place::default() });
        }
        let remark = Remark::new("does-not-work", area, Verdict::Serious, fault.says.clone(), why);
        remarks.push(
            remark
                .sure(Sure::Likely, Basis::Run)
                .source("the simulation of the board, by the netlist and the figures of its parts")
                .places(places),
        );
    }
}

fn pad_place(board: &Board, pin: &str) -> Place {
    let layout = &board.layout;
    let pad = layout.pads.iter().find(|pad| board.pad_name(pad) == pin);
    pad.map_or_else(Place::default, |pad| Place { parts: vec![pin.to_owned()], ..Place::at(pad.at) })
}

fn disturbed(board: &Board, seen: &Seen, seconds: f64, remarks: &mut Vec<Remark>) {
    for (rule, coupled) in [("crosstalk", true), ("line-impedance", false)] {
        let own = || seen.disturbed.iter().filter(|own| own.coupled == coupled);
        let crossed: Vec<Place> = own()
            .filter(|own| own.crossed)
            .map(|own| Place {
                nets: vec![own.by.clone(), own.net.clone()],
                value: Some(own.volts),
                ..pad_place(board, &own.pin)
            })
            .collect();
        let Some(worst) = own().map(|own| own.volts).reduce(f64::max) else { continue };
        let volts = physics::readable(worst, Unit::Volt);
        // a run answers for the lines that moved: what was computed for one that stood still remains
        let is_answered = |old: &Remark| {
            let by = old.places.first().and_then(|place| place.nets.first());
            by.is_none_or(|by| seen.moved.contains(by))
        };
        if crossed.is_empty()
            && let Some(old) =
                remarks.iter_mut().find(|old| old.rule == rule && old.verdict <= Verdict::Minor && !is_answered(old))
        {
            let by = old.places.first().and_then(|place| place.nets.first()).cloned().unwrap_or_default();
            let _ = write!(
                old.reason,
                " In {seconds:.1} s with its programs nothing was sent on {by}, so the run does not answer it."
            );
            continue;
        }
        let remark = if crossed.is_empty() {
            let why = if coupled {
                format!(
                    "In {seconds:.1} s with its programs no input took the edge of a neighbour for one of its own; the strongest got {volts}."
                )
            } else {
                format!(
                    "In {seconds:.1} s with its programs no input saw an edge twice; the worst line swung {volts} past its level."
                )
            };
            let title = if coupled {
                "Lines nearer to each other than three times their width (3W rule)"
            } else {
                "Lines without a set impedance or termination"
            };
            Remark::new(rule, Area::Signals, Verdict::NotHere, title, why)
        } else {
            let (title, why) = if coupled {
                (
                    "Inputs that saw an edge nobody sent",
                    "While the board ran its programs, the edge of a neighbour got through to these inputs.",
                )
            } else {
                (
                    "Inputs that saw an edge twice",
                    "While the board ran its programs, these lines rang back through the threshold of the input.",
                )
            };
            Remark::new(rule, Area::Signals, Verdict::Serious, format!("{title}: {}", crossed.len()), why)
                .improve("Make the edges slower (drive strength, 22 to 47 ohm in series), or move the lines apart.")
        };
        let remark = remark.found("the worst input", worst, "V").sure(Sure::Likely, Basis::Run);
        let remark = remark.source("the simulation with the drawn copper in the circuit").places(crossed);
        remarks.retain(|old| old.rule != rule);
        remarks.push(remark);
    }
}

fn sags(numbers: &Numbers, seen: &Seen, is_open: bool, remarks: &mut Vec<Remark>) {
    const ALLOWED: f64 = 0.05;
    let board = numbers.board;
    let volts = |net: &str| board.layout.nets.iter().position(|own| own == net).and_then(|net| board.circuit.nets[net].volts);
    let mut found: Vec<(f64, f64, Place)> = Vec::new();
    let mut left_out = false;
    for own in &seen.sags {
        if let Some(rest) = volts(&own.net).filter(|rest| rest.abs() > 0.5) {
            let share = own.volts / rest.abs();
            // the simulated regulator holds its voltage also without the capacitors that the real one needs, so nothing good is said then
            let net = board.layout.nets.iter().position(|net| *net == own.net);
            if share <= ALLOWED && net.is_none_or(|net| !numbers.is_held(net)) {
                left_out = true;
                continue;
            }
            let place =
                Place { nets: vec![own.net.clone()], value: Some((share * 1e3).round() / 10.0), ..pad_place(board, &own.pin) };
            found.push((share, own.volts, place));
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    if left_out && found.is_empty() {
        remarks.retain(|old| old.rule != "supply-dip" || old.verdict < Verdict::NotHere);
    }
    let Some((share, volts, _)) = found.first() else { return };
    let deep = found.iter().filter(|(share, ..)| *share > ALLOWED).count();
    let volts = physics::readable(*volts, Unit::Volt);
    let (verdict, title) = if deep > 0 {
        (Verdict::Worth, format!("Chips whose supply dips while the board runs: {deep}"))
    } else if left_out {
        let nets = found.iter().flat_map(|(.., place)| &place.nets).map(|net| crate::circuit::plain(net).to_owned()).collect();
        (Verdict::Fine, format!("The chips at {} keep their supply while the board runs", few(nets)))
    } else if is_open {
        (Verdict::Fine, "The simulated chips keep their supply while the board runs".to_owned())
    } else {
        (Verdict::Fine, "The chips keep their supply while the board runs".to_owned())
    };
    let why = if *share < 1e-3 {
        "While the programs ran no supply of a chip dipped by a thousandth.".to_owned()
    } else {
        format!("The deepest dip while the programs ran was {volts}, {:.1} % of the supply.", share * 100.0)
    };
    let mut remark = Remark::new("supply-dip", Area::Supplies, verdict, title, why)
        .found("deepest dip of a supply", (share * 100.0).max(0.0), "%")
        .counts("chips allow", ALLOWED * 100.0, "%")
        .sure(Sure::Likely, Basis::Run)
        .source("the simulation with the drawn copper and the capacitors in the circuit")
        .places(found.iter().take(deep.max(1)).map(|(.., place)| place.clone()).collect());
    if deep > 0 {
        remark = remark.improve("Bring a capacitor with short, wide connections to the supply and ground pins of these chips.");
    }
    remarks.retain(|old| old.rule != "supply-dip");
    remarks.push(remark);
}

fn field(seen: &Seen, remarks: &mut Vec<Remark>) {
    let Some(own) = &seen.field else { return };
    let over = own.level - own.limit;
    let megahertz = own.hertz / 1e6;
    let (verdict, title) = if own.low > own.limit {
        (Verdict::Worth, format!("It radiates more than homes allow, at {megahertz:.0} MHz"))
    } else if over > 0.0 {
        // the limit lies within what is not known
        (Verdict::Minor, format!("It probably radiates more than homes allow, at {megahertz:.0} MHz"))
    } else if own.high > own.limit {
        (Verdict::Minor, format!("It radiates close to what homes allow, at {megahertz:.0} MHz"))
    } else {
        (Verdict::Fine, "It radiates less than homes allow".to_owned())
    };
    let why = format!(
        "{:.0} dBµV/m at 3 m against {:.0}, from {}; the real value lies between {:.0} and {:.0}. That matters if the board is sold, or \
         stands beside a radio.",
        own.level, own.limit, own.net, own.low, own.high
    );
    let mut remark = Remark::new("radiated", Area::Radiation, verdict, title, why)
        .found("field at 3 m", own.level, "dBµV/m")
        .counts("limit of FCC 15.109 class B", own.limit, "dBµV/m")
        .sure(Sure::Rough, Basis::Run)
        .source("edges and currents of the run with the drawn copper; FCC 47 CFR 15.109")
        .places(vec![Place { nets: vec![own.net.clone()], ..Place::default() }]);
    if verdict <= Verdict::Minor {
        remark = remark.improve("Make the edges of this line slower, and keep ground without gaps below it.");
    }
    remarks.push(remark);
}

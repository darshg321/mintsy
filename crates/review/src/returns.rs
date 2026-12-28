//! Return paths: where the current of a fast line has no copper to come back beside it.
use crate::circuit::Role;
use crate::numbers::Numbers;
use crate::signals::{is_clock, is_debug};
use crate::{Area, Basis, Place, Remark, Sure, Verdict};
use kicad::layout::{NetId, Point};
use physics::copper::{Break, Broken};

/// Impedance of a usual trace, for the current that an edge drives along it.
const LINE: f64 = 60.0;
const SWING: f64 = 3.3;
/// Edges of a usual pin of a controller or FPGA into its load; only a few are faster.
const EDGE: f64 = 1.5e-9;
/// Part of the swing that may stand across a gap. It is what other lines over the same gap get, and what drives cables.
const ACROSS: f64 = 0.1;

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    grounds(numbers, out);
    gaps(numbers, out);
}

/// One ground or several.
fn grounds(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    let nets = board.circuit.nets.iter().enumerate();
    // a net of two pads is a pin with a name, no ground of its own
    let grounds: Vec<NetId> = nets.filter(|(_, net)| net.role == Role::Ground && net.pads.len() > 3).map(|(id, _)| id).collect();
    if grounds.len() < 2 {
        return;
    }
    let names: Vec<&str> = grounds.iter().map(|net| board.layout.nets[*net].as_str()).collect();
    // lines that go from over one ground to over another have no way back
    let mut crossing = Vec::new();
    for (id, _) in board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role == Role::Signal && net.tracks.len() > 1) {
        for own in numbers.copper.breaks(id) {
            if let Broken::OtherNet { from, to } = own.what
                && grounds.contains(&from)
                && grounds.contains(&to)
            {
                crossing.push(at(numbers, id, &own));
            }
        }
    }
    let title = format!("The ground is split: {}", names.join(", "));
    let remark = if crossing.is_empty() {
        let why = "No line goes from over one of them to over the other, so the split does no harm. One ground for everything would do as well: \
                   currents of fast lines stay below their line by themselves.";
        Remark::new("split-ground", Area::Radiation, Verdict::NotHere, title, why)
    } else {
        let why = "Lines cross from one to the other. Their return current must go round by the place where the grounds are joined, which makes \
                   a loop that radiates and picks up noise: worse than one ground.";
        Remark::new("split-ground", Area::Radiation, Verdict::Worth, title, why)
            .improve("Make it one ground, and keep noisy and quiet parts apart by where they stand.")
    };
    let count = crossing.len() as f64;
    out.push(
        remark
            .found("lines that cross", count, "")
            .sure(Sure::Certain, Basis::Drawing)
            .source("LearnEMC (T. Hubing), EMC Design Myths; H. Ott, Electromagnetic Compatibility Engineering, 17.1")
            .places(crossing),
    );
}

fn at(numbers: &Numbers, net: NetId, own: &Break) -> Place {
    let board = numbers.board;
    Place { nets: vec![board.layout.nets[net].clone()], layer: board.layer_name(own.layer), ..Place::at(own.at) }
}

/// Direction of a track, for the detour across it.
fn along(numbers: &Numbers, own: &Break) -> Point {
    own.track.map_or(Point::new(1.0, 0.0), |track| {
        let track = &numbers.board.layout.tracks[track];
        Point::new(track.end.x - track.start.x, track.end.y - track.start.y)
    })
}

fn gaps(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    // volts across the gap, whether each edge counts, place
    let mut found: Vec<(f64, bool, Place)> = Vec::new();
    let (mut bare_mm, mut all_mm) = (0.0, 0.0);
    let mut lines = 0;
    for (id, net) in board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role == Role::Signal && net.pads.len() > 1) {
        let length: f64 = net.tracks.iter().map(|track| board.layout.tracks[*track].length()).sum();
        if length < 3.0 {
            continue;
        }
        lines += 1;
        all_mm += length;
        let clock = is_clock(numbers, id) && !is_debug(numbers, id);
        for own in numbers.copper.breaks(id) {
            match own.what {
                Broken::Gap { length_mm, plane, layer } => {
                    let width = own.track.map_or(0.2, |track| board.layout.tracks[track].width);
                    let detour = numbers.copper.detour(own.at, along(numbers, &own), length_mm, width, plane, layer);
                    found.push((detour.volts(SWING, EDGE, LINE).value, clock, at(numbers, id, &own)));
                }
                Broken::None { length_mm } => bare_mm += length_mm,
                _ => {}
            }
        }
    }
    if lines == 0 {
        return;
    }
    let bare = bare_mm / f64::max(all_mm, 1.0);
    if bare > 0.3 {
        let title = format!("{:.0} % of the signal lines have no ground or supply area below or above them", bare * 100.0);
        let why = "Their current comes back far away, so every line is a loop that couples into others and radiates. On slow boards this is \
                   heard only by sensitive inputs; with a radio, a sensor or a camera on the board it counts.";
        out.push(
            Remark::new("no-plane", Area::Radiation, Verdict::Worth, title, why)
                .found("length without a plane", (bare * 100.0).round(), "%")
                .counts("matters from", 30.0, "%")
                .improve("Fill one layer with ground and keep long lines off it, or take four layers.")
                .sure(Sure::Likely, Basis::Drawing)
                .source("Bogatin, Signal and Power Integrity Simplified, 7: signal and return path belong together"),
        );
    }
    found.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.total_cmp(&a.0)));
    if found.is_empty() {
        let why = "Every line has copper beside it for its return current, all the way.";
        out.push(Remark::new("return-gap", Area::Radiation, Verdict::Fine, "The return paths have no gaps", why));
        return;
    }
    let worst = found.iter().map(|(volts, ..)| *volts).fold(0.0, f64::max);
    let counted: Vec<&(f64, bool, Place)> = found.iter().filter(|(volts, clock, _)| *clock && *volts > ACROSS * SWING).collect();
    let (verdict, title, why) = if counted.is_empty() {
        let why = format!(
            "Lines cross gaps in the area below them, but no clock does with more than {:.0} % of its swing across the gap; single edges of data \
             lines do not add up at one frequency.",
            ACROSS * 100.0
        );
        (Verdict::NotHere, format!("Lines over gaps in the ground: {}", found.len()), why)
    } else {
        let why = "The return current of a clock has to go round the gap. The voltage across it couples into every other line over the same gap \
                   and drives cables, again and again at the same frequencies."
            .to_owned();
        (Verdict::Worth, format!("Clock lines over gaps in the ground: {}", counted.len()), why)
    };
    let places = if counted.is_empty() {
        found.iter().map(|own| own.2.clone()).collect()
    } else {
        counted.iter().map(|own| own.2.clone()).collect()
    };
    let shown = if counted.is_empty() { worst } else { counted.iter().map(|own| own.0).fold(0.0, f64::max) };
    let mut remark = Remark::new("return-gap", Area::Radiation, verdict, title, why)
        .found("voltage across the worst gap", (shown * 100.0).round() / 100.0, "V")
        .counts("across a gap may stand", ACROSS * SWING, "V")
        .sure(Sure::Rough, Basis::Computed)
        .source("inductance of the way around the drawn gap, edges of 1.5 ns; H. Ott, Electromagnetic Compatibility Engineering, 16.3")
        .places(places);
    if verdict == Verdict::Worth {
        remark = remark.improve(
            "Move the line, close the gap, or join both sides of it with copper on another layer right beside the line.",
        );
    }
    out.push(remark);
}

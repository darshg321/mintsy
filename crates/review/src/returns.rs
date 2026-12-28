//! Return paths: where the current of a fast line has no copper to come back beside it.
use crate::circuit::Role;
use crate::numbers::Numbers;
use crate::signals::{is_clock, is_debug};
use crate::{Area, Basis, Place, Remark, Sure, Verdict};
use kicad::layout::{NetId, Point};
use physics::copper::{Break, Broken};
use physics::gap::Detour;
use physics::radiate::{Standard, limit};
use std::f64::consts::{PI, SQRT_2};

/// Impedance of a usual trace, for the current that an edge drives along it.
const LINE: f64 = 60.0;
const SWING: f64 = 3.3;
/// Edges of a usual pin of a controller or FPGA into its load; only a few are faster.
const EDGE: f64 = 1.5e-9;
/// A clock whose frequency nobody has told.
const CLOCK: f64 = 10e6;
/// So far apart, in decibels, two measurements of one board are.
const ROOM: f64 = 6.0;
/// Decibels by which an estimate of radiation from a drawing is wrong at best.
const DOUBT: f64 = 10.0;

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
    // volts across the gap, field against the limit in decibels if it is a clock, place
    let mut found: Vec<(f64, Option<f64>, Place)> = Vec::new();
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
                    let detour = detour_of(numbers.copper.detour(own.at, along(numbers, &own), length_mm, width, plane, layer));
                    let field = clock.then(|| over_limit(numbers, id, &detour));
                    found.push((detour.volts(SWING, EDGE, LINE).value, field, at(numbers, id, &own)));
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
            Remark::new("no-plane", Area::Radiation, Verdict::Minor, title, why)
                .found("length without a plane", (bare * 100.0).round(), "%")
                .counts("matters from", 30.0, "%")
                .improve("Fill one layer with ground and keep long lines off it, or take four layers.")
                .sure(Sure::Likely, Basis::Drawing)
                .source("Bogatin, Signal and Power Integrity Simplified, 7: signal and return path belong together"),
        );
    }
    if found.is_empty() {
        let why = "Every line has copper beside it for its return current, all the way.";
        out.push(Remark::new("return-gap", Area::Radiation, Verdict::Fine, "The return paths have no gaps", why));
        return;
    }
    let level = |own: &(f64, Option<f64>, Place)| own.1.unwrap_or(f64::NEG_INFINITY);
    found.sort_by(|a, b| level(b).total_cmp(&level(a)).then(b.0.total_cmp(&a.0)));
    out.push(gap_remark(&found));
}

/// Lines over gaps: clocks by the field that comes out of the gap, the others by nothing but their number.
fn gap_remark(found: &[(f64, Option<f64>, Place)]) -> Remark {
    let worst = found[0].1;
    let clocks = found.iter().filter(|own| own.1.is_some_and(|over| over > -ROOM)).count();
    let hertz = CLOCK / 1e6;
    let all = format!("Lines over gaps in the ground: {}", found.len());
    let (verdict, title, why) = match worst {
        Some(over) if over > -ROOM => {
            let why = format!(
                "The return current of a clock has to go round the gap, which then works as an antenna. With {hertz:.0} MHz the worst one \
                 comes to {:.0} dB {} the limit for homes; other lines over the same gap get its voltage as well.",
                over.abs(),
                if over > 0.0 { "above" } else { "below" }
            );
            // within what the estimate and two measurements differ nobody can say more; what the running board radiates is another remark
            let verdict = if over > ROOM + DOUBT { Verdict::Worth } else { Verdict::Minor };
            (verdict, format!("Clock lines over gaps in the ground: {clocks}"), why)
        }
        Some(over) => {
            let why = format!(
                "Clocks cross gaps in the area below them, but the worst stays {:.0} dB below the limit for homes at {hertz:.0} MHz.",
                -over
            );
            (Verdict::NotHere, all, why)
        }
        None => {
            let why = "No clock crosses a gap; single edges of data lines do not add up at one frequency.".to_owned();
            (Verdict::NotHere, all, why)
        }
    };
    let count = if verdict == Verdict::NotHere { found.len() } else { clocks };
    let mut remark = Remark::new("return-gap", Area::Radiation, verdict, title, why)
        .sure(Sure::Rough, Basis::Computed)
        .source(
            "the way around the drawn gap as a slot antenna at 3 m, the charge of the line as its current, edges of 1.5 ns; FCC 15.109 \
             class B; H. Ott, Electromagnetic Compatibility Engineering, 16.3",
        )
        .places(found.iter().take(count).map(|own| own.2.clone()).collect());
    if let Some(over) = worst.filter(|over| over.is_finite()) {
        remark = remark.found("field against the limit", over, "dB").counts(
            "matters from, as this is no more than an estimate",
            ROOM + DOUBT,
            "dB",
        );
    }
    if verdict <= Verdict::Minor {
        remark = remark.improve(
            "Move the line, close the gap, or join both sides of it with copper on another layer right beside the line.",
        );
    }
    remark
}

/// Where the area is not joined again within reach, the current changes over to another area through the next capacitor or via. That is
/// taken as this far away, in millimetres.
const NEXT: f64 = 10.0;

fn detour_of(own: Detour) -> Detour {
    /// As far as `Copper::detour` looks.
    const LOOKED: f64 = 60.0;
    if own.aside_mm.is_some() {
        return own;
    }
    Detour { aside_mm: Some(NEXT), inductance: own.inductance.times(NEXT / LOOKED, physics::Unit::Henry) }
}

/// How far the field of a gap is above the limit at its worst harmonic, in decibels.
fn over_limit(numbers: &Numbers, net: NetId, detour: &Detour) -> f64 {
    let pads = numbers.board.circuit.nets[net].pads.len() as f64;
    let charge = (numbers.lines.farad(net).value + pads * crate::signals::INPUT) * SWING;
    let name = &numbers.board.layout.nets[net];
    // a bus with pull resistors is slow in both
    let is_slow = numbers.edge(net) > 5e-9;
    let (usual, edge) = if is_slow { (400e3, 100e-9) } else { (CLOCK, EDGE) };
    let clock =
        numbers.board.run.as_ref().and_then(|run| run.clocks.get(name)).copied().filter(|hertz| *hertz > 1e5).unwrap_or(usual);
    let odd = (0..).map(|step| f64::from(2 * step + 1) * clock).take_while(|hertz| *hertz < 1e9);
    let levels = odd.filter_map(|hertz| {
        let limit = limit(Standard::FccB, hertz)?;
        // a charge there and back with every period, spread over the length of an edge
        let turn = PI * hertz * edge;
        let amps = 2.0 * SQRT_2 * clock * charge * (turn.sin() / turn).abs();
        Some(detour.field(amps, hertz, 3.0).value - limit)
    });
    levels.fold(f64::NEG_INFINITY, f64::max)
}

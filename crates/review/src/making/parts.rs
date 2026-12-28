//! Parts beside each other, and which way round they go.
use super::{Check, round};
use crate::maker::Standing;
use crate::pieces::Grid;
use crate::{Area, Basis, Board, Place, Remark, Sure, Verdict};
use kicad::layout::{Bounds, Pad, Part, Point, Shape, Sheet, TextKind};

/// Chip sizes by their imperial names, smallest first. `KiCad` writes them as "`R_0402_1005Metric`".
pub const CHIPS: [&str; 9] = ["01005", "0201", "0402", "0603", "0805", "1206", "1210", "2010", "2512"];

pub fn look(check: &mut Check) {
    courtyards(check);
    distances(check);
    marks(check);
}

/// Index into `CHIPS` for a chip with two pads.
pub fn chip(part: &Part) -> Option<usize> {
    if part.pads != 2 {
        return None;
    }
    let name = part.footprint.rsplit(':').next().unwrap_or_default();
    // "_0402_1005Metric", or "R0402" of older libraries
    let is_chip = |size: &str| {
        name.contains("Metric") && name.split('_').any(|word| word == size)
            || name.strip_suffix(size).is_some_and(|kind| matches!(kind, "R" | "C" | "L" | "D" | "LED" | "FB" | "F"))
    };
    CHIPS.iter().position(|size| is_chip(size))
}

pub fn is_ball_grid(board: &Board, index: usize) -> bool {
    let part = &board.layout.parts[index];
    let name = part.footprint.to_uppercase();
    let is_named = ["BGA", "WLCSP", "CSP-", "UCSP", "DSBGA"].iter().any(|word| name.contains(word));
    part.pads > 3 && (is_named || board.layout.pads_of(index).iter().any(|pad| pad.is_bga))
}

pub fn place(board: &Board, index: usize) -> Place {
    let part = &board.layout.parts[index];
    Place { layer: board.side_name(usize::from(part.back)).into(), parts: vec![board.part_name(part)], ..Place::at(part.at) }
}

fn courtyards(check: &mut Check) {
    let board = check.board;
    let mut missing = Vec::new();
    let mut areas: Vec<(usize, usize, Shape)> = Vec::new();
    for (index, part) in board.fitted() {
        let own = (0..2).flat_map(|side| part.courtyard[side].iter().map(move |line| (index, side, line.clone())));
        let before = areas.len();
        areas.extend(own.map(|(index, side, line)| (index, side, Shape::polygon(line, 0.0))));
        if areas.len() == before && !part.may_lack_courtyard {
            missing.push(place(board, index));
        }
    }
    let grid = Grid::new(areas.iter().map(|(.., shape)| shape.bounds).collect());
    let mut overlaps = Vec::new();
    for (index, (part, side, shape)) in areas.iter().enumerate() {
        for other in grid.near(&shape.bounds, 0.0).into_iter().filter(|other| *other > index) {
            let (other_part, other_side, other_shape) = &areas[other];
            if part != other_part && side == other_side && overlap(shape, other_shape) {
                let mut place_ = place(board, *part);
                place_.parts.extend(place(board, *other_part).parts);
                overlaps.push(place_);
            }
        }
    }
    if !overlaps.is_empty() {
        let title = format!("{} pairs of parts claim the same place", overlaps.len());
        let why = "Their courtyards overlap: the parts may collide, or one cannot be soldered or removed without the other.";
        let remark = Remark::new("parts-overlap", Area::Assembly, Verdict::Worth, title, why).sure(Sure::Likely, Basis::Drawing);
        let remark =
            remark.source("IPC-7351B, courtyards").improve("Move them apart, unless one is meant to sit over the other.");
        check.out.push(remark.places(overlaps));
    }
    if !missing.is_empty() {
        let title = format!("{} parts have no courtyard", missing.len());
        let why = "Neither KiCad nor this review can tell whether something stands in their way.";
        let remark = Remark::new("courtyard-missing", Area::Assembly, Verdict::Minor, title, why);
        check.out.push(remark.source("IPC-7351B, courtyards").places(missing));
    }
}

/// Whether two areas share more than an edge: parts put side by side on purpose touch.
fn overlap(one: &Shape, other: &Shape) -> bool {
    const MARGIN: f64 = 0.01;
    let is_inside = |of: &Shape, by: &Shape| of.points().iter().any(|p| by.depth(*p) > MARGIN);
    one.touches(other, 0.0) && (is_inside(one, other) || is_inside(other, one) || cross(one, other, MARGIN))
}

/// Edges that cross in the middle, as of two bars laid crosswise or of two equal areas moved a little.
fn cross(one: &Shape, other: &Shape, margin: f64) -> bool {
    let edges = |shape: &Shape| -> Vec<(Point, Point)> {
        let points = shape.points();
        points.iter().copied().zip(points.iter().copied().cycle().skip(1)).collect()
    };
    let side =
        |(a, b): (Point, Point), p: Point| ((b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)) / a.distance(b).max(1e-9);
    let is_cut = |edge: (Point, Point), by: (Point, Point)| {
        let (from, to) = (side(edge, by.0), side(edge, by.1));
        from.min(to) < -margin && from.max(to) > margin
    };
    let others = edges(other);
    edges(one).into_iter().any(|edge| others.iter().any(|by| is_cut(edge, *by) && is_cut(*by, edge)))
}

/// Words in the names of footprints and the kind they mean in a maker's table of distances.
const NAMES: [(&str, &str); 11] = [
    ("QFN", "QFN"),
    ("DFN", "QFN"),
    ("LGA", "QFN"),
    ("SON-", "QFN"),
    ("QFP", "QFP"),
    ("SOIC", "SOP"),
    ("SOP", "SOP"),
    ("SO-", "SOP"),
    ("SOT-", "SOT"),
    ("SC-70", "SOT"),
    ("SOD", "SOT"),
];

/// The kind of a part in a maker's table of distances.
fn kind(board: &Board, index: usize) -> Option<&'static str> {
    let part = &board.layout.parts[index];
    if let Some(size) = chip(part) {
        return Some(match CHIPS[size] {
            "01005" => "0201",
            "0201" | "0402" | "0603" | "0805" => CHIPS[size],
            _ => "1206",
        });
    }
    if is_ball_grid(board, index) {
        return Some("BGA");
    }
    let name = part.footprint.to_uppercase();
    NAMES.iter().find(|(word, _)| name.contains(word)).map(|(_, kind)| *kind)
}

/// Soldered pads of neighbours nearer than the maker advises.
fn distances(check: &mut Check) {
    let board = check.board;
    let Some(spacing) = check.maker.spacing.as_ref() else { return };
    let parts = board.fitted().filter(|(_, part)| part.is_smd).filter_map(|(index, part)| {
        let bounds = board.layout.pads_of(index).iter().filter_map(Pad::bounds).reduce(Bounds::joined)?;
        Some((index, kind(board, index)?, part.back, bounds))
    });
    let parts: Vec<_> = parts.collect();
    let grid = Grid::new(parts.iter().map(|(.., bounds)| *bounds).collect());
    // share of the advised distance, that distance, place
    let mut near: Vec<(f64, f64, Place)> = Vec::new();
    for (index, (part, kind, back, bounds)) in parts.iter().enumerate() {
        for other in grid.near(bounds, 2.0).into_iter().filter(|other| *other > index) {
            let (other_part, other_kind, other_back, _) = &parts[other];
            let Some(asked) = spacing.between(kind, other_kind).filter(|_| back == other_back) else { continue };
            if let Some((gap, at)) = nearest(board, *part, *other_part, asked) {
                let names = place(board, *part).parts.into_iter().chain(place(board, *other_part).parts).collect();
                let layer = board.side_name(usize::from(*back)).to_owned();
                near.push((gap / asked, asked, Place { value: Some(round(gap)), parts: names, layer, ..Place::at(at) }));
            }
        }
    }
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let Some((_, asked, worst)) = near.first() else { return };
    let (asked, found) = (*asked, worst.value.unwrap_or(0.0));
    let maker = &check.maker.name;
    let title = format!("{} pairs of parts stand closer than advised", near.len());
    let why = format!("{maker} advises distances so that a machine or an iron gets between; closer ones are soldered too.");
    let mut remark = Remark::new("parts-near", Area::Assembly, Verdict::Minor, title, why)
        .found("pad to pad, the worst pair", found, "mm")
        .counts("advised for this pair", asked, "mm")
        .source(format!("{}: \"{}\"", check.maker.source(&spacing.page), spacing.quote))
        .places(near.into_iter().map(|(.., place)| place).collect());
    remark.standing = Some(Standing::Near);
    check.out.push(remark);
}

fn nearest(board: &Board, one: usize, other: usize, within: f64) -> Option<(f64, Point)> {
    let shapes = |part: usize| board.layout.pads_of(part).iter().flat_map(|pad| &pad.shapes);
    let mut least: Option<(f64, Point)> = None;
    for a in shapes(one) {
        for b in shapes(other) {
            least = a.gap(b, least.map_or(within, |(gap, _)| gap)).or(least);
        }
    }
    least
}

/// Parts that can be put on the wrong way round, and nothing printed that shows which is right.
fn marks(check: &mut Check) {
    let board = check.board;
    let without: Vec<Place> =
        board.fitted().filter(|(index, part)| lacks_mark(board, *index, part)).map(|(index, _)| place(board, index)).collect();
    if without.is_empty() {
        return;
    }
    let title = format!("{} parts have no printed mark for their direction", without.len());
    let why = "Turned by half a turn they fit as well. The machine takes the angle from the file, but whoever checks or repairs \
               the board cannot see it.";
    let remark = Remark::new("no-orientation-mark", Area::Assembly, Verdict::Minor, title, why);
    let remark = remark.improve("Print a dot at pin 1 or a bar at the cathode, outside the body.");
    check.out.push(remark.source("IPC-7351B, orientation marks").places(without));
}

fn lacks_mark(board: &Board, index: usize, part: &Part) -> bool {
    let pads: Vec<&Pad> = board.layout.pads_of(index).iter().filter(|pad| !pad.number.is_empty() && pad.layers != 0).collect();
    let Some(bounds) = pads.iter().filter_map(|pad| pad.bounds()).reduce(Bounds::joined) else { return false };
    if !is_polar(part, &pads) {
        return false;
    }
    let middle = bounds.min.middle(bounds.max);
    let turned = |p: Point| Point::new(2.0 * middle.x - p.x, 2.0 * middle.y - p.y);
    let is_near = |a: Point, b: Point| a.distance(b) < 0.1;
    // pads that look different when the part is turned show it themselves
    let is_same_pad = |a: &Pad, b: &Pad| {
        is_near(turned(a.at), b.at) && (a.size[0] - b.size[0]).abs() < 0.05 && (a.size[1] - b.size[1]).abs() < 0.05
    };
    if !pads.iter().all(|pad| pads.iter().any(|other| is_same_pad(pad, other))) {
        return false;
    }
    let side = Sheet::Silk(usize::from(part.back));
    let is_own_text = |text: &kicad::layout::Text| {
        text.part == Some(index) && text.on == side && text.what == TextKind::Other && !text.text.trim().is_empty()
    };
    if board.layout.texts.iter().any(is_own_text) {
        return false;
    }
    let ends = |shape: &Shape| shape.points().first().copied().zip(shape.points().last().copied());
    let lines: Vec<(Point, Point)> =
        board.drawn_on(side).filter(|(_, drawn)| drawn.part == Some(index)).filter_map(|(_, drawn)| ends(&drawn.shape)).collect();
    // print that looks the same after half a turn says nothing
    lines.iter().all(|(a, b)| {
        let (a, b) = (turned(*a), turned(*b));
        lines.iter().any(|(c, d)| is_near(a, *c) && is_near(b, *d) || is_near(a, *d) && is_near(b, *c))
    })
}

/// Whether it matters which way round the part is: chips, diodes, capacitors with a plus.
fn is_polar(part: &Part, pads: &[&Pad]) -> bool {
    let name = part.footprint.to_uppercase();
    let is_connector = ["CONN", "HEADER", "JST", "USB", "SOCKET", "TERMINAL"].iter().any(|word| name.contains(word));
    let has = |function: &str| pads.iter().any(|pad| pad.function == function);
    match pads.len() {
        _ if is_connector => false,
        0 | 1 => false,
        2 => has("K") && has("A") || has("+") && has("-"),
        // switches, resistor networks and coils are the same from both ends; their pins have no names
        count => pads.iter().filter(|pad| !pad.function.is_empty() && pad.function != pad.number).count() * 2 > count,
    }
}

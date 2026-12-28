//! Free places on a sheet for what changes while the board runs: the voltage of a net at one of its wires, the current of a part
//! beside its symbol. They cover nothing that is drawn.
use super::{LabelKind, Paint, SheetDrawing, short, shortened};
use crate::geometry::Point;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Size of the squares that are free or not.
const STEP: f64 = 0.635;
/// Room for a number like "3.30 V" in the usual size of letters: along and across.
pub const LONG: f64 = 6.4;
const HIGH: f64 = 1.5;
/// Between a wire or a part and its number.
const GAP: f64 = 0.4;
/// A net that goes far has several places, this far from each other.
const APART: f64 = 60.0;
/// How far from a label or a short wire its number may be.
const FAR: usize = 6;

/// A place beside a wire or a label. The number reads along the wire: at a vertical one from below to above.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetSpot {
    pub net: usize,
    /// The middle of the free space.
    pub x: f64,
    pub y: f64,
    /// How much is free.
    pub width: f64,
    pub height: f64,
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub upright: bool,
    /// The point of the net it stands at.
    pub at: [f64; 2],
}

/// A place beside a symbol, for a number that is read from left to right.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartSpot {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Which end of the number is at the symbol: -1 the left one, 0 none, 1 the right one.
    pub side: i8,
}

/// What of the sheet is taken, as squares with sums from the upper left corner, so that asking for a box costs nothing.
struct Taken {
    columns: usize,
    rows: usize,
    cells: Vec<u32>,
    /// The net whose wire, pin or label goes through a square, `NOBODY` or `SEVERAL`.
    owners: Vec<u32>,
}

const NOBODY: u32 = u32::MAX;
const SEVERAL: u32 = u32::MAX - 1;

/// The square a length falls into, or the last one.
fn square(value: f64, most: usize) -> usize {
    ((value / STEP).floor().max(0.0) as usize).min(most)
}

impl Taken {
    fn new(width: f64, height: f64) -> Self {
        // no paper is larger than a few metres
        let count = |length: f64| (length.clamp(0.0, 5000.0) / STEP).ceil() as usize + 1;
        let (columns, rows) = (count(width), count(height));
        Self { columns, rows, cells: vec![0; (columns + 1) * (rows + 1)], owners: vec![NOBODY; columns * rows] }
    }

    fn take(&mut self, [left, top, right, bottom]: [f64; 4]) {
        let (from, to) = (square(left, self.columns - 1), square(right, self.columns - 1));
        for row in square(top, self.rows - 1)..=square(bottom, self.rows - 1) {
            let start = (row + 1) * (self.columns + 1) + 1;
            self.cells[start + from..=start + to].fill(1);
        }
    }

    fn own(&mut self, net: Option<usize>, room: [f64; 4]) {
        let net = net.map_or(SEVERAL, |net| net as u32);
        for at in self.squares(room) {
            let owner = &mut self.owners[at];
            *owner = if *owner == NOBODY || *owner == net { net } else { SEVERAL };
        }
    }

    /// Whether something of another net is closer than a square: then a number there would seem to belong to that.
    fn is_misleading(&self, net: usize, [left, top, right, bottom]: [f64; 4]) -> bool {
        let around = [left - STEP, top - STEP, right + STEP, bottom + STEP];
        self.squares(around).any(|at| self.owners[at] != NOBODY && self.owners[at] != net as u32)
    }

    fn squares(&self, [left, top, right, bottom]: [f64; 4]) -> impl Iterator<Item = usize> + use<> {
        let (from, to) = (square(left, self.columns - 1), square(right, self.columns - 1));
        let columns = self.columns;
        (square(top, self.rows - 1)..=square(bottom, self.rows - 1))
            .flat_map(move |row| (from..=to).map(move |at| row * columns + at))
    }

    fn sum(&mut self) {
        let wide = self.columns + 1;
        for at in wide + 1..self.cells.len() {
            if !at.is_multiple_of(wide) {
                self.cells[at] = self.cells[at] + self.cells[at - 1] + self.cells[at - wide] - self.cells[at - wide - 1];
            }
        }
    }

    fn is_free(&self, [left, top, right, bottom]: [f64; 4]) -> bool {
        let (wide, high) = (self.columns as f64 * STEP, self.rows as f64 * STEP);
        if left < 0.0 || top < 0.0 || right > wide || bottom > high {
            return false;
        }
        let (from, to) = (square(left, self.columns - 1), square(right, self.columns - 1) + 1);
        let (first, last) = (square(top, self.rows - 1), square(bottom, self.rows - 1) + 1);
        let at = |row: usize, column: usize| self.cells[row * (self.columns + 1) + column];
        at(last, to) + at(first, from) == at(last, from) + at(first, to)
    }
}

/// The straight pieces of paths that `Pen` wrote.
fn pieces(paints: &[Paint]) -> impl Iterator<Item = [Point; 2]> {
    paints.iter().filter(|paint| paint.width > 0.0).flat_map(|paint| crate::drawing::straight_pieces(&paint.d))
}

fn boxed([a, b]: [Point; 2], margin: f64) -> [f64; 4] {
    [a.x.min(b.x) - margin, a.y.min(b.y) - margin, a.x.max(b.x) + margin, a.y.max(b.y) + margin]
}

pub fn find(sheet: &mut SheetDrawing) {
    let mut taken = Taken::new(sheet.width, sheet.height);
    let labels = sheet.labels.iter().chain(sheet.boxes.iter().flat_map(|own| &own.pins));
    for label in labels.clone().filter(|label| label.kind != LabelKind::BoxPin) {
        taken.take(label.bounds);
    }
    for symbol in &sheet.symbols {
        taken.take(symbol.body);
        for pin in symbol.pins.iter().filter(|pin| !pin.hidden) {
            taken.take(boxed([Point::new(pin.x, pin.y), Point::new(pin.to[0], pin.to[1])], 0.1));
        }
    }
    sheet.boxes.iter().for_each(|own| taken.take(own.bounds));
    let of_symbols =
        sheet.symbols.iter().flat_map(|symbol| symbol.ink.texts.iter().chain(symbol.pins.iter().flat_map(|pin| &pin.ink.texts)));
    let of_boxes = sheet.boxes.iter().flat_map(|own| &own.ink.texts);
    for text in of_symbols
        .chain(of_boxes)
        .chain(&sheet.notes.texts)
        .chain(&sheet.frame.texts)
        .chain(labels.flat_map(|label| &label.ink.texts))
    {
        taken.take(text.bounds());
    }
    let drawn =
        sheet.notes.paints.iter().filter(|paint| paint.width > 0.0).flat_map(|paint| crate::drawing::straight_pieces(&paint.d));
    drawn.chain(pieces(&sheet.frame.paints)).for_each(|piece| taken.take(boxed(piece, 0.0)));
    for picture in &sheet.pictures {
        let (x, y) = (picture.width / 2.0, picture.height / 2.0);
        taken.take([picture.x - x, picture.y - y, picture.x + x, picture.y + y]);
    }
    // wires are asked about more finely: a number stands close to its own one
    for wire in &sheet.wires {
        for piece in pieces(&wire.paints) {
            taken.take(boxed(piece, 0.0));
            taken.own(wire.net, boxed(piece, 0.0));
        }
    }
    for label in sheet.labels.iter().filter(|label| label.kind != LabelKind::Directive) {
        taken.own(label.net, label.bounds);
    }
    for pin in sheet.symbols.iter().flat_map(|symbol| &symbol.pins).filter(|pin| !pin.hidden) {
        taken.own(pin.net, boxed([Point::new(pin.x, pin.y), Point::new(pin.to[0], pin.to[1])], 0.0));
    }
    taken.sum();
    sheet.spots = nets(sheet, &taken);
    let mut spots: Vec<[f64; 4]> =
        sheet.spots.iter().map(|spot| across(spot.x, spot.y, spot.width.min(LONG), spot.height, spot.upright)).collect();
    for symbol in sheet.symbols.iter_mut().filter(|symbol| !symbol.power) {
        symbol.spot = beside(symbol.body, symbol.bounds, &taken, &spots);
        spots.extend(symbol.spot.iter().map(|spot| across(spot.x, spot.y, spot.width, spot.height, false)));
    }
}

/// The box around a middle; `width` is along the text.
fn across(x: f64, y: f64, width: f64, height: f64, upright: bool) -> [f64; 4] {
    let (x_by, y_by) = if upright { (height / 2.0, width / 2.0) } else { (width / 2.0, height / 2.0) };
    [x - x_by, y - y_by, x + x_by, y + y_by]
}

/// Places for the nets of a sheet, the best ones of each first: beside a long free stretch of wire if there is one, above it rather
/// than below, else close to a label or a short wire.
fn nets(sheet: &SheetDrawing, taken: &Taken) -> Vec<NetSpot> {
    let mut found: Vec<(f64, NetSpot)> = Vec::new();
    for wire in sheet.wires.iter().filter(|wire| !wire.bus) {
        let Some(net) = wire.net else { continue };
        for piece in pieces(&wire.paints) {
            found.extend([-1.0, 1.0].into_iter().filter_map(|side| along(net, piece, side, taken)));
        }
    }
    found.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    let mut spots = Spots::default();
    for (_, spot) in found {
        spots.add(spot);
    }
    // nets without such a wire
    let mut anchors: Vec<(usize, [f64; 4])> = Vec::new();
    let mut add = |net: Option<usize>, room: [f64; 4]| anchors.extend(net.map(|net| (net, room)));
    for wire in sheet.wires.iter().filter(|wire| !wire.bus) {
        pieces(&wire.paints).for_each(|piece| add(wire.net, boxed(piece, 0.0)));
    }
    let labels = sheet.labels.iter().filter(|label| label.kind != LabelKind::Directive);
    labels.for_each(|label| add(label.net, label.bounds));
    for symbol in &sheet.symbols {
        for pin in symbol.pins.iter().filter(|pin| !pin.hidden) {
            add(pin.net, if symbol.power { symbol.bounds } else { [pin.x, pin.y, pin.x, pin.y] });
        }
    }
    for (net, room) in anchors {
        if !spots.nets.contains(&net)
            && let Some(spot) = close(net, room, taken, &spots.taken)
        {
            spots.add(spot);
        }
    }
    spots.all.sort_by_key(|spot| spot.net);
    spots.all
}

#[derive(Default)]
struct Spots {
    all: Vec<NetSpot>,
    taken: Vec<[f64; 4]>,
    nets: BTreeSet<usize>,
}

impl Spots {
    fn add(&mut self, spot: NetSpot) {
        let room = across(spot.x, spot.y, spot.width.min(LONG), spot.height, spot.upright);
        let is_near = |own: &NetSpot| own.net == spot.net && (own.x - spot.x).hypot(own.y - spot.y) < APART;
        if self.taken.iter().any(|other| overlap(room, *other)) || self.all.iter().any(is_near) {
            return;
        }
        self.taken.push(room);
        self.nets.insert(spot.net);
        self.all.push(spot);
    }
}

fn overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// The longest free stretch on one side of a wire, and how good it is.
fn along(net: usize, [a, b]: [Point; 2], side: f64, taken: &Taken) -> Option<(f64, NetSpot)> {
    let upright = (a.x - b.x).abs() < 1e-6;
    let long = (a.x - b.x).abs() + (a.y - b.y).abs();
    if !upright && (a.y - b.y).abs() > 1e-6 || long < LONG {
        return None;
    }
    let (from, to) = if upright { (a.y.min(b.y), a.y.max(b.y)) } else { (a.x.min(b.x), a.x.max(b.x)) };
    // the squares of the wire itself are taken, the number starts in the next ones
    let line = if upright { a.x } else { a.y };
    let near = if side < 0.0 { (line / STEP).floor() * STEP } else { ((line / STEP).floor() + 1.0) * STEP };
    let distance = (near - line).abs().max(GAP) + 0.01;
    let middle = line + side * (distance + HIGH / 2.0);
    let mut run: Option<(f64, f64)> = None;
    let mut widest: Option<(f64, f64)> = None;
    for step in 0..=((long / STEP) as usize).min(400) {
        let along = from + step as f64 * STEP;
        let (x, y) = if upright { (middle, along) } else { (along, middle) };
        let is_free = along <= to && taken.is_free(across(x, y, STEP / 2.0, HIGH, upright));
        run = is_free.then(|| run.map_or((along, along), |(start, _)| (start, along)));
        if let Some((start, end)) = run
            && widest.is_none_or(|(from, to)| end - start > to - from)
        {
            widest = run;
        }
    }
    let (start, end) = widest.filter(|(start, end)| end - start + STEP / 2.0 >= LONG)?;
    let (along, width) = (f64::midpoint(start, end), end - start + STEP / 2.0);
    // enough is enough; then reading from left to right and above the wire count
    let merit = width.min(3.0 * LONG) + if upright { 0.0 } else { LONG } + if side < 0.0 { LONG / 2.0 } else { 0.0 };
    let (x, y) = if upright { (middle, along) } else { (along, middle) };
    let at = shortened(if upright { [line, along] } else { [along, line] });
    Some((merit, NetSpot { net, x: short(x), y: short(y), width: short(width), height: HIGH, upright, at }))
}

/// The nearest free place around a label, a power symbol or a short wire.
fn close(net: usize, room: [f64; 4], taken: &Taken, others: &[[f64; 4]]) -> Option<NetSpot> {
    let [left, top, right, bottom] = room;
    let (middle_x, middle_y) = (f64::midpoint(left, right), f64::midpoint(top, bottom));
    let half = LONG / 2.0;
    let is_free = |own: [f64; 4]| taken.is_free(own) && !others.iter().any(|other| overlap(own, *other));
    let mut best: Option<(f64, f64, f64)> = None;
    let steps = || (0..=2 * FAR).map(|step| (step as f64 - FAR as f64) * STEP);
    for out in (0..=FAR).map(|step| GAP + step as f64 * STEP) {
        let above = steps().flat_map(|x| [(middle_x + x, top - out - HIGH / 2.0), (middle_x + x, bottom + out + HIGH / 2.0)]);
        let beside = steps().flat_map(|y| [(right + out + half, middle_y + y), (left - out - half, middle_y + y)]);
        for (x, y) in above.chain(beside) {
            let distance = (x - middle_x).abs() / 2.0 + (y - middle_y).abs();
            let own = across(x, y, LONG, HIGH, false);
            if best.is_none_or(|(nearest, ..)| distance < nearest) && is_free(own) && !taken.is_misleading(net, own) {
                best = Some((distance, x, y));
            }
        }
    }
    let (_, x, y) = best?;
    let at = shortened([x.clamp(left, right), y.clamp(top, bottom)]);
    Some(NetSpot { net, x: short(x), y: short(y), width: LONG, height: HIGH, upright: false, at })
}

/// The first free place around a symbol: to its right, to its left, below, above, and the same a little farther away.
fn beside(body: [f64; 4], bounds: [f64; 4], taken: &Taken, spots: &[[f64; 4]]) -> Option<PartSpot> {
    let is_free = |own: [f64; 4]| taken.is_free(own) && !spots.iter().any(|other| overlap(own, *other));
    let [left, top, right, bottom] = body;
    let (middle_x, middle_y) = (f64::midpoint(left, right), f64::midpoint(top, bottom));
    let rows: Vec<f64> = (0..=((bottom - top) / 2.0 / STEP) as usize + 6)
        .flat_map(|step| [step as f64, -(step as f64)])
        .map(|step| middle_y + step * STEP)
        .collect();
    for distance in [GAP, GAP + 2.0 * STEP, GAP + 4.0 * STEP, GAP + 8.0 * STEP] {
        let sides = rows.iter().flat_map(|y| {
            let half = LONG / 2.0;
            [(right + distance + half, *y, -1), (left - distance - half, *y, 1)]
        });
        let ends = [(middle_x, bounds[3] + distance + HIGH / 2.0, 0), (middle_x, bounds[1] - distance - HIGH / 2.0, 0)];
        for (x, y, side) in sides.chain(ends) {
            if is_free(across(x, y, LONG, HIGH, false)) {
                return Some(PartSpot { x: short(x), y: short(y), width: LONG, height: HIGH, side });
            }
        }
    }
    None
}

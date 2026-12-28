//! Free places on a sheet for what changes while the board runs: the voltage of a net at one of its wires, the current of a part
//! beside its symbol. They cover nothing that is drawn.
use super::{LabelKind, Paint, SheetDrawing, short, shortened};
use crate::geometry::Point;
use serde::Serialize;
use std::collections::BTreeMap;

/// Size of the squares that are free or not.
const STEP: f64 = 0.635;
/// Room for a number like "3.30 V" in the usual size of letters: along and across.
const LONG: f64 = 5.4;
const HIGH: f64 = 1.5;
/// Between a wire or a part and its number.
const GAP: f64 = 0.4;

/// A place beside a wire. The number reads along it, whichever way the wire goes: on a vertical one from below to above.
#[derive(Debug, Clone, Serialize)]
pub struct NetSpot {
    pub net: usize,
    /// The middle of the free space.
    pub x: f64,
    pub y: f64,
    /// How much is free.
    pub width: f64,
    pub height: f64,
    #[serde(skip_serializing_if = "super::is_false")]
    pub upright: bool,
    /// The point of the wire it stands at.
    pub at: [f64; 2],
}

/// A place beside a symbol, for a number that is read from left to right.
#[derive(Debug, Clone, Serialize)]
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
}

impl Taken {
    fn new(width: f64, height: f64) -> Self {
        // no paper is larger than a few metres
        let count = |length: f64| (length.clamp(0.0, 5000.0) / STEP).ceil() as usize + 1;
        let (columns, rows) = (count(width), count(height));
        Self { columns, rows, cells: vec![0; (columns + 1) * (rows + 1)] }
    }

    fn cell(&self, value: f64, most: usize) -> usize {
        ((value / STEP).floor().max(0.0) as usize).min(most)
    }

    fn take(&mut self, [left, top, right, bottom]: [f64; 4]) {
        let (from, to) = (self.cell(left, self.columns - 1), self.cell(right, self.columns - 1));
        for row in self.cell(top, self.rows - 1)..=self.cell(bottom, self.rows - 1) {
            let start = (row + 1) * (self.columns + 1) + 1;
            self.cells[start + from..=start + to].fill(1);
        }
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
        let (from, to) = (self.cell(left, self.columns - 1), self.cell(right, self.columns - 1) + 1);
        let (first, last) = (self.cell(top, self.rows - 1), self.cell(bottom, self.rows - 1) + 1);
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
        pieces(&wire.paints).for_each(|piece| taken.take(boxed(piece, 0.0)));
    }
    taken.sum();
    sheet.spots = nets(sheet, &taken);
    let spots: Vec<[f64; 4]> =
        sheet.spots.iter().map(|spot| across(spot.x, spot.y, spot.width, spot.height, spot.upright)).collect();
    for symbol in sheet.symbols.iter_mut().filter(|symbol| !symbol.power) {
        symbol.spot = beside(symbol.body, symbol.bounds, &taken, &spots);
    }
}

/// The box around a middle; `width` is along the text.
fn across(x: f64, y: f64, width: f64, height: f64, upright: bool) -> [f64; 4] {
    let (x_by, y_by) = if upright { (height / 2.0, width / 2.0) } else { (width / 2.0, height / 2.0) };
    [x - x_by, y - y_by, x + x_by, y + y_by]
}

/// The best place for every net: beside its longest free stretch of wire, above it rather than below.
fn nets(sheet: &SheetDrawing, taken: &Taken) -> Vec<NetSpot> {
    let mut best: BTreeMap<usize, (f64, NetSpot)> = BTreeMap::new();
    for wire in sheet.wires.iter().filter(|wire| !wire.bus) {
        let Some(net) = wire.net else { continue };
        for [a, b] in pieces(&wire.paints) {
            let upright = (a.x - b.x).abs() < 1e-6;
            if !upright && (a.y - b.y).abs() > 1e-6 {
                continue;
            }
            let long = (a.x - b.x).abs() + (a.y - b.y).abs();
            let (from, to) = if upright { (a.y.min(b.y), a.y.max(b.y)) } else { (a.x.min(b.x), a.x.max(b.x)) };
            for side in [-1.0, 1.0] {
                // the cells of the wire itself are taken, the number starts in the next ones
                let line = if upright { a.x } else { a.y };
                let near = if side < 0.0 { (line / STEP).floor() * STEP } else { ((line / STEP).floor() + 1.0) * STEP };
                let distance = (near - line).abs().max(GAP) + 0.01;
                let middle = line + side * (distance + HIGH / 2.0);
                let steps = ((long / STEP) as usize).min(400);
                let mut run: Option<(f64, f64)> = None;
                let mut widest: Option<(f64, f64)> = None;
                for step in 0..=steps {
                    let along = from + step as f64 * STEP;
                    let here = if upright { [middle, along] } else { [along, middle] };
                    let is_free = along <= to && taken.is_free(across(here[0], here[1], STEP / 2.0, HIGH, upright));
                    run = if is_free { Some(run.map_or((along, along), |(start, _)| (start, along))) } else { None };
                    if let Some((start, end)) = run
                        && widest.is_none_or(|(from, to)| end - start > to - from)
                    {
                        widest = run;
                    }
                }
                let Some((start, end)) = widest.filter(|(start, end)| end - start + STEP / 2.0 >= LONG) else { continue };
                let along = f64::midpoint(start, end);
                let width = end - start + STEP / 2.0;
                // enough is enough; then reading from left to right and above the wire count
                let merit = width.min(3.0 * LONG) + if upright { 0.0 } else { LONG } + if side < 0.0 { 0.5 } else { 0.0 };
                let (x, y) = if upright { (middle, along) } else { (along, middle) };
                let spot = NetSpot {
                    net,
                    x: short(x),
                    y: short(y),
                    width: short(width),
                    height: HIGH,
                    upright,
                    at: shortened(if upright { [line, along] } else { [along, line] }),
                };
                if best.get(&net).is_none_or(|(own, _)| merit > *own) {
                    best.insert(net, (merit, spot));
                }
            }
        }
    }
    best.into_values().map(|(_, spot)| spot).collect()
}

/// The first free place around a symbol: to its right, to its left, below, above, and the same a little farther away.
fn beside(body: [f64; 4], bounds: [f64; 4], taken: &Taken, spots: &[[f64; 4]]) -> Option<PartSpot> {
    let is_free = |own: [f64; 4]| {
        taken.is_free(own)
            && !spots.iter().any(|other| own[0] < other[2] && other[0] < own[2] && own[1] < other[3] && other[1] < own[3])
    };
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

//! What the board under and around a radio module does to the antenna on it. The antenna itself is not drawn on the board, so a stand-in takes its
//! place: a meandered inverted F that fills the same strip and is tuned with the board as the maker of the module wants it.
use super::find::{Antenna, Kind};
use super::mesh::{self, Barrel, Gap, Lines};
use super::sheets::{Driven, Sheets, Slab};
use crate::complex::Complex;
use crate::copper::Copper;
use crate::matter::MM;
use crate::method::Method;
use crate::value::{Unit, Value};
use kicad::layout::{Bounds, Point, Shape, Sheet};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Standing {
    /// The strip of the module with the antenna.
    pub width_mm: f64,
    pub height_mm: f64,
    /// Change of its resonance by what lies in the area that should be free, as a part of the frequency.
    pub shift: Value,
    /// Power that is lost by it, dB: worse match and heat in the copper and board around.
    pub loss: Value,
}

/// The module as seen from its antenna: across is x, out over the end is y, y = 0 where its ground ends.
struct Frame {
    origin: Point,
    /// Unit vectors on the board.
    across: Point,
    out: Point,
    width: f64,
    height: f64,
    /// From the antenna to the other end.
    length: f64,
}

/// Height of the module's own board over the one it sits on.
const MODULE_MM: f64 = 0.8;
/// What makers ask for around the antenna (Espressif, ESP Hardware Design Guidelines, positioning a module on a base board).
const CLEAR_MM: f64 = 15.0;

impl Frame {
    fn place(&self, p: Point) -> Point {
        Point::new(self.origin.x + self.across.x * p.x + self.out.x * p.y, self.origin.y + self.across.y * p.x + self.out.y * p.y)
    }

    fn seen(&self, p: Point) -> Point {
        let (x, y) = (p.x - self.origin.x, p.y - self.origin.y);
        Point::new(x * self.across.x + y * self.across.y, x * self.out.x + y * self.out.y)
    }

    /// The end of the module that stands out over its pads.
    fn of(copper: &Copper, part: usize) -> Option<Self> {
        const LEAST_MM: f64 = 3.0;
        const GROUND_BEYOND_PADS_MM: f64 = 1.0;
        let layout = copper.layout;
        let about = &layout.parts[part];
        let (into, back) = (|p: Point| p.rotated(-about.degrees), |p: Point| p.rotated(about.degrees));
        let span = |points: &mut dyn Iterator<Item = Point>| {
            points.map(|p| Bounds { min: into(p), max: into(p) }).reduce(Bounds::joined)
        };
        let fab = layout.drawings.iter().filter(|item| item.part == Some(part) && matches!(item.on, Sheet::Fab(_)));
        let body = span(&mut fab.flat_map(|item| item.shape.points().iter().copied()))
            .or_else(|| span(&mut about.courtyard.iter().flatten().flatten().copied()))?;
        let pads = span(&mut layout.pads_of(part).iter().filter_map(kicad::layout::Pad::bounds).flat_map(|b| [b.min, b.max]))?;
        let ends = [
            (body.max.x - pads.max.x, Point::new(1.0, 0.0)),
            (pads.min.x - body.min.x, Point::new(-1.0, 0.0)),
            (body.max.y - pads.max.y, Point::new(0.0, 1.0)),
            (pads.min.y - body.min.y, Point::new(0.0, -1.0)),
        ];
        let (beyond, out) = ends.into_iter().max_by(|a, b| a.0.total_cmp(&b.0)).filter(|(beyond, _)| *beyond > LEAST_MM)?;
        let height = beyond - GROUND_BEYOND_PADS_MM;
        let middle = body.min.middle(body.max);
        let (size_x, size_y) = (body.max.x - body.min.x, body.max.y - body.min.y);
        let (width, total) = if out.x == 0.0 { (size_x, size_y) } else { (size_y, size_x) };
        let origin = Point::new(middle.x + out.x * (total / 2.0 - height), middle.y + out.y * (total / 2.0 - height));
        let across = Point::new(-out.y, out.x);
        Some(Self { origin: back(origin), across: back(across), out: back(out), width, height, length: total - height })
    }
}

type Rect = [f64; 4];

/// An inverted F with its arm folded, cut off at a length of the arm.
struct StandIn {
    width: f64,
    height: f64,
    arm: f64,
}

const LINE_MM: f64 = 0.5;

impl StandIn {
    /// Middles of the short leg and of the feed.
    fn legs(&self) -> (f64, f64) {
        let left = -self.width / 2.0 + 0.8;
        (left, left + 2.5)
    }

    fn rects(&self) -> Vec<Rect> {
        let half = LINE_MM / 2.0;
        let (short, feed) = self.legs();
        let (top, low) = (self.height - 0.7, (self.height * 0.4).max(1.2));
        let bar = |a: Point, b: Point| [a.x.min(b.x) - half, a.y.min(b.y) - half, a.x.max(b.x) + half, a.y.max(b.y) + half];
        let mut rects = vec![
            bar(Point::new(short, -0.6), Point::new(short, top)),
            bar(Point::new(feed, -0.6), Point::new(feed, top)),
            bar(Point::new(short, top), Point::new(feed, top)),
        ];
        // out, down, out, up and so on until the length is used up; then along the outer edge
        let pitch: f64 = 1.25;
        let mut at = Point::new(feed, top);
        let mut left = self.arm;
        let mut step = 0;
        while left > 0.05 && at.x < self.width / 2.0 - 1.0 {
            let to = match step % 4 {
                0 | 2 => Point::new(at.x + pitch.min(left), at.y),
                1 => Point::new(at.x, at.y - (top - low).min(left)),
                _ => Point::new(at.x, at.y + (top - low).min(left)),
            };
            rects.push(bar(at, to));
            left -= at.distance(to);
            at = to;
            step += 1;
        }
        rects
    }
}

struct Site<'a, 'b> {
    copper: &'a Copper<'b>,
    frame: Frame,
    clear: &'a [Shape],
    /// The module sits on the back of the board.
    on_back: bool,
    /// Whether the board lies under the antenna.
    is_over_board: bool,
    board: Option<Shape>,
}

impl Site<'_, '_> {
    /// The stand-in with this length of its arm; `as_wanted` leaves away all copper in the area that should be free.
    fn sheets(&self, arm: f64, as_wanted: bool) -> Option<Sheets> {
        const REACH_MM: f64 = 45.0;
        let (copper, frame) = (self.copper, &self.frame);
        let stand_in = StandIn { width: frame.width, height: frame.height, arm };
        let rects = stand_in.rects();
        let foils = &copper.stack.foils;
        let deepest = foils.last()?.depth_mm - foils.first()?.depth_mm;
        let face = |layer: usize| usize::from(foils.len() > 1 && foils[layer].depth_mm - foils[0].depth_mm > deepest / 2.0);
        let area = |level: usize, p: Point| {
            let there = frame.place(p);
            let is_kept_free = as_wanted && self.is_wanted_free(p, there);
            !is_kept_free
                && (0..foils.len())
                    .filter(|layer| (face(*layer) == level) != self.on_back)
                    .any(|layer| copper.raster.net(layer, there).is_some())
        };
        let covers = |level: usize, p: Point| match level {
            0 => rects.iter().any(|r| p.x >= r[0] && p.x <= r[2] && p.y >= r[1] && p.y <= r[3]),
            1 => (p.x.abs() <= frame.width / 2.0 && (-frame.length..=0.0).contains(&p.y)) || area(0, p),
            _ => area(1, p),
        };
        let depths = if foils.len() > 1 { vec![-MODULE_MM, 0.0, deepest] } else { vec![-MODULE_MM, 0.0] };
        let sorted = |mut values: Vec<f64>| {
            values.sort_by(f64::total_cmp);
            values.dedup_by(|a, b| (*a - *b).abs() < 0.2);
            values
        };
        let half = frame.width / 2.0;
        let xs = rects.iter().flat_map(|r| [r[0], r[2]]).chain([-REACH_MM, -half, half, REACH_MM]).collect();
        let ys = rects
            .iter()
            .flat_map(|r| [r[1], r[3]])
            .chain([-frame.length - REACH_MM / 2.0, -frame.length, 0.0, REACH_MM / 2.0])
            .collect();
        let size = |out: f64| 2.0 + 0.6 * out.max(0.0);
        let lines = Lines {
            x: Lines::divided(&sorted(xs), |x| size(x.abs() - half)),
            y: Lines::divided(&sorted(ys), |y| size((y - frame.height).max(-y))),
        };
        let (short, feed) = stand_in.legs();
        let mut barrels = vec![Barrel { at: Point::new(short, -0.5), radius_mm: 0.15, from: 0, to: 1 }];
        if foils.len() > 1 {
            let vias = copper.layout.vias.iter().filter(|via| face(via.from) != face(via.to.min(foils.len() - 1)));
            barrels.extend(vias.map(|via| Barrel { at: frame.seen(via.at), radius_mm: via.drill / 2.0, from: 1, to: 2 }));
        }
        let gap = Gap { from: (1, Point::new(feed, -0.5)), to: (0, Point::new(feed, -0.5)) };
        let to = if self.is_over_board { deepest } else { 0.0 };
        let slab = Slab { from: -MODULE_MM * MM, to: to.max(0.0) * MM, er: 4.4, loss: 0.02 };
        let mut sheets = mesh::sheets(&lines, &depths, covers, &barrels, &[gap], Some(slab))?;
        let is_module = |p: Point| p.x.abs() < half && p.y < frame.height && p.y > -frame.length;
        let on_board = |p: Point| self.is_over_board && self.board.as_ref().is_none_or(|board| board.covers(frame.place(p)));
        sheets.without_board(|p| is_module(p) || on_board(p), |plate| (plate.z + MODULE_MM * MM).abs() < 1e-7);
        Some(sheets)
    }

    fn is_wanted_free(&self, seen: Point, there: Point) -> bool {
        let frame = &self.frame;
        let box_around = seen.y > 0.0 && seen.y < frame.height + CLEAR_MM && seen.x.abs() < frame.width / 2.0 + CLEAR_MM;
        box_around || self.clear.iter().any(|shape| shape.covers(there))
    }
}

fn swept(sheets: &Sheets, hertz: &[f64]) -> Option<Vec<Driven>> {
    sheets.sweep(hertz).into_iter().collect()
}

/// Where the impedance turns from inductive to capacitive or back at its largest resistance: a parallel resonance, as an inverted F has it.
fn resonance(points: &[Driven]) -> Option<f64> {
    // the conductance is least and the susceptance crosses zero upwards
    let part = |driven: &Driven| (Complex::from(1.0) / driven.impedance).im;
    let crossing = points.windows(2).find(|pair| part(&pair[0]) < 0.0 && part(&pair[1]) >= 0.0)?;
    let (a, b) = (part(&crossing[0]), part(&crossing[1]));
    Some(crossing[0].hertz + (crossing[1].hertz - crossing[0].hertz) * a / (a - b))
}

impl Copper<'_> {
    /// For a module with its own antenna, over a band. `None` for other antennas, and if the stand-in cannot be tuned.
    pub fn standing(&self, antenna: &Antenna, band: (f64, f64)) -> Option<Standing> {
        const TUNINGS: usize = 5;
        let (Kind::Module, Some(part)) = (&antenna.kind, antenna.part) else { return None };
        let frame = Frame::of(self, part)?;
        let board = self.layout.outline.first().map(|line| Shape::polygon(line.clone(), 0.0));
        let middle = frame.place(Point::new(0.0, frame.height / 2.0));
        let is_over_board = board.as_ref().is_none_or(|board| board.covers(middle));
        let (width_mm, height_mm) = (frame.width, frame.height);
        let site =
            Site { copper: self, frame, clear: &antenna.clear, on_back: self.layout.parts[part].back, is_over_board, board };
        let goal = f64::midpoint(band.0, band.1);
        // the arm that puts the resonance on the band
        let mut arm = 0.2 * crate::matter::LIGHT / goal / MM;
        let none = |value: f64, doubt: f64, unit| Value::between(value, value - doubt, value + doubt, unit, Method::StandIn);
        if site.sheets(arm, true)?.plates.len() == site.sheets(arm, false)?.plates.len() {
            // nothing lies in the area that should be free
            return Some(Standing {
                width_mm,
                height_mm,
                shift: none(0.0, 0.01, Unit::Ratio),
                loss: none(0.0, 0.5, Unit::Decibel),
            });
        }
        let sweep = |middle: f64| -> Vec<f64> { (0..8).map(|i| middle * (0.79 + 0.06 * f64::from(i))).collect() };
        let mut tuned = None;
        for _ in 0..TUNINGS {
            let points = swept(&site.sheets(arm, true)?, &sweep(goal))?;
            let Some(found) = resonance(&points) else {
                arm *= 0.9;
                continue;
            };
            tuned = Some((arm, found));
            if (found / goal - 1.0).abs() < 0.006 {
                break;
            }
            // the feed and the bar before it count too
            arm += (found / goal - 1.0) * (arm + 10.0);
        }
        let (arm, before) = tuned.filter(|(_, found)| (found / goal - 1.0).abs() < 0.03)?;
        let shares = [band.0, goal, band.1];
        let free = swept(&site.sheets(arm, true)?, &shares)?;
        let real = site.sheets(arm, false)?;
        let here = swept(&real, &shares)?;
        let after = resonance(&swept(&real, &sweep(0.95 * goal))?);
        // the module matches its antenna as it is on a board as wanted
        let own = free[1].impedance;
        let sent = |driven: &Driven| {
            let reflected = ((driven.impedance - own) / (driven.impedance + own.conjugate())).size().powi(2);
            (1.0 - reflected).max(1e-4) * driven.efficiency().max(1e-4)
        };
        let mean = |points: &[Driven]| points.iter().map(sent).sum::<f64>() / points.len() as f64;
        let loss = 10.0 * (mean(&free) / mean(&here)).log10();
        let shift = after.map_or(-0.24, |after| after / before - 1.0);
        let wide = |x: f64, floor: f64| (x * 0.4 - floor, x * 2.0 + floor);
        let (low, high) = wide(loss.max(0.0), 0.7);
        Some(Standing {
            width_mm,
            height_mm,
            shift: Value::between(
                shift,
                shift - 0.5 * shift.abs() - 0.01,
                shift + 0.5 * shift.abs() + 0.01,
                Unit::Ratio,
                Method::StandIn,
            ),
            loss: Value::between(loss, low.max(-1.0), high, Unit::Decibel, Method::StandIn),
        })
    }
}

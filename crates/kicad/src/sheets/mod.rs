//! The sheets of a schematic as paths and texts for an app to draw, and what everything on them is.
//!
//! Lengths are in millimetres from the top left corner of the sheet, paths in the language of SVG as those of `drawing`. Colours are left
//! to the app: a paint says what it is, and has a colour only if the file gives it one. Rules and sizes were learned from what `KiCad`
//! plots. Nothing here changes while a board runs.
mod frame;
mod ink;
mod labels;
mod looks;
mod notes;
mod picture;
mod spots;
mod symbols;

pub use picture::Picture;
pub use spots::{LONG, NetSpot, PartSpot};

use crate::font;
use crate::geometry::Point;
use crate::sch::Connected;
use crate::sch::design::Scope;
use crate::sexpr::{self, Node};
use anyhow::{Result, bail};
use ink::{Painter, Shape, Stroke};
use looks::{Classes, Looks};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

const MIL: f64 = 0.0254;
/// Lines of texts, pins and marks have this width, whatever the project says about others.
const PEN: f64 = 6.0 * MIL;

/// Red, green, blue, and how much of it is seen.
pub type Colour = [u8; 4];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Schematic {
    /// In the order of their page numbers.
    pub sheets: Vec<SheetDrawing>,
    /// Names of nets and buses, those of nets as in the netlist. Everything else refers to them by index.
    pub nets: Vec<String>,
    /// What is missing or was not understood.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// What it was read from.
    #[serde(skip)]
    pub files: Vec<PathBuf>,
}

/// One sheet. A page that is used several times is there several times, each with its own references and nets.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SheetDrawing {
    /// "/", or "/Power/USB/".
    pub path: String,
    /// What to call it: "USB", and for the first one its title or the name of the file.
    pub name: String,
    /// Its page number, which may be any text.
    pub page: String,
    /// The sheet it is drawn on as a box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    pub width: f64,
    pub height: f64,
    /// Border and title block.
    pub frame: Ink,
    /// Notes and other drawings without a meaning for the circuit.
    pub notes: Ink,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<Picture>,
    pub wires: Vec<WireDrawing>,
    pub labels: Vec<LabelDrawing>,
    pub symbols: Vec<SymbolDrawing>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub boxes: Vec<BoxDrawing>,
    /// Crosses at pins that are left open on purpose. A line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub no_connects: Vec<Paint>,
    /// Free places for the voltages of nets.
    pub spots: Vec<NetSpot>,
}

/// What a paint or a text is, for its colour. Draw the grounds first, then everything else in the order it is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Fills symbols.
    Ground,
    /// Fills boxes that stand for sheets.
    BoxGround,
    Wire,
    Bus,
    Junction,
    NoConnect,
    Label,
    GlobalLabel,
    HierarchicalLabel,
    /// Says something about a net, for example its class.
    Directive,
    /// Lines and texts of a symbol.
    Body,
    Pin,
    PinName,
    PinNumber,
    Reference,
    Value,
    Field,
    /// Border of a box, its name, its file, its pins and other texts.
    Box,
    BoxName,
    BoxFile,
    BoxPin,
    BoxField,
    Note,
    /// Border of an area with rules of its own.
    Area,
    Frame,
    /// The cross over a part that is not fitted.
    NotFitted,
}

impl Role {
    pub fn is_ground(self) -> bool {
        matches!(self, Self::Ground | Self::BoxGround)
    }
}

/// Lines or areas that look the same. Lines have round ends.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paint {
    pub role: Role,
    /// Only if the file or the project says one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<Colour>,
    /// Of a line. 0 for an area: fill it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub width: f64,
    pub d: String,
}

/// A text, to be written with any font, or with the strokes of ours.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Text {
    /// As shown, with `~{...}` for a line over it and `_{...}`, `^{...}` for low and high letters. May have several lines.
    pub text: String,
    pub role: Role,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<Colour>,
    pub x: f64,
    pub y: f64,
    /// Size of a capital letter.
    pub high: f64,
    pub wide: f64,
    /// Reads from below to above instead of from left to right.
    #[serde(default, skip_serializing_if = "is_false")]
    pub upright: bool,
    /// Which part of it is at its place: -1, 0 and 1 for left, middle and right, and for top, middle and bottom, as it is read.
    pub side: [i8; 2],
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub italic: bool,
    /// Width of its strokes.
    pub pen: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ink {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paints: Vec<Paint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<Text>,
}

/// All wires of a net on a sheet, or all parts of a bus, with their junctions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WireDrawing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<usize>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bus: bool,
    pub paints: Vec<Paint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelKind {
    Local,
    Global,
    Hierarchical,
    Directive,
    /// At a box, where a net goes into its sheet.
    BoxPin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LabelDrawing {
    pub kind: LabelKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<usize>,
    /// Where it is connected.
    pub x: f64,
    pub y: f64,
    /// Left, top, right, bottom.
    pub bounds: [f64; 4],
    pub ink: Ink,
}

/// A part, a unit of it, or a power symbol.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SymbolDrawing {
    #[serde(rename = "ref")]
    pub reference: String,
    /// "A", if the part has several.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    pub value: String,
    /// It names a net, or is a drawing aid, and is no part.
    #[serde(default, skip_serializing_if = "is_false")]
    pub power: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub not_fitted: bool,
    pub x: f64,
    pub y: f64,
    /// Around its drawing: left, top, right, bottom.
    pub body: [f64; 4],
    /// The same with its pins.
    pub bounds: [f64; 4],
    pub ink: Ink,
    pub pins: Vec<PinDrawing>,
    /// A free place beside it, for a current.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot: Option<PartSpot>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PinDrawing {
    /// Usually one.
    pub pads: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<usize>,
    /// Where it is connected.
    pub x: f64,
    pub y: f64,
    /// Where it meets the body.
    pub to: [f64; 2],
    /// Nothing of it is drawn, but it is there.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    pub ink: Ink,
}

/// The box that stands for another sheet.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BoxDrawing {
    /// Index of that sheet; its file may be missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<usize>,
    pub name: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub not_fitted: bool,
    pub bounds: [f64; 4],
    pub ink: Ink,
    pub pins: Vec<LabelDrawing>,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde asks this way")]
fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde asks this way")]
fn is_false(value: &bool) -> bool {
    !*value
}

/// Without digits nobody needs: a tenth of a micrometre is what `KiCad` counts in.
fn short(value: f64) -> f64 {
    let rounded = (value * 10_000.0).round() / 10_000.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn shortened<const N: usize>(values: [f64; N]) -> [f64; N] {
    values.map(short)
}

/// Left, top, right, bottom of some points.
fn around(points: impl IntoIterator<Item = Point>) -> Option<[f64; 4]> {
    points.into_iter().fold(None, |all: Option<[f64; 4]>, p| {
        let [left, top, right, bottom] = all.unwrap_or([p.x, p.y, p.x, p.y]);
        Some([left.min(p.x), top.min(p.y), right.max(p.x), bottom.max(p.y)])
    })
}

fn joined(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

impl Text {
    /// The text as lines on the sheet, `pen` wide with round ends.
    pub fn strokes(&self) -> Vec<Vec<[f64; 2]>> {
        let style =
            font::Style { size: (self.wide, self.high), side: (self.side[0], self.side[1]), italic: self.italic, pen: self.pen };
        let place = |p: Point| if self.upright { [self.x + p.y, self.y - p.x] } else { [self.x + p.x, self.y + p.y] };
        font::write(&self.text, style).into_iter().map(|stroke| stroke.into_iter().map(place).collect()).collect()
    }

    /// Whether our strokes have all its letters. Chinese ones, for example, are missing.
    pub fn has_strokes(&self) -> bool {
        font::knows(&self.text)
    }

    /// Left, top, right and bottom of the space it takes.
    pub fn bounds(&self) -> [f64; 4] {
        let lines = self.text.split('\n').count().max(1);
        let wide = self.text.split('\n').map(font::width).fold(0.0, f64::max) * self.wide;
        let high = self.high * (1.0 + font::LINE * (lines - 1) as f64);
        let from = |side: i8, length: f64| match side {
            ..0 => 0.0,
            0 => -length / 2.0,
            1.. => -length,
        };
        let (along, down) = (from(self.side[0], wide), from(self.side[1], high));
        let [a, b] = [(along, down), (along + wide, down + high)].map(|(x, y)| if self.upright { (y, -x) } else { (x, y) });
        [self.x + a.0.min(b.0), self.y + a.1.min(b.1), self.x + a.0.max(b.0), self.y + a.1.max(b.1)]
    }

    /// Without the brackets that set letters high, low or under a line.
    pub fn plain(&self) -> String {
        plain(&self.text)
    }
}

fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(letter) = rest.chars().next() {
        if let Some((_, inner, after)) = font::marked(rest) {
            out.push_str(&plain(inner));
            rest = after;
        } else {
            out.push(letter);
            rest = &rest[letter.len_utf8()..];
        }
    }
    out
}

impl Ink {
    fn bounds(&self) -> Option<[f64; 4]> {
        self.texts.iter().map(Text::bounds).reduce(joined)
    }
}

/// Reads and draws a `.kicad_sch` with all its sheets, as it is or in one of its design variants.
pub fn draw_schematic(schematic: &Path, variant: Option<&str>) -> Result<Schematic> {
    let connected = Connected::load(schematic, variant)?;
    let looks = Looks::of(&connected.design.project);
    let names: BTreeSet<&str> = connected.names.iter().flatten().map(String::as_str).collect();
    let numbers: HashMap<&str, usize> = names.iter().enumerate().map(|(index, name)| (*name, index)).collect();
    let nets: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    let nets_of: Vec<Option<usize>> = connected.names.iter().map(|name| Some(numbers[name.as_deref()?])).collect();
    let mut notes = connected.design.notes.clone();
    // a file is read once, however often it is shown
    let trees: Vec<_> = connected.design.files.iter().map(|file| sexpr::parse(&file.text)).collect::<Result<_>>()?;
    let drafts: Vec<Draft> =
        (0..connected.design.sheets.len()).map(|sheet| Draft::new(&connected, sheet, &trees, &nets_of, &looks)).collect();
    let mut said = HashMap::new();
    for draft in &drafts {
        draft.say_classes(&mut said);
    }
    let pages = labels::pages_of_global_labels(&drafts);
    // sheets that follow each other are often alike, so everybody gets some from everywhere
    let draw = |first: usize, step: usize| -> Vec<(usize, SheetDrawing, Vec<String>)> {
        let mut classes = Classes::new(&looks, said.clone());
        let each = drafts.iter().enumerate().skip(first).step_by(step).map(|(index, draft)| {
            let mut notes = Vec::new();
            let mut sheet = draft.draw(&mut classes, &nets, &pages, &mut notes);
            spots::find(&mut sheet);
            (index, sheet, notes)
        });
        each.collect()
    };
    let hands = std::thread::available_parallelism().map_or(1, usize::from).min(8).min(drafts.len() / 2).max(1);
    let mut drawn = if hands == 1 {
        draw(0, 1)
    } else {
        host::thread::scope(|scope| {
            let draw = &draw;
            let work: Vec<_> = (0..hands).map(|hand| scope.spawn(move || draw(hand, hands))).collect();
            work.into_iter().flat_map(|own| own.join().unwrap_or_default()).collect()
        })
    };
    if drawn.len() < drafts.len() {
        bail!("the sheets could not be drawn: this is a mistake in BoardSim");
    }
    drawn.sort_by_key(|(index, ..)| *index);
    let mut sheets = Vec::with_capacity(drawn.len());
    for (_, sheet, own) in drawn {
        sheets.push(sheet);
        // the same file may be missing for all of them
        for note in own {
            if !notes.contains(&note) {
                notes.push(note);
            }
        }
    }
    let files = connected.design.files.iter().map(|file| file.path.clone()).collect();
    Ok(Schematic { sheets, nets, notes, files })
}

/// A sheet that is being drawn.
struct Draft<'a> {
    connected: &'a Connected,
    sheet: usize,
    looks: &'a Looks,
    root: Node<'a>,
    /// Net of each island of this sheet.
    nets: &'a [Option<usize>],
}

/// What the wires on an island look like, by its net.
type WireKey = (Option<usize>, bool);

impl<'a> Draft<'a> {
    fn new(
        connected: &'a Connected,
        sheet: usize,
        trees: &'a [sexpr::Tree<'a>],
        nets: &'a [Option<usize>],
        looks: &'a Looks,
    ) -> Self {
        let first = connected.places[sheet].0;
        let next = connected.places.get(sheet + 1).map_or(nets.len(), |(next, _)| *next);
        let root = trees[connected.design.sheets[sheet].page].root();
        Self { connected, sheet, looks, root, nets: &nets[first..next] }
    }

    fn net(&self, island: Option<&usize>) -> Option<usize> {
        self.nets.get(*island?).copied().flatten()
    }

    fn is_bus(&self, island: Option<&usize>) -> bool {
        let first = self.connected.places[self.sheet].0;
        island.is_some_and(|island| self.connected.islands[first + island].bus.is_some())
    }

    /// With variables replaced, as it is on this sheet.
    fn shown(&self, text: &str) -> String {
        self.connected.design.shown(Scope::Sheet(self.sheet), text)
    }

    fn draw(&self, classes: &mut Classes, nets: &[String], pages: &labels::Pages, notes: &mut Vec<String>) -> SheetDrawing {
        let design = &self.connected.design;
        let place = &design.sheets[self.sheet];
        let page = &design.pages[place.page];
        let title = page.title.get("TITLE").map(|title| self.shown(title)).filter(|title| !title.trim().is_empty());
        let file = || design.files[place.page].path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let last = place.name.trim_matches('/').rsplit('/').next().filter(|name| !name.is_empty());
        let (width, height) = frame::size(self.root);
        let mut sheet = SheetDrawing {
            path: place.name.clone(),
            name: last.map(crate::sch::unescape).or(title).unwrap_or_else(file),
            page: place.number.clone(),
            parent: place.parent,
            width: short(width),
            height: short(height),
            ..SheetDrawing::default()
        };
        sheet.frame = self.frame(width, height, notes);
        sheet.wires = self.wires(classes, nets);
        self.draw_notes(&mut sheet, notes);
        self.draw_labels(&mut sheet, classes, nets, pages);
        self.draw_boxes(&mut sheet, classes, nets);
        self.draw_symbols(&mut sheet);
        sheet
    }

    /// Wires, buses, what connects them, and junctions, by net.
    fn wires(&self, classes: &mut Classes, nets: &[String]) -> Vec<WireDrawing> {
        let places = &self.connected.places[self.sheet].1;
        let mut order: Vec<WireKey> = Vec::new();
        let mut painters: HashMap<WireKey, Painter> = HashMap::new();
        let mut next = [places.wires.iter(), places.buses.iter(), places.entries.iter(), places.junctions.iter()];
        for node in self.root.args().filter(|node| node.is_list()) {
            let kind = match node.name() {
                "wire" => 0,
                "bus" => 1,
                "bus_entry" => 2,
                "junction" => 3,
                _ => continue,
            };
            let island = next[kind].next();
            let is_bus = kind == 1 || self.is_bus(island);
            let net = self.net(island);
            let class = classes.of(net, nets);
            let painter = painters.entry((net, is_bus)).or_insert_with(|| {
                order.push((net, is_bus));
                Painter::new(self.looks)
            });
            let stroke = Stroke::of(node);
            let role = if is_bus { Role::Bus } else { Role::Wire };
            let class_width = if is_bus { class.bus.unwrap_or(12.0 * MIL) } else { class.wire.unwrap_or(PEN) };
            if kind == 3 {
                let own = node.child("color").and_then(ink::colour);
                let diameter = node.child("diameter").and_then(|diameter| diameter.number(0)).filter(|size| *size > 0.0);
                let diameter = diameter.unwrap_or(self.looks.junction);
                if let Some(at) = node.child("at").and_then(ink::point).filter(|_| diameter > 0.0) {
                    let radius = diameter.max(class.wire.unwrap_or(PEN) * 1.7) / 2.0;
                    painter.area(Role::Junction, own.or(class.colour), &Shape::Circle(at, radius));
                }
                continue;
            }
            let points: Vec<Point> = if kind == 2 {
                let (Some(at), Some(size)) = (node.child("at").and_then(ink::point), node.child("size").and_then(ink::point))
                else {
                    continue;
                };
                vec![at, at.offset(size)]
            } else {
                node.child("pts").into_iter().flat_map(|points| points.children("xy")).filter_map(ink::point).collect()
            };
            let (colour, dash) = (stroke.colour.or(class.colour), stroke.dash.or(class.dash).unwrap_or_default());
            painter.stroke(role, colour, stroke.width.unwrap_or(class_width), dash, &Shape::Line(points));
        }
        order
            .into_iter()
            .filter_map(|key| Some(WireDrawing { net: key.0, bus: key.1, paints: painters.remove(&key)?.finish() }))
            .filter(|wire| !wire.paints.is_empty())
            .collect()
    }
}

/// Texts are read from the left or from below, never upside down.
fn is_upright(node: Node) -> bool {
    let degrees = node.child("at").and_then(|at| at.number(2)).unwrap_or(0.0);
    matches!(degrees.rem_euclid(180.0) as i32, 45..135)
}

impl Text {
    fn shorten(&mut self) {
        for value in [&mut self.x, &mut self.y, &mut self.high, &mut self.wide, &mut self.pen] {
            *value = short(*value);
        }
    }
}

#[cfg(test)]
mod tests;

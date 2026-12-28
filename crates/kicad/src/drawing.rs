//! The board as paths for a page to draw: copper, holes, silkscreen, and every part and pad by itself, to be clicked.
//!
//! Paths are in the language of SVG, in millimetres from the top left corner of the board, both sides seen from the front.
//! They are written with short relative steps, because a ground plane has thousands of corners.
use crate::font;
use crate::geometry::Point;
use crate::pcb::{Outline, Place, outline, pad_shapes, point};
use crate::sexpr::{self, Node};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Rounding, in millimetres. A pad needs a finer one than a plane or a logo.
const FINE: f64 = 0.001;
const COARSE: f64 = 0.01;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Drawing {
    pub width: f64,
    pub height: f64,
    /// The top left corner in the coordinates of the board file.
    pub origin: [f64; 2],
    /// The board's edge and its cut-outs: fill it by the even-odd rule.
    pub outline: String,
    pub front: Side,
    pub back: Side,
    /// Drilled holes, on both sides. Fill it.
    pub holes: String,
    pub parts: Vec<PartDrawing>,
}

/// Lines have round ends.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Side {
    pub copper: Vec<NetCopper>,
    /// Silkscreen lines and texts by their width.
    pub silk: Vec<(f64, String)>,
    /// Silkscreen areas. Fill it.
    pub silk_areas: String,
    /// Colours of solder mask and silkscreen if the board file says them: a name of `KiCad`'s, or "#RRGGBBAA".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_colour: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silk_colour: Option<String>,
}

/// The copper of a net on one side, without its pads.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NetCopper {
    /// As written in the board file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    /// Areas. Fill it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub zones: String,
    /// Tracks, arcs and vias by their width.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<(f64, String)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PartDrawing {
    #[serde(rename = "ref")]
    pub reference: String,
    pub value: String,
    pub back: bool,
    pub x: f64,
    pub y: f64,
    /// How far its footprint is turned.
    #[serde(skip)]
    pub degrees: f64,
    /// A box as the part is turned, around its body on the fabrication layer and its pads. Without that drawing it is the
    /// courtyard, which may be much larger: it keeps the space at an antenna free. Fill it.
    pub body: String,
    /// Left, top, right and bottom of that.
    pub bounds: [f64; 4],
    /// The same around everything that its footprint draws, on the silkscreen too: a display or a connector may stand out far.
    pub reach: [f64; 4],
    /// Its reference where that is printed on the silkscreen, which leaves it out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<Mark>,
    pub pads: Vec<PadDrawing>,
}

/// Lines with round ends.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Mark {
    pub back: bool,
    pub width: f64,
    /// Of its letters.
    pub height: f64,
    pub d: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PadDrawing {
    pub number: String,
    /// As written in the board file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    pub x: f64,
    pub y: f64,
    /// Fill it.
    pub d: String,
    pub front: bool,
    pub back: bool,
}

/// Reads and draws a `.kicad_pcb`.
pub fn draw(pcb: &Path) -> Result<Drawing> {
    let bytes = host::fs::read(pcb).with_context(|| format!("cannot read {}", pcb.display()))?;
    Drawing::parse(&String::from_utf8_lossy(&bytes)).with_context(|| format!("cannot understand {}", pcb.display()))
}

/// Writes a path.
#[derive(Debug, Clone, Default)]
pub(crate) struct Pen {
    pub out: String,
    origin: Point,
    /// Steps per millimetre.
    steps: f64,
    /// Decimals of one step.
    decimals: u32,
    at: Option<(i64, i64)>,
}

impl Pen {
    /// For drawings that start at 0.
    pub fn fine() -> Self {
        Self::new([0.0, 0.0], FINE)
    }

    fn new(origin: [f64; 2], rounding: f64) -> Self {
        let decimals = if rounding == FINE { 3 } else { 2 };
        Self { origin: Point::new(origin[0], origin[1]), steps: 1.0 / rounding, decimals, ..Self::default() }
    }

    fn step(&self, p: Point) -> (i64, i64) {
        (((p.x - self.origin.x) * self.steps).round() as i64, ((p.y - self.origin.y) * self.steps).round() as i64)
    }

    /// ".5", "-1.25", "3", with a space before it where it could run into the last one.
    fn number(&mut self, value: i64) {
        let scale = 10_i64.pow(self.decimals);
        if value >= 0 && self.out.ends_with(|c: char| c.is_ascii_digit() || c == '.') {
            self.out.push(' ');
        }
        if value < 0 {
            self.out.push('-');
        }
        let (whole, mut rest) = (value.abs() / scale, value.abs() % scale);
        if whole > 0 || rest == 0 {
            self.digits(whole, 1);
        }
        if rest > 0 {
            let mut decimals = self.decimals as usize;
            while rest % 10 == 0 {
                rest /= 10;
                decimals -= 1;
            }
            self.out.push('.');
            self.digits(rest, decimals);
        }
    }

    /// This is most of the work of a drawing, so it takes no detour through `format!`.
    fn digits(&mut self, mut value: i64, at_least: usize) {
        let mut digits = [b'0'; 20];
        let mut start = digits.len();
        while value > 0 || digits.len() - start < at_least {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        self.out.extend(digits[start..].iter().map(|digit| char::from(*digit)));
    }

    fn command(&mut self, name: char, values: &[i64]) {
        self.out.push(name);
        for value in values {
            self.number(*value);
        }
    }

    fn move_to(&mut self, p: Point) {
        let to = self.step(p);
        if self.at != Some(to) {
            self.command('M', &[to.0, to.1]);
            self.at = Some(to);
        }
    }

    fn line_to(&mut self, p: Point) {
        let to = self.step(p);
        let from = self.at.unwrap_or(to);
        match (to.0 - from.0, to.1 - from.1) {
            (0, 0) => return,
            (x, 0) => self.command('h', &[x]),
            (0, y) => self.command('v', &[y]),
            (x, y) => self.command('l', &[x, y]),
        }
        self.at = Some(to);
    }

    fn close(&mut self) {
        self.out.push('z');
        // the next one starts elsewhere, whatever its first point
        self.at = None;
    }

    pub fn line(&mut self, points: impl IntoIterator<Item = Point>, closed: bool) {
        let mut points = points.into_iter();
        let Some(first) = points.next() else { return };
        if closed {
            self.at = None; // it closes to where it begins, not to where the line before it began
        }
        self.move_to(first);
        let start = self.out.len();
        points.for_each(|p| self.line_to(p));
        if self.out.len() == start {
            self.out.push_str("h0"); // a dot
        }
        if closed {
            self.close();
        }
    }

    fn arc_to(&mut self, radius: f64, p: Point) {
        let (to, radius) = (self.step(p), (radius * self.steps).round() as i64);
        let from = self.at.unwrap_or(to);
        self.command('a', &[radius, radius]);
        self.out.push_str(" 0 0 1");
        self.number(to.0 - from.0);
        self.number(to.1 - from.1);
        self.at = Some(to);
    }

    pub fn circle(&mut self, centre: Point, radius: f64) {
        self.swollen(&[centre], radius);
    }

    /// From `start` through `mid` to `end`. It is written clockwise whichever way it goes.
    pub fn arc(&mut self, start: Point, mid: Point, end: Point) {
        let mut points = crate::geometry::arc(start, mid, end);
        let turn = (mid.x - start.x) * (end.y - mid.y) - (mid.y - start.y) * (end.x - mid.x);
        if points.len() < 4 || turn.abs() < 1e-9 {
            return self.line([start, mid, end], false);
        }
        let sides = [(start, mid), (mid, end), (end, start)].map(|(a, b)| (a.x - b.x).hypot(a.y - b.y));
        let radius = sides[0] * sides[1] * sides[2] / (2.0 * turn.abs());
        if turn < 0.0 {
            points.reverse();
        }
        self.move_to(points[0]);
        self.arc_to(radius, points[points.len() / 2]);
        self.arc_to(radius, points[points.len() - 1]);
    }

    /// An area with everything nearer than `radius` to it: a pad with round corners, an oval, a circle.
    fn swollen(&mut self, points: &[Point], radius: f64) {
        if radius <= 0.0 {
            return self.line(points.iter().copied(), true);
        }
        let mut points = points.to_vec();
        points.dedup_by(|a, b| (a.x - b.x).hypot(a.y - b.y) < FINE);
        while points.len() > 1
            && (points[0].x - points[points.len() - 1].x).hypot(points[0].y - points[points.len() - 1].y) < FINE
        {
            points.pop();
        }
        let area: f64 = (0..points.len()).map(|i| cross(points[i], points[(i + 1) % points.len()])).sum();
        if area < 0.0 {
            points.reverse(); // clockwise on the screen
        }
        let count = points.len();
        let Some(first) = points.first().copied() else { return };
        self.at = None;
        if count == 1 {
            self.move_to(Point::new(first.x - radius, first.y));
            self.arc_to(radius, Point::new(first.x + radius, first.y));
            self.arc_to(radius, Point::new(first.x - radius, first.y));
            return self.close();
        }
        for index in 0..count {
            let (a, b) = (points[index], points[(index + 1) % count]);
            let length = (b.x - a.x).hypot(b.y - a.y);
            let aside = Point::new((b.y - a.y) / length * radius, (a.x - b.x) / length * radius);
            if index == 0 {
                self.move_to(a.offset(aside));
            } else {
                self.arc_to(radius, a.offset(aside));
            }
            self.line_to(b.offset(aside));
        }
        let (a, b) = (points[0], points[1]);
        let length = (b.x - a.x).hypot(b.y - a.y);
        self.arc_to(radius, a.offset(Point::new((b.y - a.y) / length * radius, (a.x - b.x) / length * radius)));
        self.close();
    }
}

/// The lines and arcs of a path that `Pen` wrote: whether it is an arc, and its ends.
fn pieces(path: &str) -> impl Iterator<Item = (bool, [Point; 2])> {
    let mut rest = path;
    let mut at = Point::new(0.0, 0.0);
    let mut start = at;
    std::iter::from_fn(move || {
        loop {
            let command = rest.chars().next()?;
            let end = rest[1..].find(|c: char| c.is_ascii_alphabetic()).map_or(rest.len(), |end| end + 1);
            let mut numbers = numbers(&rest[1..end]);
            rest = &rest[end..];
            let from = at;
            let mut next = || numbers.next().unwrap_or(0.0);
            match command {
                'M' => {
                    at = Point::new(next(), next());
                    start = at;
                }
                'h' => at.x += next(),
                'v' => at.y += next(),
                'l' => at = at.offset(Point::new(next(), next())),
                'a' => {
                    // before the way to its end stand two radii, an angle and two switches
                    (0..5).for_each(|_| _ = next());
                    at = at.offset(Point::new(next(), next()));
                    return Some((true, [from, at]));
                }
                _ => at = start,
            }
            // a circle is closed already
            let is_drawn = matches!(command, 'h' | 'v' | 'l') || command == 'z' && from.distance(at) > 1e-6;
            if is_drawn {
                return Some((false, [from, at]));
            }
        }
    })
}

/// The straight lines of a path that `Pen` wrote.
pub(crate) fn straight_pieces(path: &str) -> impl Iterator<Item = [Point; 2]> {
    pieces(path).filter(|(is_arc, _)| !is_arc).map(|(_, ends)| ends)
}

/// Where the arcs of a path begin and end.
#[cfg(test)]
pub(crate) fn arc_ends(path: &str) -> impl Iterator<Item = Point> {
    pieces(path).filter(|(is_arc, _)| *is_arc).flat_map(|(_, ends)| ends)
}

/// ".5-1.25 3" are three numbers.
fn numbers(text: &str) -> impl Iterator<Item = f64> {
    let mut rest = text;
    std::iter::from_fn(move || {
        rest = rest.trim_start();
        let mut dots = 0;
        let end = rest.char_indices().position(|(at, c)| {
            dots += usize::from(c == '.');
            !(c.is_ascii_digit() || c == '.' && dots < 2 || c == '-' && at == 0)
        });
        let (number, after) = rest.split_at(end.unwrap_or(rest.len()));
        rest = after;
        number.parse().ok()
    })
}

fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - b.x * a.y
}

/// Lines by their width, in steps of a micrometre.
type Lines = BTreeMap<u32, Pen>;

/// One side of the board while it is drawn.
struct Paint<'a> {
    origin: [f64; 2],
    /// Areas and lines by net; "" for copper that has none.
    copper: BTreeMap<&'a str, (Pen, Lines)>,
    silk: Lines,
    silk_areas: Pen,
}

impl<'a> Paint<'a> {
    fn new(origin: [f64; 2]) -> Self {
        Self { origin, copper: BTreeMap::new(), silk: Lines::new(), silk_areas: Pen::new(origin, COARSE) }
    }

    fn net(&mut self, net: &'a str) -> &mut (Pen, Lines) {
        self.copper.entry(net).or_insert_with(|| (Pen::new(self.origin, COARSE), Lines::new()))
    }

    fn finish(self) -> Side {
        let lines = |lines: Lines| lines.into_iter().map(|(width, pen)| (f64::from(width) / 1000.0, pen.out)).collect();
        let copper = self.copper.into_iter().map(|(net, (zones, tracks))| NetCopper {
            net: Some(net.to_owned()).filter(|net| !net.is_empty()),
            zones: zones.out,
            tracks: lines(tracks),
        });
        Side { copper: copper.collect(), silk: lines(self.silk), silk_areas: self.silk_areas.out, ..Side::default() }
    }
}

fn line(lines: &mut Lines, origin: [f64; 2], width: f64, points: impl IntoIterator<Item = Point>) {
    lines.entry((width * 1000.0).round() as u32).or_insert_with(|| Pen::new(origin, FINE)).line(points, false);
}

/// Left, top, right and bottom.
pub(crate) fn extent(points: impl Iterator<Item = Point>) -> Option<[f64; 4]> {
    points.fold(None, |sum: Option<[f64; 4]>, p| {
        let [left, top, right, bottom] = sum.unwrap_or([p.x, p.y, p.x, p.y]);
        Some([left.min(p.x), top.min(p.y), right.max(p.x), bottom.max(p.y)])
    })
}

/// Joins lines that meet into longer ones, and closed ones where they come back to their start.
pub fn chained(lines: Vec<Vec<Point>>) -> Vec<Vec<Point>> {
    // KiCad lets the ends of an outline miss each other by this much
    chained_within(lines, 0.01)
}

/// The same for ends that miss each other by more.
pub fn chained_within(mut lines: Vec<Vec<Point>>, gap: f64) -> Vec<Vec<Point>> {
    let away = |a: Option<&Point>, b: Option<&Point>| a.zip(b).map_or(f64::INFINITY, |(a, b)| (a.x - b.x).hypot(a.y - b.y));
    let length = |line: &[Point]| line.windows(2).map(|ends| (ends[0].x - ends[1].x).hypot(ends[0].y - ends[1].y)).sum::<f64>();
    // points that somebody has drawn as lines join nothing
    lines.retain(|line| length(line) > 1e-4);
    let mut chains = Vec::new();
    while let Some(mut chain) = lines.pop() {
        // drawn curves have pieces shorter than the gap: they come back to their start only after some way, of several ends the
        // nearest is meant, and as long as one is nearer than the start it is not closed
        loop {
            let back = away(chain.first(), chain.last());
            let is_closed = back < gap && chain.len() >= 3 && length(&chain) >= 4.0 * gap;
            let gap = if is_closed { back - 1e-6 } else { gap };
            let far = |line: &Vec<Point>| away(line.first(), chain.last()).min(away(line.last(), chain.last()));
            let next = lines.iter().map(far).enumerate().filter(|(_, far)| *far < gap).min_by(|a, b| a.1.total_cmp(&b.1));
            let Some(mut next) = next.map(|(index, _)| lines.swap_remove(index)) else { break };
            if away(next.first(), chain.last()) > away(next.last(), chain.last()) {
                next.reverse();
            }
            chain.extend(next.into_iter().skip(1));
        }
        chains.push(chain);
    }
    chains
}

pub(crate) fn rounded(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// A shape of a drawing layer, on the board. `None` for texts and what is not known.
fn shape(node: Node, place: &Place) -> Option<Outline> {
    let (points, filled, radius) = outline(node)?;
    Some((points.into_iter().map(|p| place.apply(p)).collect(), filled, radius))
}

/// Whether a bracket is hidden: by itself, or in its text effects.
pub fn is_hidden(node: Node) -> bool {
    node.flag("hide") == Some(true) || node.child("effects").is_some_and(|effects| effects.flag("hide") == Some(true))
}

impl Drawing {
    pub fn parse(text: &str) -> Result<Self> {
        let tree = sexpr::parse(text)?;
        let root = tree.root();
        if root.name() != "kicad_pcb" {
            bail!("line {}: not a KiCad board (it starts with '{}')", root.line(), root.name());
        }
        let edges = chained(edges(root));
        let pads = || {
            let footprints = root.args().filter(|node| matches!(node.name(), "footprint" | "module"));
            footprints.flat_map(|node| node.children("pad").map(move |pad| Place::of(node).apply(Place::of(pad).at)))
        };
        let [left, top, right, bottom] = extent(edges.iter().flatten().copied()).or_else(|| extent(pads())).unwrap_or_default();
        let origin = [left, top];
        let mut outline = Pen::new(origin, FINE);
        for edge in edges {
            outline.line(edge, true);
        }
        let nets: BTreeMap<&str, &str> = root.children("net").filter_map(|net| Some((net.arg(0)?, net.arg(1)?))).collect();
        let mut painter = Painter {
            origin,
            sides: [Paint::new(origin), Paint::new(origin)],
            holes: Pen::new(origin, FINE),
            nets,
            title: root.child("title_block"),
            parts: Vec::new(),
            marks: Vec::new(),
        };
        for node in root.args().filter(|node| node.is_list()) {
            painter.item(node);
        }
        let [mut front, mut back] = painter.sides.map(Paint::finish);
        let layers = || root.child("setup")?.child("stackup").map(|stack| stack.children("layer"));
        let colour = |name: &str| {
            let layer = layers()?.find(|layer| layer.arg(0) == Some(name))?;
            layer.text("color").filter(|colour| !colour.is_empty()).map(str::to_owned)
        };
        for (side, mask, silk) in [(&mut front, "F.Mask", "F.SilkS"), (&mut back, "B.Mask", "B.SilkS")] {
            (side.mask_colour, side.silk_colour) = (colour(mask), colour(silk));
        }
        Ok(Self {
            width: rounded(right - left),
            height: rounded(bottom - top),
            origin,
            outline: outline.out,
            front,
            back,
            holes: painter.holes.out,
            parts: painter.parts,
        })
    }
}

/// All lines of the board's edge, from the board and from footprints.
pub fn edges(root: Node) -> Vec<Vec<Point>> {
    let is_edge = |node: &Node| node.text("layer") == Some("Edge.Cuts");
    let mut edges = Vec::new();
    for node in root.args().filter(|node| node.is_list()) {
        if node.name().starts_with("gr_") && is_edge(&node) {
            edges.extend(shape(node, &Place::default()).map(|(points, ..)| points));
        } else if matches!(node.name(), "footprint" | "module") {
            let place = Place::of(node);
            let drawn = node.args().filter(|node| node.name().starts_with("fp_")).filter(is_edge);
            edges.extend(drawn.filter_map(|node| shape(node, &place)).map(|(points, ..)| points));
        }
    }
    edges.retain(|edge| edge.len() > 1);
    edges
}

/// Strokes of a text and how wide they are.
pub fn text_strokes<'a>(title: Option<Node<'a>>, node: Node<'a>, place: &Place, part: Option<Node<'a>>) -> Text {
    // a property has a name before its text, an fp_text what it is for
    let text = node.arg(usize::from(node.name() != "gr_text")).unwrap_or_default();
    let effects = node.child("effects");
    let font = effects.and_then(|effects| effects.child("font"));
    let size = |index| font.and_then(|font| font.child("size")).and_then(|size| size.number(index)).unwrap_or(1.0);
    let thickness = font.and_then(|font| font.child("thickness")).and_then(|width| width.number(0));
    let words: Vec<&str> = effects
        .into_iter()
        .flat_map(|effects| effects.children("justify"))
        .flat_map(Node::args)
        .filter_map(Node::as_atom)
        .collect();
    let side = |first: &str, last: &str| i8::from(words.contains(&last)) - i8::from(words.contains(&first));
    let shown = crate::sch::expand(text, &mut |name| variable(title, name, part));
    let own = Place::of(node);
    let is_free = part.is_none() || node.child("at").is_some_and(|at| at.args().any(|word| word.is_keyword("unlocked")));
    // texts of a part stay readable however it is turned
    let turned = own.degrees.rem_euclid(360.0);
    let degrees = if !is_free && turned > 90.0 && turned <= 270.0 { turned - 180.0 } else { turned };
    let mirrored = words.contains(&"mirror");
    let on_board = Place { at: place.apply(own.at), degrees };
    let pen = thickness.unwrap_or(size(0) / 8.0);
    let side = (side("left", "right"), side("top", "bottom"));
    let italic = font.and_then(|font| font.flag("italic")) == Some(true);
    let strokes = font::write(&shown, font::Style { size: (size(1), size(0)), side, italic, pen });
    let flip = |p: Point| on_board.apply(Point::new(if mirrored { -p.x } else { p.x }, p.y));
    Text {
        strokes: strokes.into_iter().map(|stroke| stroke.into_iter().map(flip).collect()).collect(),
        width: pen,
        height: size(0),
        is_reference: part.is_some() && variable(title, "Reference", part).as_deref() == Some(shown.trim()),
    }
}

fn variable<'a>(title: Option<Node<'a>>, name: &str, part: Option<Node<'a>>) -> Option<String> {
    let title = |name: &str| title.and_then(|title| title.text(name)).map(str::to_owned);
    let property = |part: Node<'a>| {
        let mut own = part.children("property").filter(|own| own.arg(0).is_some_and(|own| own.eq_ignore_ascii_case(name)));
        let mut old = part.children("fp_text").filter(|own| own.arg(0).is_some_and(|own| own.eq_ignore_ascii_case(name)));
        own.next().or_else(|| old.next())?.arg(1).map(str::to_owned)
    };
    match name {
        "TITLE" => title("title"),
        "REVISION" => title("rev"),
        "ISSUE_DATE" => title("date"),
        "COMPANY" => title("company"),
        _ => part.and_then(property),
    }
}

struct Painter<'a> {
    origin: [f64; 2],
    /// Front and back.
    sides: [Paint<'a>; 2],
    holes: Pen,
    /// Net codes, up to `KiCad` 9.
    nets: BTreeMap<&'a str, &'a str>,
    title: Option<Node<'a>>,
    parts: Vec<PartDrawing>,
    /// References on the silkscreen of the footprint that is being drawn.
    marks: Vec<Mark>,
}

/// Strokes of a text, how wide they are, and how high its letters.
pub struct Text {
    pub strokes: Vec<Vec<Point>>,
    pub width: f64,
    pub height: f64,
    /// It is the reference of its part, nothing else.
    pub is_reference: bool,
}

const FRONT_AND_BACK: [usize; 2] = [0, 1];

impl<'a> Painter<'a> {
    /// Which outer copper layers a bracket is on.
    fn copper(node: Node) -> [bool; 2] {
        let mut on = [false; 2];
        for name in ["layer", "layers"].into_iter().flat_map(|list| node.children(list)).flat_map(Node::args) {
            match name.as_atom() {
                Some("F.Cu") => on[0] = true,
                Some("B.Cu") => on[1] = true,
                Some("*.Cu" | "F&B.Cu") => on = [true; 2],
                _ => {}
            }
        }
        on
    }

    fn silk(node: Node) -> Option<usize> {
        match node.text("layer") {
            Some("F.SilkS" | "F.Silkscreen") => Some(0),
            Some("B.SilkS" | "B.Silkscreen") => Some(1),
            _ => None,
        }
    }

    fn item(&mut self, node: Node<'a>) {
        match node.name() {
            "segment" | "arc" => {
                let (Some(start), Some(end)) = (point(node, "start"), point(node, "end")) else { return };
                let points = point(node, "mid").map_or_else(|| vec![start, end], |mid| crate::geometry::arc(start, mid, end));
                let width = node.child("width").and_then(|width| width.number(0)).unwrap_or(0.0);
                self.track(node, width, &points);
            }
            "via" => {
                let Some(at) = point(node, "at") else { return };
                let size = |name: &str| node.child(name).and_then(|size| size.number(0)).unwrap_or(0.0);
                self.track(node, size("size"), &[at]);
                self.holes.swollen(&[at], size("drill") / 2.0);
            }
            "zone" => self.zone(node),
            "footprint" | "module" => self.footprint(node),
            name if name.starts_with("gr_") => self.drawn(node, &Place::default(), None),
            _ => {}
        }
    }

    /// The net a bracket says it is on, or "".
    fn net(&self, node: Node<'a>) -> &'a str {
        // KiCad 10 calls it "net", earlier versions have a number there and repeat the name of a zone in "net_name"
        let net = node.text("net_name").or(node.text("net")).unwrap_or_default();
        self.nets.get(net).copied().unwrap_or(net)
    }

    fn track(&mut self, node: Node<'a>, width: f64, points: &[Point]) {
        let (net, on) = (self.net(node), Self::copper(node));
        for side in FRONT_AND_BACK.into_iter().filter(|side| on[*side]) {
            line(&mut self.sides[side].net(net).1, self.origin, width, points.iter().copied());
        }
    }

    fn zone(&mut self, node: Node<'a>) {
        let net = self.net(node);
        for area in node.children("filled_polygon") {
            let on = Self::copper(if area.child("layer").is_some() { area } else { node });
            for side in FRONT_AND_BACK.into_iter().filter(|side| on[*side]) {
                self.sides[side].net(net).0.line(crate::pcb::points(area), true);
            }
        }
    }

    /// Lines, areas and texts on copper and silkscreen.
    fn drawn(&mut self, node: Node<'a>, place: &Place, part: Option<Node<'a>>) {
        let on_copper = Self::copper(node);
        let silk = Self::silk(node);
        if on_copper == [false; 2] && silk.is_none() || is_hidden(node) {
            return;
        }
        let origin = self.origin;
        if matches!(node.name(), "gr_text" | "fp_text" | "property") {
            let Text { strokes, width, height, is_reference } = text_strokes(self.title, node, place, part);
            if let Some(side) = silk.filter(|_| is_reference) {
                let mut pen = Pen::new(origin, COARSE);
                for stroke in strokes {
                    pen.line(stroke, false);
                }
                self.marks.push(Mark { back: side == 1, width: rounded(width), height: rounded(height), d: pen.out });
                return;
            }
            for side in FRONT_AND_BACK {
                for stroke in strokes.iter().filter(|_| on_copper[side]) {
                    line(&mut self.sides[side].net("").1, origin, width, stroke.iter().copied());
                }
                for stroke in strokes.iter().filter(|_| silk == Some(side)) {
                    line(&mut self.sides[side].silk, origin, width, stroke.iter().copied());
                }
            }
            return;
        }
        let Some((points, filled, radius)) = shape(node, place) else { return };
        let net = self.net(node);
        for side in FRONT_AND_BACK {
            let paint = &mut self.sides[side];
            let mut layers = Vec::with_capacity(2);
            if silk == Some(side) {
                layers.push((&mut paint.silk_areas, &mut paint.silk));
            }
            if on_copper[side] {
                let new = || (Pen::new(origin, COARSE), Lines::new());
                let (areas, lines) = paint.copper.entry(net).or_insert_with(new);
                layers.push((areas, lines));
            }
            for (areas, lines) in layers {
                if filled {
                    areas.line(points.iter().copied(), true);
                }
                if radius > 0.0 {
                    let back = points.first().copied().filter(|_| filled);
                    line(lines, origin, radius * 2.0, points.iter().copied().chain(back));
                }
            }
        }
    }

    fn footprint(&mut self, node: Node<'a>) {
        let place = Place::of(node);
        let back = node.text("layer") == Some("B.Cu");
        let named = |name: &str| variable(self.title, name, Some(node)).unwrap_or_default();
        let mut part = PartDrawing {
            reference: named("Reference"),
            value: named("Value"),
            back,
            x: rounded(place.at.x - self.origin[0]),
            y: rounded(place.at.y - self.origin[1]),
            degrees: place.degrees,
            ..PartDrawing::default()
        };
        let mut around = Vec::new();
        for child in node.args().filter(|child| child.is_list()) {
            match child.name() {
                "pad" => self.pad(child, &place, &mut part, &mut around),
                "zone" => self.zone(child),
                "property" => self.drawn(child, &place, Some(node)),
                name if name.starts_with("fp_") => self.drawn(child, &place, Some(node)),
                _ => {}
            }
        }
        part.marks = std::mem::take(&mut self.marks);
        let lines = node.args().filter(|child| child.name().starts_with("fp_") && !is_hidden(*child));
        let lines =
            lines.filter(|child| child.text("layer").is_some_and(|layer| layer.ends_with("Fab") || Self::silk(*child).is_some()));
        let lines = lines.filter_map(|child| shape(child, &place)).flat_map(|(points, ..)| points);
        let reach = extent(lines.chain(around.iter().copied()));
        if let Some(body) = body(node, &place, around) {
            let mut pen = Pen::new(self.origin, FINE);
            let [left, top] = self.origin;
            let [x1, y1, x2, y2] = extent(body.iter().copied()).unwrap_or_default();
            part.bounds = [x1 - left, y1 - top, x2 - left, y2 - top].map(rounded);
            let [a1, b1, a2, b2] = reach.unwrap_or([x1, y1, x2, y2]);
            part.reach = [a1.min(x1) - left, b1.min(y1) - top, a2.max(x2) - left, b2.max(y2) - top].map(rounded);
            pen.line(body, true);
            part.body = pen.out;
        }
        self.parts.push(part);
    }

    fn pad(&mut self, node: Node<'a>, part_place: &Place, part: &mut PartDrawing, around: &mut Vec<Point>) {
        let own = Place::of(node);
        // a pad's angle is stored absolute, its position relative to the footprint
        let place = Place { at: part_place.apply(own.at), degrees: own.degrees };
        let drill = node.child("drill");
        if let Some(drill) = drill {
            // "(drill 0.3)" or "(drill oval 0.6 1.2)"
            let is_oval = drill.arg(0) == Some("oval");
            let wide = drill.number(usize::from(is_oval)).unwrap_or(0.0);
            let high = if is_oval { drill.number(2).unwrap_or(wide) } else { wide };
            let (radius, x, y) = (wide.min(high) / 2.0, (wide - high).max(0.0) / 2.0, (high - wide).max(0.0) / 2.0);
            if radius > 0.0 {
                self.holes.swollen(&[place.apply(Point::new(-x, -y)), place.apply(Point::new(x, y))], radius);
            }
        }
        let [front, back] = Self::copper(node);
        if !(front || back) || node.arg(1) == Some("np_thru_hole") {
            return;
        }
        let offset = drill.and_then(|drill| point(drill, "offset")).unwrap_or(Point::new(0.0, 0.0));
        let mut pen = Pen::new(self.origin, FINE);
        for (points, filled, radius) in pad_shapes(node) {
            let points: Vec<Point> = points.into_iter().map(|p| place.apply(p.offset(offset))).collect();
            around.extend(
                points.iter().flat_map(|p| [p.offset(Point::new(-radius, -radius)), p.offset(Point::new(radius, radius))]),
            );
            if filled || points.len() <= 2 {
                pen.swollen(&points, radius);
            } else {
                points.windows(2).for_each(|pair| pen.swollen(pair, radius));
            }
        }
        part.pads.push(PadDrawing {
            number: node.arg(0).unwrap_or_default().to_owned(),
            net: Some(self.net(node).to_owned()).filter(|net| !net.is_empty()),
            x: rounded(place.at.x - self.origin[0]),
            y: rounded(place.at.y - self.origin[1]),
            d: pen.out,
            front,
            back,
        });
    }
}

/// Outline of a part on the board. `pads` has the corners of its pads there.
fn body(node: Node, place: &Place, pads: Vec<Point>) -> Option<Vec<Point>> {
    /// What the box is larger than what is in it, so that small parts can be hit.
    const MARGIN: f64 = 0.12;
    let on = |names: [&str; 2]| -> Vec<Vec<Point>> {
        let drawn = node.args().filter(|child| child.name().starts_with("fp_"));
        let drawn = drawn.filter(|child| child.text("layer").is_some_and(|layer| names.contains(&layer)));
        drawn.filter_map(|child| shape(child, place)).map(|(points, ..)| points).collect()
    };
    let area =
        |points: &Vec<Point>| (0..points.len()).map(|i| cross(points[i], points[(i + 1) % points.len()])).sum::<f64>().abs();
    let drawn: Vec<Point> = on(["F.Fab", "B.Fab"]).concat();
    if drawn.is_empty() {
        let yard = chained(on(["F.CrtYd", "B.CrtYd"])).into_iter().filter(|line| line.len() > 2);
        if let Some(largest) = yard.max_by(|a, b| area(a).total_cmp(&area(b))) {
            return Some(largest);
        }
    }
    // a box as the part is turned: turn everything back, and the box again
    let turned = |p: Point| p.offset(Point::new(-place.at.x, -place.at.y)).rotated(-place.degrees);
    let [left, top, right, bottom] = extent(drawn.into_iter().chain(pads).map(turned))?;
    let (left, top, right, bottom) = (left - MARGIN, top - MARGIN, right + MARGIN, bottom + MARGIN);
    let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
    Some(corners.into_iter().map(|(x, y)| place.apply(Point::new(x, y))).collect())
}

#[cfg(test)]
mod tests;

//! Lines, areas and texts, as they are read from the files of a schematic and as paths.
use super::looks::{Kind, Looks};
use super::{Colour, Paint, Role, Text};
use crate::drawing::Pen;
use crate::font;
use crate::geometry::{Point, arc, bezier};
use crate::sexpr::Node;

/// Where something of a symbol is on the page. On the page itself, everything stays where it is.
#[derive(Debug, Clone, Copy)]
pub struct Turn {
    pub at: Point,
    pub matrix: [f64; 4],
}

impl Turn {
    pub const PAGE: Self = Self { at: Point { x: 0.0, y: 0.0 }, matrix: [1.0, 0.0, 0.0, 1.0] };

    pub fn turn(&self, p: Point) -> Point {
        let m = &self.matrix;
        Point::new(m[0] * p.x + m[1] * p.y, m[2] * p.x + m[3] * p.y)
    }

    pub fn place(&self, p: Point) -> Point {
        self.turn(p).offset(self.at)
    }
}

pub fn point(node: Node) -> Option<Point> {
    Some(Point::new(node.number(0)?, node.number(1)?))
}

/// A colour of its own; one that cannot be seen stands for the usual one.
pub fn colour(node: Node) -> Option<Colour> {
    let [r, g, b, a] = std::array::from_fn(|index| node.number(index).unwrap_or(0.0));
    // KiCad 6 wrote parts of 1 for a while
    let byte = |value: f64| value.clamp(0.0, 255.0).round() as u8;
    (a > 0.0).then(|| [byte(r), byte(g), byte(b), byte(a * 255.0)])
}

/// Width, kind and colour of a line, as far as the file says so.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stroke {
    /// Below 0: no line at all.
    pub width: Option<f64>,
    pub dash: Option<Kind>,
    pub colour: Option<Colour>,
}

impl Stroke {
    pub fn of(node: Node) -> Self {
        let Some(stroke) = node.child("stroke") else { return Self::default() };
        Self {
            width: stroke.child("width").and_then(|width| width.number(0)).filter(|width| *width != 0.0),
            dash: stroke.text("type").and_then(Kind::of),
            colour: stroke.child("color").and_then(colour),
        }
    }
}

/// How an area is filled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fill {
    None,
    /// With the colour of the line.
    Line,
    /// With the ground colour of symbols.
    Ground,
    Own(Colour),
    /// Slanted lines: to the right, to the left, or both.
    Hatch(bool, bool),
}

impl Fill {
    pub fn of(node: Node) -> Self {
        let Some(fill) = node.child("fill") else { return Self::None };
        let own = fill.child("color").and_then(colour);
        match fill.text("type").or(fill.arg(0)) {
            Some("outline") => Self::Line,
            Some("background") => Self::Ground,
            Some("hatch") => Self::Hatch(true, false),
            Some("reverse_hatch") => Self::Hatch(false, true),
            Some("cross_hatch") => Self::Hatch(true, true),
            Some("none") => Self::None,
            // without a colour of its own it has that of the line
            Some("color") => own.map_or(Self::Line, Self::Own),
            _ => own.map_or(Self::None, Self::Own),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Shape {
    Line(Vec<Point>),
    /// Joined to its beginning.
    Loop(Vec<Point>),
    Circle(Point, f64),
    Arc([Point; 3]),
}

impl Shape {
    /// One of the brackets that draw something. In a symbol `y` points up.
    pub fn of(node: Node, turn: &Turn, y_is_up: bool) -> Option<Self> {
        let read = |p: Point| turn.place(if y_is_up { Point::new(p.x, -p.y) } else { p });
        let at = |name: &str| node.child(name).and_then(point).map(read);
        Some(match node.name() {
            "polyline" | "rule_area" => {
                let is_area = node.name() == "rule_area";
                let node = if is_area { node.child("polyline")? } else { node };
                let points: Vec<Point> = node.child("pts")?.children("xy").filter_map(point).map(read).collect();
                if is_area {
                    return Some(Self::Loop(points));
                }
                let is_closed = points.len() > 2 && points.first() == points.last();
                if node.child("fill").is_some_and(|_| is_closed) {
                    Self::Loop(points[..points.len() - 1].to_vec())
                } else {
                    Self::Line(points)
                }
            }
            "bezier" => {
                let points: Vec<Point> = node.child("pts")?.children("xy").filter_map(point).map(read).collect();
                let [a, b, c, d] = points[..] else { return None };
                Self::Line(bezier([a, b, c, d]))
            }
            "rectangle" => {
                let (from, to) = (at("start")?, at("end")?);
                let radius = node.child("radius").and_then(|radius| radius.number(0)).unwrap_or(0.0);
                Self::rectangle(from, to, radius)
            }
            "circle" => {
                let radius = node.child("radius")?.number(0)?;
                Self::Circle(at("center")?, radius)
            }
            "arc" => {
                let (start, end) = (at("start")?, at("end")?);
                let mid = at("mid").or_else(|| {
                    // KiCad 6 wrote centre, radius and angles instead while it was made; no arc was more than half a circle
                    let old = node.child("radius")?;
                    let (centre, radius) = (old.child("at").and_then(point)?, old.child("length")?.number(0)?);
                    let angles = old.child("angles")?;
                    let (from, to) = (angles.number(0)?, angles.number(1)?);
                    let turn = (to - from).rem_euclid(360.0);
                    let middle = from + if turn > 180.0 { turn - 360.0 } else { turn } / 2.0;
                    let (sin, cos) = middle.to_radians().sin_cos();
                    Some(read(Point::new(centre.x + radius * cos, centre.y + radius * sin)))
                });
                Self::Arc([start, mid?, end])
            }
            _ => return None,
        })
    }

    pub fn rectangle(from: Point, to: Point, radius: f64) -> Self {
        let (left, right, top, bottom) = (from.x.min(to.x), from.x.max(to.x), from.y.min(to.y), from.y.max(to.y));
        let radius = radius.min((right - left) / 2.0).min((bottom - top) / 2.0);
        if radius <= 0.0 {
            return Self::Loop(
                [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x, y)| Point::new(x, y)).to_vec(),
            );
        }
        let corner = |x: f64, y: f64, dx: f64, dy: f64, from_side: bool| {
            let centre = Point::new(x + dx * radius, y + dy * radius);
            let on = |x: f64, y: f64| Point::new(centre.x - dx * radius * x, centre.y - dy * radius * y);
            let (first, last) = if from_side { (on(1.0, 0.0), on(0.0, 1.0)) } else { (on(0.0, 1.0), on(1.0, 0.0)) };
            let half = std::f64::consts::FRAC_1_SQRT_2;
            arc(first, on(half, half), last)
        };
        let corners = [
            corner(left, top, 1.0, 1.0, true),
            corner(right, top, -1.0, 1.0, false),
            corner(right, bottom, -1.0, -1.0, true),
            corner(left, bottom, 1.0, -1.0, false),
        ];
        Self::Loop(corners.concat())
    }

    /// Its corners, an arc in short pieces.
    pub fn points(&self) -> Vec<Point> {
        match self {
            Self::Line(points) => points.clone(),
            Self::Loop(points) => points.iter().chain(points.first()).copied().collect(),
            Self::Circle(centre, radius) => {
                let on = |x: f64, y: f64| Point::new(centre.x + x * radius, centre.y + y * radius);
                let mut points = arc(on(1.0, 0.0), on(0.0, 1.0), on(-1.0, 0.0));
                points.extend(arc(on(-1.0, 0.0), on(0.0, -1.0), on(1.0, 0.0)).into_iter().skip(1));
                points
            }
            Self::Arc([start, mid, end]) => arc(*start, *mid, *end),
        }
    }

    fn write(&self, pen: &mut Pen) {
        match self {
            Self::Line(points) => pen.line(points.iter().copied(), false),
            // not closed by a command: that would only be seen by who fills it
            Self::Loop(_) => pen.line(self.points(), false),
            Self::Circle(centre, radius) => pen.circle(*centre, *radius),
            Self::Arc([start, mid, end]) => pen.arc(*start, *mid, *end),
        }
    }
}

/// Lines that look the same become one path, and so do areas that lie apart.
#[derive(Debug)]
pub struct Painter<'a> {
    pub looks: &'a Looks,
    layers: Vec<Layer>,
}

#[derive(Debug)]
struct Layer {
    role: Role,
    colour: Option<Colour>,
    /// 0 for areas.
    width: f64,
    pen: Pen,
    /// Around each of its areas.
    boxes: Vec<[f64; 4]>,
}

impl Layer {
    fn new(role: Role, colour: Option<Colour>, width: f64) -> Self {
        Self { role, colour, width, pen: Pen::fine(), boxes: Vec::new() }
    }

    fn is_like(&self, role: Role, colour: Option<Colour>, width: f64) -> bool {
        self.role == role && self.colour == colour && (self.width - width).abs() < 1e-6
    }
}

impl<'a> Painter<'a> {
    pub fn new(looks: &'a Looks) -> Self {
        Self { looks, layers: Vec::new() }
    }

    /// The pen for lines of this width.
    fn pen(&mut self, role: Role, colour: Option<Colour>, width: f64) -> &mut Pen {
        let index = self.layers.iter().position(|layer| layer.is_like(role, colour, width)).unwrap_or_else(|| {
            self.layers.push(Layer::new(role, colour, width));
            self.layers.len() - 1
        });
        &mut self.layers[index].pen
    }

    pub fn line(&mut self, role: Role, colour: Option<Colour>, width: f64, points: &[Point]) {
        self.pen(role, colour, width).line(points.iter().copied(), false);
    }

    pub fn area(&mut self, role: Role, colour: Option<Colour>, shape: &Shape) {
        let points = shape.points();
        let Some(room) = super::around(points.iter().copied()).filter(|_| points.len() > 2) else { return };
        let last = self.layers.iter().rposition(|layer| layer.width == 0.0);
        let is_apart = |own: &[f64; 4]| room[0] > own[2] || own[0] > room[2] || room[1] > own[3] || own[1] > room[3];
        // two areas in one path would leave a hole where they overlap
        let fits = |layer: &Layer| layer.is_like(role, colour, 0.0) && layer.boxes.iter().all(is_apart);
        let index = last.filter(|index| fits(&self.layers[*index])).unwrap_or_else(|| {
            self.layers.push(Layer::new(role, colour, 0.0));
            self.layers.len() - 1
        });
        let layer = &mut self.layers[index];
        layer.boxes.push(room);
        if let Shape::Circle(..) = shape { shape.write(&mut layer.pen) } else { layer.pen.line(points, true) }
    }

    /// A line with a kind of its own, in pieces if it is dashed.
    pub fn stroke(&mut self, role: Role, colour: Option<Colour>, width: f64, dash: Kind, shape: &Shape) {
        if width <= 0.0 {
            return;
        }
        if dash == Kind::Solid {
            shape.write(self.pen(role, colour, width));
            return;
        }
        // the round ends make a dash longer and a gap shorter by one width
        let (long, dot, gap) = ((self.looks.dash - 1.0).max(0.1) * width, 0.2 * width, (self.looks.gap + 1.0) * width);
        let pattern: &[f64] = match dash {
            Kind::Solid | Kind::Long => &[long, gap],
            Kind::Short => &[dot, gap],
            Kind::LongShort => &[long, gap, dot, gap],
            Kind::LongTwoShort => &[long, gap, dot, gap, dot, gap],
        };
        let pieces = cut(&shape.points(), pattern);
        let pen = self.pen(role, colour, width);
        for piece in pieces {
            pen.line(piece, false);
        }
    }

    /// A shape as the file has it, with its line and what fills it.
    pub fn shape(&mut self, node: Node, shape: &Shape, line: Role, ground: Role) {
        self.shape_with(node, shape, line, ground, Kind::Solid);
    }

    /// The same, with what the line is like if the file does not say it.
    pub fn shape_with(&mut self, node: Node, shape: &Shape, line: Role, ground: Role, usual: Kind) {
        let stroke = Stroke::of(node);
        match Fill::of(node) {
            Fill::None => {}
            Fill::Line => self.area(line, stroke.colour, shape),
            Fill::Ground => self.area(ground, None, shape),
            Fill::Own(colour) => self.area(ground, Some(colour), shape),
            Fill::Hatch(right, left) => self.hatch(line, stroke.colour, shape, right, left),
        }
        let width = stroke.width.unwrap_or(self.looks.line);
        self.stroke(line, stroke.colour, width, stroke.dash.unwrap_or(usual), shape);
    }

    /// Slanted lines across an area, a tenth of an inch apart, as far as they are in it.
    fn hatch(&mut self, role: Role, colour: Option<Colour>, shape: &Shape, right: bool, left: bool) {
        const STEP: f64 = 1.27;
        let corners = shape.points();
        for (_, slope) in [(right, -1.0), (left, 1.0)].into_iter().filter(|(is_drawn, _)| *is_drawn) {
            // lines y = slope x + c
            let height = |p: &Point| p.y - slope * p.x;
            let (low, high) = corners.iter().map(height).fold((f64::MAX, f64::MIN), |(low, high), c| (low.min(c), high.max(c)));
            let count = ((high - low) / STEP) as usize;
            for c in (1..=count.min(2000)).map(|row| low + row as f64 * STEP) {
                let mut crossings: Vec<Point> = corners
                    .windows(2)
                    .filter(|side| (height(&side[0]) < c) != (height(&side[1]) < c))
                    .map(|side| {
                        let part = (c - height(&side[0])) / (height(&side[1]) - height(&side[0]));
                        Point::new(side[0].x + (side[1].x - side[0].x) * part, side[0].y + (side[1].y - side[0].y) * part)
                    })
                    .collect();
                crossings.sort_by(|a, b| a.x.total_cmp(&b.x));
                for pair in crossings.as_chunks::<2>().0 {
                    self.line(role, colour, self.looks.line / 2.0, pair);
                }
            }
        }
    }

    pub fn finish(self) -> Vec<Paint> {
        let paint =
            |layer: Layer| Paint { role: layer.role, colour: layer.colour, width: super::short(layer.width), d: layer.pen.out };
        self.layers.into_iter().map(paint).filter(|paint| !paint.d.is_empty()).collect()
    }
}

/// The pieces of a line that are drawn: every other length of the pattern, again and again.
fn cut(points: &[Point], pattern: &[f64]) -> Vec<Vec<Point>> {
    const MOST: usize = 20_000;
    let mut pieces = Vec::new();
    let mut open: Vec<Point> = points.first().copied().into_iter().collect();
    let (mut index, mut left) = (0, pattern[0]);
    for side in points.windows(2) {
        let (dx, dy) = (side[1].x - side[0].x, side[1].y - side[0].y);
        let length = dx.hypot(dy);
        let mut done = 0.0;
        while length - done > left && pieces.len() < MOST {
            done += left;
            let here = Point::new(side[0].x + dx * done / length, side[0].y + dy * done / length);
            if index % 2 == 0 {
                open.push(here);
                pieces.push(std::mem::take(&mut open));
            } else {
                open = vec![here];
            }
            index = (index + 1) % pattern.len();
            left = pattern[index];
        }
        left -= length - done;
        if index.is_multiple_of(2) {
            open.push(side[1]);
        }
    }
    if open.len() > 1 {
        pieces.push(open);
    }
    pieces
}

/// How a text is written: size, sides, and what is special.
#[derive(Debug, Clone, Copy)]
pub struct Letters {
    pub high: f64,
    pub wide: f64,
    pub side: [i8; 2],
    pub bold: bool,
    pub italic: bool,
    pub hidden: bool,
    pub colour: Option<Colour>,
    thickness: Option<f64>,
}

impl Letters {
    /// From the bracket `effects` in `node`.
    pub fn of(node: Node) -> Self {
        let effects = node.child("effects");
        let font = effects.and_then(|effects| effects.child("font"));
        let size =
            |index| font.and_then(|font| font.child("size")).and_then(|size| size.number(index)).filter(|size| *size > 0.0);
        let mut side = [0, 0];
        for word in
            effects.into_iter().flat_map(|effects| effects.children("justify")).flat_map(Node::args).filter_map(Node::as_atom)
        {
            match word {
                "left" => side[0] = -1,
                "right" => side[0] = 1,
                "top" => side[1] = -1,
                "bottom" => side[1] = 1,
                _ => {}
            }
        }
        let flag = |name: &str| font.and_then(|font| font.flag(name)) == Some(true);
        let hide = |node: Node| node.flag("hide") == Some(true);
        Self {
            high: size(0).unwrap_or(1.27),
            wide: size(1).or(size(0)).unwrap_or(1.27),
            side,
            bold: flag("bold"),
            italic: flag("italic"),
            hidden: hide(node) || effects.is_some_and(hide),
            colour: font.and_then(|font| font.child("color")).and_then(colour),
            thickness: font
                .and_then(|font| font.child("thickness"))
                .and_then(|width| width.number(0))
                .filter(|width| *width > 0.0),
        }
    }

    /// Width of the lines its letters are drawn with.
    pub fn pen(&self, usual: f64) -> f64 {
        let own = self.thickness.unwrap_or(if self.bold { self.wide / 5.0 } else { usual });
        own.min(self.high.min(self.wide) / 4.0)
    }

    pub fn text(&self, role: Role, text: String, at: Point, upright: bool, usual_pen: f64) -> Text {
        Text {
            text,
            role,
            colour: self.colour,
            x: at.x,
            y: at.y,
            high: self.high,
            wide: self.wide,
            upright,
            side: self.side,
            bold: self.bold,
            italic: self.italic,
            pen: self.pen(usual_pen),
        }
    }

    /// The width of its lines that `KiCad` counts with where it makes room for a text. It is not always the one it draws them with.
    pub fn nominal_pen(&self) -> f64 {
        self.pen(self.wide / 8.0)
    }

    /// Width of the longest line, as `KiCad` counts it for frames around texts.
    pub fn width(&self, text: &str) -> f64 {
        let widest = text.lines().map(font::width).fold(0.0, f64::max);
        widest * self.wide + 3.0 * self.nominal_pen()
    }
}

/// A text of a symbol that is turned and mirrored stays readable: which way it goes, and which of its sides are at its place.
pub fn turned(turn: &Turn, upright: bool, side: [i8; 2]) -> (bool, [i8; 2]) {
    let (along, down) =
        if upright { (Point::new(0.0, -1.0), Point::new(1.0, 0.0)) } else { (Point::new(1.0, 0.0), Point::new(0.0, 1.0)) };
    let (along, down) = (turn.turn(along), turn.turn(down));
    let upright = along.x.abs() < along.y.abs();
    let (forward, below) = if upright { (-along.y, down.x) } else { (along.x, down.y) };
    let flip = |side: i8, way: f64| if way < 0.0 { -side } else { side };
    (upright, [flip(side[0], forward), flip(side[1], below)])
}

/// The same for a text that belongs to the drawing of a symbol, which `KiCad` treats a little differently: one that is only turned
/// keeps its top or bottom at its place.
pub fn turned_drawing(turn: &Turn, upright: bool, side: [i8; 2]) -> (bool, [i8; 2]) {
    let (now, [along, _]) = turned(turn, upright, side);
    let m = &turn.matrix;
    let is_mirrored = m[0] * m[3] - m[1] * m[2] < 0.0;
    (now, [along, if is_mirrored && upright != (m[0] > 0.0) { -side[1] } else { side[1] }])
}

/// Breaks lines between words where they are wider than `room`.
pub fn wrapped(text: &str, room: f64, width: impl Fn(&str) -> f64) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let mut open = String::new();
        for word in line.split(' ') {
            let longer = if open.is_empty() { word.to_owned() } else { format!("{open} {word}") };
            if !open.is_empty() && width(&longer) > room {
                out.push(std::mem::replace(&mut open, word.to_owned()));
            } else {
                open = longer;
            }
        }
        out.push(open);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    #[test]
    fn dashes_go_around_corners() {
        let pieces = cut(&[p(0.0, 0.0), p(5.0, 0.0), p(5.0, 5.0)], &[4.0, 2.0]);
        assert_eq!(pieces, [vec![p(0.0, 0.0), p(4.0, 0.0)], vec![p(5.0, 1.0), p(5.0, 5.0)]]);
        assert_eq!(cut(&[p(0.0, 0.0), p(1.0, 0.0)], &[4.0, 2.0]).len(), 1, "a short line is there");
    }

    #[test]
    fn texts_stay_readable() {
        let frame = |matrix| Turn { at: p(0.0, 0.0), matrix };
        // a part that is turned upside down: what stood at the right of its place now stands at the left
        assert_eq!(turned(&frame([-1.0, 0.0, 0.0, -1.0]), false, [-1, 1]), (false, [1, -1]));
        // turned to the left by 90 degrees
        assert_eq!(turned(&frame([0.0, 1.0, -1.0, 0.0]), false, [-1, 0]), (true, [-1, 0]));
        assert_eq!(turned(&frame([0.0, 1.0, -1.0, 0.0]), true, [-1, 0]), (false, [1, 0]));
        // mirrored left to right
        assert_eq!(turned(&frame([-1.0, 0.0, 0.0, 1.0]), false, [-1, 1]), (false, [1, 1]));
    }

    #[test]
    fn lines_break_between_words() {
        let width = |text: &str| text.len() as f64;
        assert_eq!(wrapped("one two three\n\nfour", 7.0, width), "one two\nthree\n\nfour");
        assert_eq!(wrapped("incomprehensible", 3.0, width), "incomprehensible");
    }
}

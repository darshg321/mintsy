//! Labels, the frames around them, and the boxes that stand for sheets.
use super::ink::{Letters, Painter, Shape, Stroke, colour, point};
use super::looks::{Classes, Dash};
use super::{
    BoxDrawing, Colour, Draft, Ink, LabelDrawing, LabelKind, MIL, PEN, Role, SheetDrawing, Text, around, joined, short, shortened,
};
use crate::geometry::Point;
use crate::sch::design::Scope;
use crate::sexpr::Node;
use std::collections::{BTreeSet, HashMap};

/// Radius of the mark of a directive.
const MARK: f64 = 20.0 * MIL;

/// On which sheets a global label is, by its text.
#[derive(Debug, Default)]
pub struct Pages(HashMap<String, BTreeSet<usize>>);

pub fn pages_of_global_labels(drafts: &[Draft]) -> Pages {
    let mut pages = Pages::default();
    for draft in drafts.iter().filter(|draft| draft.looks.references.is_some()) {
        for node in draft.root.children("global_label") {
            pages.0.entry(draft.shown(node.arg(0).unwrap_or_default())).or_default().insert(draft.sheet);
        }
    }
    pages
}

/// Which way something goes from its place, and across that.
#[derive(Debug, Clone, Copy)]
struct Way {
    at: Point,
    along: Point,
}

impl Way {
    const WAYS: [Point; 4] =
        [Point { x: 1.0, y: 0.0 }, Point { x: 0.0, y: -1.0 }, Point { x: -1.0, y: 0.0 }, Point { x: 0.0, y: 1.0 }];

    /// 0 is to the right, 90 up. The box of a sheet has its pins the other way.
    fn of(node: Node, is_reversed: bool) -> Option<Self> {
        let place = node.child("at")?;
        let quarter = (place.number(2).unwrap_or(0.0).rem_euclid(360.0) / 90.0).round() as usize + usize::from(is_reversed) * 2;
        Some(Self { at: point(place)?, along: Self::WAYS[quarter % 4] })
    }

    fn is_upright(&self) -> bool {
        self.along.x == 0.0
    }

    /// `ahead` along the way, `aside` to the right of it or, if it goes up or down, below.
    fn point(&self, ahead: f64, aside: f64) -> Point {
        let across = if self.is_upright() { Point::new(aside, 0.0) } else { Point::new(0.0, aside) };
        Point::new(self.at.x + self.along.x * ahead, self.at.y + self.along.y * ahead).offset(across)
    }

    /// The text begins here if it is read this way, else it ends here.
    fn side(&self) -> i8 {
        if self.along.x > 0.0 || self.along.y < 0.0 { -1 } else { 1 }
    }
}

/// What a label is about, which its looks depend on.
struct Meaning {
    kind: LabelKind,
    net: Option<usize>,
    is_bus: bool,
    /// Of its net.
    colour: Option<Colour>,
}

impl Draft<'_> {
    /// Classes that somebody has written at a net.
    pub(super) fn say_classes(&self, said: &mut HashMap<usize, Vec<String>>) {
        let places = &self.connected.places[self.sheet].1;
        let nodes = self.root.args().filter(|node| kind_of(node.name()).is_some());
        for (node, island) in nodes.zip(&places.labels) {
            let Some(net) = self.net(Some(island)) else { continue };
            for property in node.children("property") {
                let name = property.arg(0).unwrap_or_default().replace(' ', "");
                if name.eq_ignore_ascii_case("netclass") {
                    said.entry(net).or_default().push(self.shown(property.arg(1).unwrap_or_default()));
                }
            }
        }
    }

    pub(super) fn draw_labels(&self, sheet: &mut SheetDrawing, classes: &mut Classes, nets: &[String], pages: &Pages) {
        let places = &self.connected.places[self.sheet].1;
        let nodes = self.root.args().filter_map(|node| Some((node, kind_of(node.name())?)));
        for ((node, kind), island) in nodes.zip(&places.labels) {
            let net = self.net(Some(island));
            let class = classes.of(net, nets);
            let meaning = Meaning { kind, net, is_bus: self.is_bus(Some(island)), colour: class.colour };
            sheet.labels.extend(self.label(node, &meaning, Scope::Sheet(self.sheet), pages));
        }
    }

    fn label(&self, node: Node, meaning: &Meaning, scope: Scope, pages: &Pages) -> Option<LabelDrawing> {
        let kind = meaning.kind;
        let mut way = Way::of(node, kind == LabelKind::BoxPin)?;
        let mut letters = Letters::of(node);
        if letters.side[0] == 0 {
            letters.side[0] = way.side();
        } else if letters.side[0] != way.side() {
            // what the text says about its side counts more than the angle
            way.along = Point::new(-way.along.x, -way.along.y);
        }
        let (pen, room) = (letters.pen(PEN), letters.nominal_pen());
        let size = letters.high;
        let shown = self.connected.design.shown(scope, node.arg(0).unwrap_or_default());
        let shape = if kind == LabelKind::BoxPin { node.arg(1) } else { node.text("shape") }.unwrap_or("input");
        let mut painter = Painter::new(self.looks);
        let role = match kind {
            LabelKind::Local => Role::Label,
            LabelKind::Global => Role::GlobalLabel,
            LabelKind::Hierarchical => Role::HierarchicalLabel,
            LabelKind::Directive => Role::Directive,
            LabelKind::BoxPin => Role::BoxPin,
        };
        let mut outline = |corners: &[(f64, f64)]| {
            let points: Vec<Point> = corners.iter().map(|(ahead, aside)| way.point(*ahead, *aside)).collect();
            painter.stroke(role, letters.colour, pen, Dash::Solid, &Shape::Line(points));
        };
        let place = match kind {
            LabelKind::Local => way.point(0.0, -(self.looks.text_offset * size + room)),
            LabelKind::Hierarchical | LabelKind::BoxPin => {
                let half = size / 2.0;
                outline(&pointer(shape, kind == LabelKind::BoxPin).map(|(ahead, aside)| (ahead * half, aside * half)));
                way.point(self.looks.text_offset * size + letters.wide, 0.0)
            }
            LabelKind::Global => {
                let margin = self.looks.label_margin * size;
                let (half, long) = (size / 2.0 + margin, letters.width(&shown) + 2.0 * margin + room);
                let high = half + room;
                let (tip, tail) = match shape {
                    "input" => (half, 0.0),
                    "output" => (0.0, half),
                    "bidirectional" | "tri_state" => (half, half),
                    _ => (0.0, 0.0),
                };
                let end = tip + long;
                outline(&[(0.0, 0.0), (tip, high), (end, high), (end + tail, 0.0), (end, -high), (tip, -high), (0.0, 0.0)]);
                // the text is in the middle of an E and not of an R, to have room for a line above it
                way.point(margin + if tip > 0.0 { size * 0.75 } else { 0.0 }, size * 0.0715)
            }
            LabelKind::Directive => {
                self.directive(node, shape, &mut painter, letters.colour);
                way.at
            }
        };
        let mut ink = Ink { paints: painter.finish(), texts: Vec::new() };
        if kind != LabelKind::Directive && !shown.is_empty() {
            let mut text =
                letters.text(if meaning.is_bus { Role::Bus } else { role }, shown.clone(), place, way.is_upright(), PEN);
            text.colour = text.colour.or(meaning.colour);
            text.shorten();
            ink.texts.push(text);
        }
        let bounds = outline_bounds(&ink, way.at, size);
        for property in node.children("property") {
            ink.texts.extend(self.label_field(property, scope, meaning, &shown, place, way.at, pages));
        }
        Some(LabelDrawing { kind, net: meaning.net, x: short(way.at.x), y: short(way.at.y), bounds: shortened(bounds), ink })
    }

    /// A flag on a wire: a line with a mark at its end.
    fn directive(&self, node: Node, shape: &str, painter: &mut Painter, own: Option<Colour>) {
        let Some(place) = node.child("at") else { return };
        let Some(at) = point(place) else { return };
        // unturned it stands on the wire
        let quarter = (place.number(2).unwrap_or(0.0).rem_euclid(360.0) / 90.0).round() as usize;
        let way = Way { at, along: Way::WAYS[(quarter + 1) % 4] };
        let long = node.child("length").and_then(|length| length.number(0)).unwrap_or(2.54);
        let size = match shape {
            "dot" => MARK * 0.7,
            "rectangle" => MARK * 0.8,
            _ => MARK,
        };
        painter.line(Role::Directive, own, PEN, &[way.at, way.point(long - size, 0.0)]);
        let corners: &[(f64, f64)] = match shape {
            "dot" => return painter.area(Role::Directive, own, &Shape::Circle(way.point(long, 0.0), size)),
            "diamond" => &[(-1.0, 0.0), (0.0, 2.0), (1.0, 0.0), (0.0, -2.0)],
            "rectangle" => &[(-1.0, -2.0), (-1.0, 2.0), (1.0, 2.0), (1.0, -2.0)],
            _ => return painter.stroke(Role::Directive, own, PEN, Dash::Solid, &Shape::Circle(way.point(long, 0.0), size)),
        };
        let corners = corners.iter().map(|(ahead, aside)| way.point(long + ahead * size, aside * size)).collect();
        painter.stroke(Role::Directive, own, PEN, Dash::Solid, &Shape::Loop(corners));
    }

    #[expect(clippy::too_many_arguments, reason = "all of them are what the text depends on")]
    fn label_field(
        &self,
        node: Node,
        scope: Scope,
        meaning: &Meaning,
        label: &str,
        text_at: Point,
        at: Point,
        pages: &Pages,
    ) -> Option<Text> {
        let is_reference = node.arg(0).is_some_and(|name| matches!(name, "Intersheetrefs" | "Intersheet References"));
        let mut place = node.child("at").and_then(point)?;
        let letters = Letters::of(node);
        let text = if is_reference {
            // it moves with the text of its label
            place = place.offset(Point::new(text_at.x - at.x, text_at.y - at.y));
            self.other_pages(pages.0.get(label)?)?
        } else {
            self.field_text(node, scope)?
        };
        if letters.hidden || text.is_empty() {
            return None;
        }
        let role = if is_reference { Role::GlobalLabel } else { Role::Field };
        let mut text = letters.text(role, text, place, super::is_upright(node), PEN);
        text.colour = text.colour.or(meaning.colour.filter(|_| meaning.kind == LabelKind::Directive));
        text.shorten();
        Some(text)
    }

    /// "[2,5]"
    fn other_pages(&self, on: &BTreeSet<usize>) -> Option<String> {
        let rules = self.looks.references.as_ref()?;
        let own = |sheet: &&usize| rules.own_page || **sheet != self.sheet;
        let pages: Vec<&str> = on.iter().filter(own).map(|sheet| self.connected.design.sheets[*sheet].number.as_str()).collect();
        let pages = match &pages[..] {
            [first, _, .., last] if rules.short => format!("{first}..{last}"),
            all => all.join(","),
        };
        Some(format!("{}{pages}{}", rules.before, rules.after))
    }

    /// Text of a field of a label or a box, with its name if that is to be shown.
    fn field_text(&self, node: Node, scope: Scope) -> Option<String> {
        let mut words = node.args().filter_map(Node::as_atom);
        let name = words.next()?;
        let text = self.connected.design.shown(scope, words.next()?);
        let is_named = node.flag("show_name") == Some(true) && !text.is_empty();
        Some(if is_named { format!("{name}: {text}") } else { text })
    }

    pub(super) fn draw_boxes(&self, sheet: &mut SheetDrawing, classes: &mut Classes, nets: &[String]) {
        let places = &self.connected.places[self.sheet].1;
        let design = &self.connected.design;
        for (index, node) in self.root.children("sheet").enumerate() {
            let (Some(at), Some(size)) = (node.child("at").and_then(point), node.child("size").and_then(point)) else { continue };
            let below = self.connected.below.get(&(self.sheet, index)).copied();
            let scope = Scope::Sheet(below.unwrap_or(self.sheet));
            let shape = Shape::rectangle(at, at.offset(size), 0.0);
            let mut painter = Painter::new(self.looks);
            if let Some(ground) = node.child("fill").and_then(|fill| fill.child("color")).and_then(colour) {
                painter.area(Role::BoxGround, Some(ground), &shape);
            }
            let stroke = Stroke::of(node);
            painter.stroke(Role::Box, stroke.colour, stroke.width.unwrap_or(self.looks.line), Dash::Solid, &shape);
            let mut drawing = BoxDrawing { sheet: below, ..BoxDrawing::default() };
            let mut whole = [at.x, at.y, at.x + size.x, at.y + size.y];
            drawing.bounds = shortened(whole);
            for (pin, node) in node.children("pin").enumerate() {
                let island = places.sheet_pins.get(&(index, pin));
                let net = self.net(island);
                let class = classes.of(net, nets);
                let meaning = Meaning { kind: LabelKind::BoxPin, net, is_bus: self.is_bus(island), colour: class.colour };
                drawing.pins.extend(self.label(node, &meaning, scope, &Pages::default()));
            }
            for (order, node) in node.children("property").enumerate() {
                let name = node.arg(0).unwrap_or_default();
                let role = match name {
                    "Sheetname" | "Sheet name" => Role::BoxName,
                    "Sheetfile" | "Sheet file" => Role::BoxFile,
                    // the first files had them in this order, under other names
                    _ if design.pages[design.sheets[self.sheet].page].version <= 20_200_310 => {
                        [Role::BoxName, Role::BoxFile].get(order).copied().unwrap_or(Role::BoxField)
                    }
                    _ => Role::BoxField,
                };
                let (Some(text), Some(at)) = (self.field_text(node, scope), node.child("at").and_then(point)) else { continue };
                if role == Role::BoxName {
                    drawing.name.clone_from(&text);
                }
                let letters = Letters::of(node);
                if letters.hidden || text.is_empty() {
                    continue;
                }
                let text = if role == Role::BoxFile { format!("File: {text}") } else { text };
                let mut text = letters.text(role, text, at, super::is_upright(node), PEN);
                text.shorten();
                whole = joined(whole, text.bounds());
                drawing.ink.texts.push(text);
            }
            drawing.not_fitted = below.is_some_and(|below| design.sheets[below].attributes.dnp);
            if drawing.not_fitted {
                cross_out(&mut painter, drawing.bounds, whole);
            }
            drawing.ink.paints = painter.finish();
            sheet.boxes.push(drawing);
        }
    }
}

/// The cross over something that is not fitted, a little larger than its body and smaller than everything around it. Both are given
/// with the width of their lines.
pub(super) fn cross_out(painter: &mut Painter, body: [f64; 4], whole: [f64; 4]) {
    let margin = |low: usize| (body[low] - whole[low]).max(whole[low + 2] - body[low + 2]).max(0.0);
    let (x, y) = (margin(0), margin(1));
    let x = (x * 0.6).max(y * 0.3);
    let y = (y * 0.6).max(x * 0.3);
    let [left, top, right, bottom] = [body[0] - x, body[1] - y, body[2] + x, body[3] + y];
    for (from, to) in [((left, top), (right, bottom)), ((right, top), (left, bottom))] {
        painter.line(Role::NotFitted, None, 3.0 * PEN, &[Point::new(from.0, from.1), Point::new(to.0, to.1)]);
    }
}

fn kind_of(name: &str) -> Option<LabelKind> {
    Some(match name {
        "label" => LabelKind::Local,
        "global_label" => LabelKind::Global,
        "hierarchical_label" => LabelKind::Hierarchical,
        "directive_label" | "netclass_flag" => LabelKind::Directive,
        _ => return None,
    })
}

/// The little arrow before the text of a hierarchical label, in halves of the size of its text: ahead and aside. What goes into a
/// sheet comes out of the pin at its box, so that has the other one.
fn pointer(shape: &str, is_box_pin: bool) -> [(f64, f64); 6] {
    let is_input = shape == "input";
    match shape {
        "input" | "output" if is_input != is_box_pin => {
            [(0.0, 0.0), (1.0, -1.0), (2.0, -1.0), (2.0, 1.0), (1.0, 1.0), (0.0, 0.0)]
        }
        "input" | "output" => [(2.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.0, -1.0), (1.0, -1.0), (2.0, 0.0)],
        "bidirectional" | "tri_state" => [(0.0, 0.0), (1.0, -1.0), (2.0, 0.0), (1.0, 1.0), (0.0, 0.0), (0.0, 0.0)],
        _ => [(0.0, -1.0), (2.0, -1.0), (2.0, 1.0), (0.0, 1.0), (0.0, -1.0), (0.0, -1.0)],
    }
}

/// Around the text of a label and the place it is at; its frame is not much larger.
fn outline_bounds(ink: &Ink, at: Point, size: f64) -> [f64; 4] {
    let own = around([at]).unwrap_or_default();
    let grown =
        |[left, top, right, bottom]: [f64; 4]| [left - size * 0.4, top - size * 0.4, right + size * 0.4, bottom + size * 0.4];
    ink.bounds()
        .map_or_else(|| grown([own[0] - MARK, own[1] - MARK, own[2] + MARK, own[3] + MARK]), |text| joined(own, grown(text)))
}

//! Symbols: their drawing from the library in the file, pins with their marks and texts, and fields.
use super::ink::{Letters, Painter, Shape, Stroke, Turn, point, turned, turned_drawing};
use super::looks::Kind;
use super::{
    Draft, Ink, MIL, PEN, PinDrawing, Role, SheetDrawing, SymbolDrawing, Text, around, joined, labels, short, shortened,
};
use crate::geometry::Point;
use crate::sch::design::Scope;
use crate::sch::page::{Pin, Placed, Power};
use crate::sexpr::Node;
use std::collections::BTreeMap;

/// Between a pin and the texts beside it, besides what the project says.
const PIN_GAP: f64 = 4.0 * MIL;
/// Half the size of the cross at a pin that must not be connected, and of the space around the end of any pin.
const NOT_CONNECTED: f64 = 15.0 * MIL;

/// How the pins of a symbol show their texts.
struct PinTexts {
    names: bool,
    numbers: bool,
    /// Between a pin and its name inside the body; 0: the names are outside.
    inside: f64,
}

/// A pin as it is on the page.
struct OnPage<'a> {
    node: Node<'a>,
    own: &'a Pin,
    name: &'a str,
    kind: &'a str,
    shape: &'a str,
    at: Point,
    /// From the body to where it is connected.
    out: Point,
}

impl Draft<'_> {
    pub(super) fn draw_symbols(&self, sheet: &mut SheetDrawing) {
        let design = &self.connected.design;
        let library = self.root.children("lib_symbols").flat_map(|library| library.children("symbol"));
        let library: BTreeMap<String, Node> =
            library.map(|symbol| (symbol.arg(0).unwrap_or_default().replace("{slash}", "/"), symbol)).collect();
        for (index, node) in self.root.children("symbol").enumerate() {
            let (placed, known) = design.symbol(self.sheet, index);
            let turn = Turn {
                at: Point::new(f64::from(placed.at.0) / 10_000.0, f64::from(placed.at.1) / 10_000.0),
                matrix: placed.matrix.map(f64::from),
            };
            let reference = design.sheets[self.sheet].symbols[index].0.clone();
            let mut drawing = SymbolDrawing {
                unit: design.reference(self.sheet, index, true).strip_prefix(&reference).unwrap_or_default().to_owned(),
                value: super::plain(&self.value(index)),
                power: known.is_some_and(|known| known.power.is_some() || known.is_virtual) || reference.starts_with('#'),
                not_fitted: design.attributes(self.sheet, index).dnp,
                x: short(turn.at.x),
                y: short(turn.at.y),
                reference,
                ..SymbolDrawing::default()
            };
            let mut painter = Painter::new(self.looks);
            let (mut body, mut whole) = (None, None);
            let own = library.get(placed.own_name.as_ref().unwrap_or(&placed.id)).copied();
            let drawn = own.map(|own| with_pins(own, &library));
            if let (Some(drawn), Some(own)) = (drawn, own) {
                let is_shown = |group: &str| {
                    own.child(group).or_else(|| drawn.child(group)).and_then(|group| group.flag("hide")) != Some(true)
                };
                let names = own.child("pin_names").or_else(|| drawn.child("pin_names"));
                let inside = names.and_then(|names| names.child("offset")).and_then(|offset| offset.number(0));
                let texts = PinTexts {
                    names: is_shown("pin_names"),
                    numbers: is_shown("pin_numbers"),
                    inside: inside.unwrap_or(20.0 * MIL),
                };
                let mut pins = known.map_or(&[][..], |known| &known.pins).iter().enumerate();
                let unit = design.sheets[self.sheet].symbols[index].1;
                let groups = std::iter::once((drawn, 0, 0)).chain(drawn.children("symbol").map(|part| {
                    let mut words = part.arg(0).unwrap_or_default().rsplitn(3, '_').map(|word| word.parse::<u32>().unwrap_or(0));
                    let style = words.next().unwrap_or(0);
                    (part, words.next().unwrap_or(0), style)
                }));
                for (group, of_unit, of_style) in groups {
                    let is_drawn = (of_unit == 0 || of_unit == unit) && (of_style == 0 || of_style == placed.style);
                    for item in group.args().filter(|item| item.is_list()) {
                        if item.name() == "pin" {
                            let Some((number, own)) = pins.next() else { continue };
                            if !is_drawn {
                                continue;
                            }
                            if let Some((pin, ends)) = self.pin(index, number, item, own, placed, &turn, &texts) {
                                whole = around(ends).into_iter().chain(whole).reduce(joined);
                                drawing.pins.push(pin);
                            }
                        } else if is_drawn && !item.args().next().is_some_and(|first| first.is_keyword("private")) {
                            let extent = self.item(index, item, &turn, &mut painter, &mut drawing.ink.texts);
                            body = extent.into_iter().chain(body).reduce(joined);
                        }
                    }
                }
            }
            if drawing.not_fitted
                && let Some(body) = body.or(whole)
            {
                let grown = |[left, top, right, bottom]: [f64; 4], by: f64| [left - by, top - by, right + by, bottom + by];
                let pins = whole.map_or(body, |whole| grown(whole, NOT_CONNECTED));
                labels::cross_out(&mut painter, body, joined(pins, body));
            }
            let body = body.or(whole).unwrap_or([turn.at.x, turn.at.y, turn.at.x, turn.at.y]);
            let whole = whole.map_or(body, |whole| joined(whole, body));
            (drawing.body, drawing.bounds) = (shortened(body), shortened(whole));
            for (number, property) in node.children("property").enumerate() {
                drawing.ink.texts.extend(self.field(index, number, property, &turn, &drawing));
            }
            drawing.ink.paints = painter.finish();
            sheet.symbols.push(drawing);
        }
    }

    /// A line, area or text of a symbol. Returns what it covers.
    fn item(&self, symbol: usize, node: Node, turn: &Turn, painter: &mut Painter, texts: &mut Vec<Text>) -> Option<[f64; 4]> {
        let place = |p: Point| turn.place(Point::new(p.x, -p.y));
        let shown = |node: Node| self.connected.design.shown(Scope::Symbol(self.sheet, symbol), node.arg(0).unwrap_or_default());
        match node.name() {
            "text" => {
                let at = node.child("at")?;
                // unlike everywhere else this angle is in tenths of a degree
                let is_upright = matches!((at.number(2).unwrap_or(0.0) / 10.0).rem_euclid(180.0) as i32, 45..135);
                let mut letters = Letters::of(node);
                let (upright, side) = turned_drawing(turn, is_upright, letters.side);
                letters.side = side;
                let mut text = letters.text(Role::Body, shown(node), place(point(at)?), upright, PEN);
                if letters.hidden || text.text.is_empty() {
                    return None;
                }
                text.shorten();
                let extent = text.bounds();
                texts.push(text);
                Some(extent)
            }
            "text_box" => {
                let (at, size) = (node.child("at").and_then(point)?, node.child("size").and_then(point)?);
                // its height counts down like that of a box on a sheet, against the axis of the symbol
                let (from, to) = (place(at), place(Point::new(at.x + size.x, at.y + size.y)));
                let shape = Shape::rectangle(from, to, 0.0);
                painter.shape(node, &shape, Role::Body, Role::Ground);
                // it is written into the box as that is on the page
                let letters = Letters::of(node);
                let (upright, _) = turned(turn, super::is_upright(node), letters.side);
                texts.extend(self.text_in(node, Role::Body, &shown(node), (from, to), letters, upright));
                around(shape.points())
            }
            _ => {
                let shape = Shape::of(node, turn, true)?;
                painter.shape(node, &shape, Role::Body, Role::Ground);
                let line = Stroke::of(node).width.unwrap_or(0.0).max(0.0) / 2.0;
                around(shape.points()).map(|[left, top, right, bottom]| [left - line, top - line, right + line, bottom + line])
            }
        }
    }

    #[expect(clippy::too_many_arguments, reason = "a pin is described in three places")]
    fn pin(
        &self,
        symbol: usize,
        number: usize,
        node: Node,
        own: &Pin,
        placed: &Placed,
        turn: &Turn,
        texts: &PinTexts,
    ) -> Option<(PinDrawing, [Point; 2])> {
        let place = node.child("at")?;
        let at = turn.place(Point::new(place.number(0)?, -place.number(1)?));
        let long = node.child("length").and_then(|length| length.number(0)).unwrap_or(2.54);
        let quarter = (place.number(2).unwrap_or(0.0).rem_euclid(360.0) / 90.0).round() as usize % 4;
        // from where it is connected to the body
        let inward = turn.turn([(1.0, 0.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 1.0)].map(|(x, y)| Point::new(x, y))[quarter]);
        let (name, kind) = own.function(placed);
        let chosen = node.children("alternate").find(|alternate| alternate.arg(0) == Some(name) && name != own.name);
        let pin = OnPage {
            node,
            own,
            name,
            kind,
            shape: chosen.and_then(|chosen| chosen.arg(2)).or(node.arg(1)).unwrap_or("line"),
            at,
            out: Point::new(-inward.x, -inward.y),
        };
        let to = Point::new(at.x + inward.x * long, at.y + inward.y * long);
        let mut ink = Ink::default();
        if !own.hidden {
            let mut painter = Painter::new(self.looks);
            self.pin_lines(&pin, to, &mut painter);
            ink.paints = painter.finish();
            self.pin_texts(&pin, to, texts, &mut ink.texts);
        }
        let island = self.connected.places[self.sheet].1.pins.get(&(symbol, number));
        let drawing = PinDrawing {
            pads: crate::sch::pads(&own.number),
            name: super::plain(name),
            net: self.net(island),
            x: short(at.x),
            y: short(at.y),
            to: shortened([to.x, to.y]),
            hidden: own.hidden,
            ink,
        };
        Some((drawing, [at, to]))
    }

    /// The line of a pin, and the marks for inverted, clock and so on at its end at the body.
    fn pin_lines(&self, pin: &OnPage, body: Point, painter: &mut Painter) {
        let size = |text: &str| {
            let size = pin.node.child(text).map(|text| Letters::of(text).high).filter(|size| *size > 0.0);
            size.unwrap_or(1.27) / 2.0
        };
        // marks outside of the body go by the number, those inside by the name
        let outside = self.looks.pin_mark.unwrap_or_else(|| size("number"));
        let within = self.looks.pin_mark.unwrap_or_else(|| size("name"));
        let across = if pin.out.x.abs() > 0.5 { Point::new(0.0, -1.0) } else { Point::new(-1.0, 0.0) };
        // `out` towards the connection, `up` to the side where the number stands
        let on =
            |out: f64, up: f64| Point::new(body.x + pin.out.x * out + across.x * up, body.y + pin.out.y * out + across.y * up);
        let mut line = |points: &[Point]| painter.line(Role::Pin, None, PEN, points);
        let from = match pin.shape {
            "inverted" | "inverted_clock" => 2.0 * outside,
            "edge_clock_high" => 2.0 * within,
            _ => 0.0,
        };
        line(&[on(from, 0.0), pin.at]);
        match pin.shape {
            "clock" | "inverted_clock" | "clock_low" => line(&[on(0.0, within), on(-2.0 * within, 0.0), on(0.0, -within)]),
            "edge_clock_high" => line(&[on(0.0, within), on(2.0 * within, 0.0), on(0.0, -within)]),
            _ => {}
        }
        match pin.shape {
            "input_low" | "clock_low" => line(&[on(2.0 * outside, 0.0), on(2.0 * outside, 2.0 * outside), body]),
            "output_low" => line(&[on(0.0, 2.0 * outside), on(2.0 * outside, 0.0)]),
            "non_logic" => {
                line(&[on(-outside, -outside), on(outside, outside)]);
                line(&[on(-outside, outside), on(outside, -outside)]);
            }
            _ => {}
        }
        if pin.kind == "no_connect" {
            for way in [1.0, -1.0] {
                line(&[-NOT_CONNECTED, NOT_CONNECTED].map(|x| pin.at.offset(Point::new(x, x * way))));
            }
        }
        if matches!(pin.shape, "inverted" | "inverted_clock") {
            painter.stroke(Role::Pin, None, PEN, Kind::Solid, &Shape::Circle(on(outside, 0.0), outside));
        }
    }

    /// Name and number: the name inside the body or above the pin, the number above or below it.
    fn pin_texts(&self, pin: &OnPage, body: Point, shown: &PinTexts, texts: &mut Vec<Text>) {
        // the project's share is rounded to whole mils
        let gap = (24.0 * self.looks.text_offset).round() * MIL + PIN_GAP + PEN;
        let is_upright = pin.out.x.abs() < 0.5;
        let middle = Point::new(f64::midpoint(pin.at.x, body.x), f64::midpoint(pin.at.y, body.y));
        let beside = |distance: f64| {
            if is_upright { Point::new(middle.x + distance, middle.y) } else { Point::new(middle.x, middle.y + distance) }
        };
        // a size of nothing is how some libraries hide them
        let has_size = |part: &str| {
            let font = pin.node.child(part).and_then(|part| part.child("effects")).and_then(|effects| effects.child("font"));
            font.and_then(|font| font.child("size")).and_then(|size| size.number(0)) != Some(0.0)
        };
        let has_name = shown.names && !pin.name.is_empty() && has_size("name");
        let has_number = shown.numbers && !pin.own.number.is_empty() && has_size("number");
        let mut write = |part: &str, role: Role, text: &str, at: Point, side: [i8; 2]| {
            let mut letters = pin.node.child(part).map_or_else(|| Letters::of(pin.node), Letters::of);
            letters.side = side;
            let mut text = letters.text(role, text.to_owned(), at, is_upright, PEN);
            // these have the usual lines whatever the file says
            text.pen = PEN;
            text.shorten();
            texts.push(text);
        };
        if has_name && shown.inside > 0.0 {
            let at = Point::new(body.x - pin.out.x * shown.inside, body.y - pin.out.y * shown.inside);
            // away from the pin, read from the left or from below
            let side = if pin.out.x < -0.5 || pin.out.y > 0.5 { -1 } else { 1 };
            write("name", Role::PinName, pin.name, at, [side, 0]);
        } else if has_name {
            write("name", Role::PinName, pin.name, beside(-gap), [0, 1]);
        }
        if has_number {
            let is_below = has_name && shown.inside <= 0.0;
            let (at, side) = if is_below { (beside(gap), -1) } else { (beside(-gap), 1) };
            write("number", Role::PinNumber, &pin.own.number, at, [0, side]);
        }
    }

    /// What a symbol is, or the net that it names. In old files the name is not always what stands beside it, but it is what counts,
    /// and `KiCad` shows that as well.
    fn value(&self, symbol: usize) -> String {
        let design = &self.connected.design;
        let is_power = design.symbol(self.sheet, symbol).1.is_some_and(|library| library.power == Some(Power::Global));
        if is_power { design.power_net(self.sheet, symbol) } else { design.field(self.sheet, symbol, "Value") }
    }

    fn field(&self, symbol: usize, number: usize, node: Node, turn: &Turn, drawing: &SymbolDrawing) -> Option<Text> {
        let mut letters = Letters::of(node);
        let words: Vec<Node> = node.args().take(3).collect();
        let is_private = words.first().is_some_and(|first| first.is_keyword("private"));
        let name = words.get(usize::from(is_private))?.as_atom()?;
        if letters.hidden {
            return None;
        }
        let design = &self.connected.design;
        let (role, text) = match (name, number) {
            ("Reference", _) => (Role::Reference, format!("{}{}", drawing.reference, drawing.unit)),
            ("Value", _) => (Role::Value, self.value(symbol)),
            _ => (Role::Field, design.field(self.sheet, symbol, name)),
        };
        if text.is_empty() || text == "~" {
            return None;
        }
        let text = if node.flag("show_name") == Some(true) { format!("{name}: {text}") } else { text };
        let (upright, side) = turned(turn, super::is_upright(node), letters.side);
        letters.side = side;
        let mut at = node.child("at").and_then(point)?;
        // KiCad centres it in a space that is one and a half lines wider at both ends, but without the gap after the last letter
        let aside = f64::from(-side[0]) * (1.5 * letters.nominal_pen() - letters.pen(PEN) / 1.52 - 0.1 * letters.wide);
        if upright {
            at.y -= aside;
        } else {
            at.x += aside;
        }
        let mut text = letters.text(role, text, at, upright, PEN);
        text.shorten();
        Some(text)
    }
}

/// The symbol that has the drawing: itself, or the one it was made from.
fn with_pins<'a>(symbol: Node<'a>, library: &BTreeMap<String, Node<'a>>) -> Node<'a> {
    let has_own = symbol.children("symbol").next().is_some() || symbol.child("pin").is_some();
    let Some(parent) = symbol.text("extends").filter(|_| !has_own) else { return symbol };
    let parent = parent.replace("{slash}", "/");
    let found = library.iter().find(|(name, _)| **name == parent || name.rsplit(':').next() == Some(&parent));
    found.map_or(symbol, |(_, parent)| *parent)
}

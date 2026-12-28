//! The sheets of a schematic as triangles, made once on a thread of their own, and what is where on them.
use crate::shape::{self, Loop, Patch, Point, distance, is_within, joined};
use eframe::egui::Color32;
use kicad::sheets::{BoxDrawing, Ink, LabelKind, Paint, PinDrawing, Role, SheetDrawing, SymbolDrawing, Text};

/// Everything about a schematic that stays the same while the board runs.
#[derive(Debug, Default)]
pub struct Drawn {
    pub pages: Vec<Page>,
    /// Names of nets and buses. Everything on the pages counts in this list.
    pub nets: Vec<String>,
    /// What is missing in the files or was not understood.
    pub notes: Vec<String>,
}

/// One sheet.
#[derive(Debug, Default)]
pub struct Page {
    pub name: String,
    /// "/", or "/Power/USB/".
    pub path: String,
    /// Its page number as written, which may be any text.
    pub number: String,
    pub parent: Option<usize>,
    /// How far below the first sheet it is.
    pub depth: usize,
    pub width: f32,
    pub height: f32,
    /// In the order they are laid on each other.
    pub(super) layers: Vec<Layer>,
    pub symbols: Vec<Symbol>,
    pub(super) labels: Vec<Label>,
    pub(super) wires: Vec<Wire>,
    pub boxes: Vec<Box>,
    pub(super) spots: Vec<Spot>,
}

/// Triangles that have the same colour and belong to the same thing.
#[derive(Debug)]
pub(super) struct Layer {
    pub role: Role,
    /// The colour that the file gives it.
    pub own: Option<Color32>,
    pub net: Option<usize>,
    /// The symbol it belongs to.
    pub symbol: Option<usize>,
    /// Height of its letters in millimetres; 0 if it is no text.
    pub letters: f32,
    pub patch: Patch,
}

#[derive(Debug)]
pub struct Symbol {
    /// "U1", as on the board.
    pub name: String,
    /// "A", if the part has several.
    pub unit: String,
    pub value: String,
    /// The net that a power symbol names. It is no part.
    pub power: Option<usize>,
    pub is_part: bool,
    pub not_fitted: bool,
    /// Left, top, right and bottom of its drawing, and of that with its pins.
    pub body: [f32; 4],
    pub bounds: [f32; 4],
    pub pins: Vec<Pin>,
    /// Its reference and its value on the sheet.
    words: Vec<[f32; 4]>,
    pub(super) spot: Option<([f32; 4], i8)>,
}

#[derive(Debug)]
pub struct Pin {
    pub pads: Vec<String>,
    pub name: String,
    pub net: Option<usize>,
    pub(super) ends: [Point; 2],
}

#[derive(Debug)]
pub(super) struct Label {
    pub net: Option<usize>,
    pub bounds: [f32; 4],
}

#[derive(Debug)]
pub(super) struct Wire {
    pub net: usize,
    lines: Vec<Loop>,
    bounds: [f32; 4],
}

/// The box that stands for another sheet.
#[derive(Debug)]
pub struct Box {
    pub sheet: Option<usize>,
    pub name: String,
    pub bounds: [f32; 4],
}

/// A free place for the voltage of a net.
#[derive(Debug)]
pub(super) struct Spot {
    pub net: usize,
    pub room: [f32; 4],
    pub upright: bool,
    /// The number begins here rather than in the middle, because it stands beside something: -1 left, 1 right.
    pub side: i8,
}

/// What is under the mouse, by its place in the lists of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Under {
    Pin(usize, usize),
    Symbol(usize),
    Net(usize),
    Box(usize),
}

/// Lines wider than this many millimetres have round ends that can be seen.
const THICK: f32 = 0.2;

fn small(value: f64) -> f32 {
    value as f32
}

fn colour([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Around a middle.
fn room(x: f64, y: f64, width: f64, height: f64) -> [f32; 4] {
    [x - width / 2.0, y - height / 2.0, x + width / 2.0, y + height / 2.0].map(small)
}

fn loops(text: &Text) -> Vec<Loop> {
    text.strokes().into_iter().map(|stroke| stroke.into_iter().map(|point| point.map(small)).collect()).collect()
}

/// Collects layers: everything of the same owner that looks the same is one.
#[derive(Default)]
struct Pile {
    grounds: Vec<Layer>,
    lines: Vec<Layer>,
    letters: Vec<Layer>,
}

impl Pile {
    fn paint(&mut self, paint: &Paint, net: Option<usize>, symbol: Option<usize>) {
        let pieces = shape::pieces(&paint.d);
        let patch = match small(paint.width) {
            width if width > THICK => Patch::lines(&pieces, width),
            width if width > 0.0 => Patch::thin_lines(&pieces, width),
            _ => Patch::areas(&pieces),
        };
        let layer = Layer { role: paint.role, own: paint.colour.map(colour), net, symbol, letters: 0.0, patch };
        if paint.role.is_ground() { self.grounds.push(layer) } else { self.lines.push(layer) }
    }

    fn texts<'a>(&mut self, texts: impl Iterator<Item = &'a Text>, net: Option<usize>, symbol: Option<usize>) {
        let mut groups: Vec<(&Text, Vec<Loop>)> = Vec::new();
        for text in texts {
            let is_like = |other: &Text| {
                (other.role, other.colour) == (text.role, text.colour)
                    && (other.high - text.high).abs() < 1e-3
                    && (other.pen - text.pen).abs() < 1e-3
            };
            match groups.iter_mut().find(|(other, _)| is_like(other)) {
                Some((_, all)) => all.extend(loops(text)),
                None => groups.push((text, loops(text))),
            }
        }
        for (text, lines) in groups {
            let patch = Patch::thin_lines(&lines, small(text.pen));
            let own = text.colour.map(colour);
            self.letters.push(Layer { role: text.role, own, net, symbol, letters: small(text.high), patch });
        }
    }

    fn ink(&mut self, ink: &Ink, net: Option<usize>, symbol: Option<usize>) {
        ink.paints.iter().for_each(|paint| self.paint(paint, net, symbol));
        self.texts(ink.texts.iter(), net, symbol);
    }
}

impl Drawn {
    pub fn new(schematic: &kicad::Schematic) -> Self {
        let mut pages: Vec<Page> = schematic.sheets.iter().map(Page::new).collect();
        for index in 0..pages.len() {
            let above = std::iter::successors(pages[index].parent, |parent| pages[*parent].parent);
            pages[index].depth = above.take(pages.len()).count();
        }
        Self { pages, nets: schematic.nets.clone(), notes: schematic.notes.clone() }
    }

    /// Sheets that show a part: its name, or one of its pads.
    pub fn sheets_with(&self, part: &str) -> impl Iterator<Item = usize> {
        let has = move |page: &Page| page.symbols.iter().any(|symbol| symbol.is_part && symbol.name == part);
        self.pages.iter().enumerate().filter(move |(_, page)| has(page)).map(|(index, _)| index)
    }
}

impl Page {
    fn new(sheet: &SheetDrawing) -> Self {
        let mut pile = Pile::default();
        pile.ink(&sheet.frame, None, None);
        pile.ink(&sheet.notes, None, None);
        for own in &sheet.boxes {
            pile.ink(&own.ink, None, None);
        }
        for (index, symbol) in sheet.symbols.iter().enumerate() {
            let power = symbol.pins.first().and_then(|pin| pin.net).filter(|_| symbol.power);
            pile.ink(&symbol.ink, power, Some(index));
            // all pins of a net together: a chip has hundreds of them
            let mut nets: Vec<Option<usize>> = symbol.pins.iter().map(|pin| pin.net).collect();
            nets.sort_unstable();
            nets.dedup();
            for net in nets {
                let own = || symbol.pins.iter().filter(|pin| pin.net == net);
                own().flat_map(|pin| &pin.ink.paints).for_each(|paint| pile.paint(paint, net, Some(index)));
                pile.texts(own().flat_map(|pin| &pin.ink.texts), net, Some(index));
            }
        }
        for wire in &sheet.wires {
            wire.paints.iter().for_each(|paint| pile.paint(paint, wire.net, None));
        }
        sheet.no_connects.iter().for_each(|paint| pile.paint(paint, None, None));
        let labels = || sheet.labels.iter().chain(sheet.boxes.iter().flat_map(|own| &own.pins));
        labels().for_each(|label| pile.ink(&label.ink, label.net, None));
        let Pile { grounds, lines, letters } = pile;
        let spots = sheet.spots.iter().map(|spot| {
            let (width, height) = if spot.upright { (spot.height, spot.width) } else { (spot.width, spot.height) };
            // beside a label the number begins at it, along a wire it stands in the middle
            let side = if spot.width > 5.5 || spot.upright {
                0
            } else if spot.at[0] < spot.x - spot.width / 2.0 {
                -1
            } else {
                i8::from(spot.at[0] > spot.x + spot.width / 2.0)
            };
            Spot { net: spot.net, room: room(spot.x, spot.y, width, height), upright: spot.upright, side }
        });
        Self {
            name: sheet.name.clone(),
            path: sheet.path.clone(),
            number: sheet.page.clone(),
            parent: sheet.parent,
            depth: 0,
            width: small(sheet.width),
            height: small(sheet.height),
            layers: grounds.into_iter().chain(lines).chain(letters).filter(|layer| !layer.patch.corners.is_empty()).collect(),
            symbols: sheet.symbols.iter().map(Symbol::new).collect(),
            labels: labels()
                .filter(|label| label.kind != LabelKind::Directive)
                .map(|label| Label { net: label.net, bounds: label.bounds.map(small) })
                .collect(),
            wires: sheet.wires.iter().filter(|wire| !wire.bus).filter_map(|wire| Wire::new(wire.net?, &wire.paints)).collect(),
            boxes: sheet.boxes.iter().map(Box::new).collect(),
            spots: spots.collect(),
        }
    }

    /// The thing at a point, small ones before large ones. `slack`: by how much a hand may miss it.
    pub fn at(&self, point: Point, slack: f32) -> Option<Under> {
        let mut near: Option<(f32, Under)> = None;
        for (index, symbol) in self.symbols.iter().enumerate().filter(|(_, symbol)| is_within(symbol.bounds, point, slack)) {
            for (number, pin) in symbol.pins.iter().enumerate() {
                let away = distance(&pin.ends, point);
                if away <= slack && near.is_none_or(|(best, _)| away < best) {
                    let under = if symbol.is_part { Some(Under::Pin(index, number)) } else { pin.net.map(Under::Net) };
                    near = under.map(|under| (away, under)).or(near);
                }
            }
        }
        for wire in self.wires.iter().filter(|wire| is_within(wire.bounds, point, slack)) {
            for line in &wire.lines {
                let away = distance(line, point);
                // where a wire meets a pin, the pin is meant
                if away <= slack && near.is_none_or(|(best, _)| away < best - 1e-4) {
                    near = Some((away, Under::Net(wire.net)));
                }
            }
        }
        if let Some((_, under)) = near {
            return Some(under);
        }
        if let Some(net) = self.labels.iter().find(|label| is_within(label.bounds, point, 0.0)).and_then(|label| label.net) {
            return Some(Under::Net(net));
        }
        let size = |[left, top, right, bottom]: [f32; 4]| (right - left) * (bottom - top);
        let symbols = self.symbols.iter().enumerate();
        let hit = symbols
            .filter(|(_, own)| is_within(own.body, point, slack) || own.words.iter().any(|word| is_within(*word, point, 0.0)));
        let smallest = hit.min_by(|(_, a), (_, b)| size(a.body).total_cmp(&size(b.body)));
        if let Some((index, symbol)) = smallest {
            return if symbol.is_part { Some(Under::Symbol(index)) } else { symbol.power.map(Under::Net) };
        }
        self.boxes.iter().position(|own| is_within(own.bounds, point, slack)).map(Under::Box)
    }

    /// Around a piece of a net on this sheet: one that is in sight already, else its longest wire or a label.
    pub fn piece_of_net(&self, net: usize, sight: Option<[f32; 4]>) -> Option<[f32; 4]> {
        let wires = self.wires.iter().filter(|wire| wire.net == net);
        let lines = wires.flat_map(|wire| &wire.lines).map(|line| shape::around(line.iter().copied()));
        let labels = self.labels.iter().filter(|label| label.net == Some(net)).map(|label| label.bounds);
        let pins = self.symbols.iter().flat_map(|symbol| &symbol.pins).filter(|pin| pin.net == Some(net));
        let pieces: Vec<[f32; 4]> = lines.chain(labels).chain(pins.map(|pin| shape::around(pin.ends))).collect();
        let meets = |a: &[f32; 4], b: &[f32; 4]| a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
        let size = |a: &[f32; 4]| (a[2] - a[0]) + (a[3] - a[1]);
        let seen = pieces.iter().find(|piece| sight.is_some_and(|sight| meets(piece, &sight)));
        seen.or_else(|| pieces.iter().max_by(|a, b| size(a).total_cmp(&size(b)))).copied()
    }

    /// Around the units of a part on this sheet, or around one of its pins.
    pub fn bounds_of_part(&self, part: &str, pad: Option<&str>) -> Option<[f32; 4]> {
        let own = || self.symbols.iter().filter(|symbol| symbol.is_part && symbol.name == part);
        let pin = pad.and_then(|pad| own().flat_map(|symbol| &symbol.pins).find(|pin| pin.pads.iter().any(|own| own == pad)));
        pin.map(|pin| shape::around(pin.ends)).or_else(|| own().map(|symbol| symbol.bounds).reduce(joined))
    }
}

impl Wire {
    fn new(net: usize, paints: &[Paint]) -> Option<Self> {
        let lines: Vec<Loop> =
            paints.iter().filter(|paint| paint.width > 0.0).flat_map(|paint| shape::pieces(&paint.d)).collect();
        let bounds = lines.iter().map(|line| shape::around(line.iter().copied())).reduce(joined)?;
        Some(Self { net, lines, bounds })
    }
}

impl Box {
    fn new(own: &BoxDrawing) -> Self {
        Self { sheet: own.sheet, name: own.name.clone(), bounds: own.bounds.map(small) }
    }
}

impl Symbol {
    fn new(symbol: &SymbolDrawing) -> Self {
        let words = symbol.ink.texts.iter().filter(|text| matches!(text.role, Role::Reference | Role::Value));
        Self {
            name: symbol.reference.clone(),
            unit: symbol.unit.clone(),
            value: symbol.value.clone(),
            power: symbol.pins.first().and_then(|pin| pin.net).filter(|_| symbol.power),
            is_part: !symbol.power,
            not_fitted: symbol.not_fitted,
            body: symbol.body.map(small),
            bounds: symbol.bounds.map(small),
            pins: symbol.pins.iter().map(Pin::new).collect(),
            words: words.map(|text| text.bounds().map(small)).collect(),
            spot: symbol.spot.as_ref().map(|spot| (room(spot.x, spot.y, spot.width, spot.height), spot.side)),
        }
    }
}

impl Pin {
    fn new(pin: &PinDrawing) -> Self {
        let ends = [[pin.x, pin.y], pin.to].map(|end| end.map(small));
        Self { pads: pin.pads.clone(), name: pin.name.clone(), net: pin.net, ends }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A sheet with one of everything that can be drawn, from the tests of `kicad`.
    fn drawn() -> Drawn {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kicad/tests/files/look/look.kicad_sch");
        Drawn::new(&kicad::draw_schematic(&file, None).unwrap())
    }

    #[test]
    fn a_hand_finds_what_is_under_it() {
        let drawn = drawn();
        let page = &drawn.pages[0];
        let at = |x: f32, y: f32| page.at([x, y], 0.4);
        // the first resistor lies from 17.78 to 22.86, its first pin begins 5.08 to the left
        let Some(Under::Pin(symbol, pin)) = at(14.0, 167.7) else { panic!("{:?}", at(14.0, 167.7)) };
        assert_eq!((page.symbols[symbol].name.as_str(), page.symbols[symbol].pins[pin].pads[0].as_str()), ("R1", "1"));
        let Some(Under::Symbol(body)) = at(20.3, 167.9) else { panic!("{:?}", at(20.3, 167.9)) };
        assert_eq!(body, symbol);
        // a wire, and the wire that crosses it with a junction
        let (Some(Under::Net(wire)), Some(Under::Net(other))) = (at(330.0, 83.9), at(325.0, 90.0)) else { panic!("no wires") };
        assert_eq!(wire, other);
        // a power symbol is its net, whether its arrow or its name is hit
        let Some(Under::Net(net)) = at(20.32, 189.0) else { panic!("{:?}", at(20.32, 189.0)) };
        assert_eq!(drawn.nets[net], "+3V3");
        let Some(Under::Box(sheet)) = at(332.0, 192.0) else { panic!("{:?}", at(332.0, 192.0)) };
        let below = page.boxes[sheet].sheet.unwrap();
        assert_eq!(
            (drawn.pages[below].name.as_str(), drawn.pages[below].parent, drawn.pages[below].depth),
            ("Inside", Some(0), 1)
        );
        assert_eq!(at(300.0, 250.0), None);
    }

    #[test]
    fn nets_and_parts_are_found_on_a_sheet() {
        let drawn = drawn();
        let page = &drawn.pages[0];
        assert_eq!(drawn.sheets_with("U1").collect::<Vec<_>>(), [0]);
        let pin = page.bounds_of_part("R1", Some("1")).unwrap();
        assert!((pin[0] - 12.7).abs() < 0.01 && (pin[2] - 17.78).abs() < 0.01, "{pin:?}");
        let whole = page.bounds_of_part("R1", None).unwrap();
        assert!(whole[0] < pin[0] + 0.01 && whole[2] > pin[2] + 5.0);
        assert_eq!(page.bounds_of_part("R99", None), None);
        // the piece of a net that is in sight already is good enough
        let net = drawn.nets.iter().position(|net| net == "+3V3").unwrap();
        let sight = [190.0, 180.0, 205.0, 200.0];
        let near = page.piece_of_net(net, Some(sight)).unwrap();
        assert!(near[0] >= sight[0] && near[2] <= sight[2], "{near:?}");
    }

    #[test]
    fn everything_has_triangles_and_letters_know_their_size() {
        for page in &drawn().pages {
            assert!(page.layers.iter().all(|layer| !layer.patch.triangles.is_empty()));
            let first_line = page.layers.iter().position(|layer| !layer.role.is_ground()).unwrap();
            assert!(page.layers[first_line..].iter().all(|layer| !layer.role.is_ground()), "grounds lie below");
            assert!(page.layers.iter().any(|layer| layer.letters > 1.0));
        }
    }
}

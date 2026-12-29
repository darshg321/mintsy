//! Reads the copper out of a `.kicad_pcb`: tracks, arcs, vias, pads, filled zones and drawings on copper.
use crate::arrow;
use crate::bridges::{self, Bridge};
use crate::geometry::{Bounds, Point, Shape, arc, bezier};
use crate::netlist::{Component, Netlist, Pin, function_name, natural_key, without_pad};
use crate::sexpr::{self, Node};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::path::Path;

/// The newest format this was written for: `KiCad` 10.0.
const NEWEST: u32 = 20260206;

/// Format of the first release that is read completely, `KiCad` 6.
const OLDEST: u32 = 20211014;

/// `KiCad` 6. Before it, filled areas were drawn with a round pen of the zone's smallest width.
const SHARP_FILLS: u32 = 20_211_014;

/// One bit per copper layer, F.Cu first and B.Cu last.
pub type Layers = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Track,
    Via,
    Pad,
    Zone,
    Drawing,
}

/// One piece of copper; all its shapes are joined.
#[derive(Debug)]
pub struct Item {
    pub what: What,
    pub layers: Layers,
    pub shapes: Vec<Shape>,
    /// The net `KiCad` believes it is on. Only used to order the work and to describe shorts.
    pub net: String,
    /// Index into `Pcb::pads`.
    pub pad: Option<usize>,
    /// Index into `Pcb::bridges`, for copper with which a footprint joins its own pads.
    pub bridge: Option<usize>,
}

impl Item {
    /// `None` if there is no copper in it.
    pub fn bounds(&self) -> Option<Bounds> {
        self.shapes.iter().filter(|shape| !shape.is_empty()).map(|shape| shape.bounds).reduce(Bounds::joined)
    }
}

/// A pad with copper.
#[derive(Debug)]
pub struct Pad {
    pub reference: String,
    /// Empty for copper without a pin.
    pub number: String,
    /// Net name written in the board file. `None` for unused pads.
    pub net: Option<String>,
}

#[derive(Debug, Default)]
pub struct Pcb {
    pub items: Vec<Item>,
    pub pads: Vec<Pad>,
    /// References of all footprints.
    pub footprints: Vec<String>,
    pub layer_names: Vec<String>,
    /// Footprints that join pads of their own.
    pub bridges: Vec<Bridge>,
    /// The footprints, with what their pads say about pins and nets.
    pub parts: Vec<Component>,
    /// Texts drawn on copper.
    texts: usize,
    /// Things that were not understood or limit the comparison.
    pub notes: Vec<String>,
}

impl Pcb {
    pub fn load(path: &Path) -> Result<Self> {
        let text = host::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("cannot understand {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let tree = sexpr::parse(text)?;
        let root = tree.root();
        if root.name() != "kicad_pcb" {
            bail!("not a KiCad board (starts with '{}')", root.name());
        }
        let reader = Reader::new(root)?;
        let mut pcb = Self { layer_names: reader.layers.clone(), ..Self::default() };
        let version = reader.version;
        if version > NEWEST {
            let note = format!(
                "the board file has a newer format ({version}) than BoardSim knows ({NEWEST}); what is new in it is not seen"
            );
            pcb.notes.push(note);
        } else if version < OLDEST {
            pcb.notes.push(format!(
                "the board file has the format {version}, from before KiCad 6; its copper may not be read completely"
            ));
        }
        let mut unfilled = 0;
        for node in root.args() {
            match node.name() {
                "segment" | "arc" => reader.track(node, &mut pcb),
                "via" => reader.via(node, &mut pcb),
                "zone" => unfilled += usize::from(!reader.zone(node, &mut pcb)),
                "footprint" | "module" => unfilled += reader.footprint(node, &mut pcb),
                name if name.starts_with("gr_") => reader.drawing(node, &Place::default(), &mut pcb),
                _ => {}
            }
        }
        if unfilled > 0 {
            pcb.notes.push(format!("{unfilled} copper zones have no fill: press B in KiCad's board editor and save"));
        }
        if pcb.texts > 0 {
            pcb.notes.push(format!("{} texts on copper are not checked for shorts", pcb.texts));
        }
        pcb.items.retain(|item| item.layers != 0 && item.bounds().is_some());
        Ok(pcb)
    }

    /// What the board says about its parts, for a project without a schematic.
    pub fn netlist(&self) -> Netlist {
        // holes and logos that nobody has numbered are "REF**"
        let has_name = |part: &&Component| !part.reference.is_empty() && !part.reference.contains('*');
        let mut nets: BTreeMap<String, Vec<(usize, Pin)>> = BTreeMap::new();
        let mut components: Vec<Component> = self.parts.iter().filter(has_name).cloned().collect();
        for (index, part) in components.iter_mut().enumerate() {
            let (on_net, alone): (Vec<Pin>, Vec<Pin>) =
                std::mem::take(&mut part.pins).into_iter().partition(|pin| pin.net.is_some());
            part.pins = alone;
            for pin in on_net {
                nets.entry(pin.net.clone().unwrap_or_default()).or_default().push((index, pin));
            }
        }
        let mut nets: Vec<_> = nets.into_iter().collect();
        nets.sort_by_cached_key(|(name, _)| natural_key(name));
        let notes = vec!["there is no schematic: parts, pins and nets are those of the board file".to_owned()];
        Netlist { notes, ..Netlist::assemble(components, nets) }
    }

    /// Tells the parts what is marked at the pads of their footprints, and where these are.
    pub fn mark(&self, netlist: &mut Netlist) {
        for part in self.parts.iter().filter(|part| part.marks.is_some() || !part.places.is_empty()) {
            if let Some(component) = netlist.components.iter_mut().find(|component| component.reference == part.reference) {
                component.marks.clone_from(&part.marks);
                component.places.clone_from(&part.places);
            }
        }
    }
}

/// More pads than a button or a small connector has: their places say nothing that is asked for.
const FEW_PADS: usize = 8;

/// The place of each pad with a number; of several with the same one the middle.
fn places(footprint: Node) -> BTreeMap<String, (f64, f64)> {
    let mut found: BTreeMap<String, Vec<(f64, f64)>> = BTreeMap::new();
    for pad in footprint.children("pad") {
        let place = pad.child("at").and_then(|at| Some((at.number(0)?, at.number(1)?)));
        if let (Some(number), Some(place)) = (pad.arg(0).filter(|number| !number.is_empty()), place) {
            found.entry(number.to_owned()).or_default().push(place);
        }
    }
    if found.len() > FEW_PADS {
        return BTreeMap::new();
    }
    let middle = |all: Vec<(f64, f64)>| {
        let count = all.len() as f64;
        (all.iter().map(|place| place.0).sum::<f64>() / count, all.iter().map(|place| place.1).sum::<f64>() / count)
    };
    found.into_iter().map(|(number, all)| (number, middle(all))).collect()
}

/// Where a footprint sits.
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub at: Point,
    pub degrees: f64,
}

impl Default for Place {
    fn default() -> Self {
        Self { at: Point::new(0.0, 0.0), degrees: 0.0 }
    }
}

impl Place {
    pub fn of(node: Node) -> Self {
        let number = |index| node.child("at").and_then(|at| at.number(index)).unwrap_or(0.0);
        Self { at: Point::new(number(0), number(1)), degrees: number(2) }
    }

    pub fn apply(&self, p: Point) -> Point {
        p.rotated(self.degrees).offset(self.at)
    }

    /// Where a pad of this footprint is on the board. Its angle is stored absolute, its position relative to the footprint.
    pub fn of_pad(&self, pad: Node) -> Self {
        let own = Self::of(pad);
        Self { at: self.apply(own.at), degrees: own.degrees }
    }
}

pub struct Reader {
    /// Format of the file, a date such as 20241229.
    pub version: u32,
    /// Copper layer names, top to bottom.
    pub layers: Vec<String>,
    /// Net codes, up to `KiCad` 9. Later files name the net directly.
    nets: BTreeMap<String, String>,
}

impl Reader {
    pub fn new(root: Node) -> Result<Self> {
        let mut layers: Vec<String> = root
            .child("layers")
            .into_iter()
            .flat_map(Node::args)
            .filter_map(|layer| layer.arg(0))
            .filter(|name| name.ends_with(".Cu"))
            .map(str::to_owned)
            .collect();
        let rank = |name: &str| match name {
            "F.Cu" => 0,
            "B.Cu" => 1000,
            inner => inner.trim_start_matches("In").trim_end_matches(".Cu").parse().unwrap_or(500),
        };
        layers.sort_by_key(|name| rank(name));
        if layers.is_empty() || layers.len() > 64 {
            bail!("the board lists {} copper layers", layers.len());
        }
        let nets = root.children("net").filter_map(|net| Some((net.arg(0)?.to_owned(), net.arg(1)?.to_owned())));
        let version = root.child("version").and_then(|version| version.number(0)).unwrap_or(0.0) as u32;
        Ok(Self { version, layers, nets: nets.collect() })
    }

    /// `KiCad` 10 calls it "net", earlier versions have a number there and repeat the name of a zone in "`net_name`".
    pub fn net(&self, node: Node) -> String {
        node.text("net_name").map_or_else(
            || {
                let named = node.text("net").unwrap_or_default();
                self.nets.get(named).cloned().unwrap_or_else(|| named.to_owned())
            },
            str::to_owned,
        )
    }

    fn all_layers(&self) -> Layers {
        u64::MAX >> (64 - self.layers.len())
    }

    fn bit(&self, name: &str) -> Option<usize> {
        self.layers.iter().position(|layer| layer == name)
    }

    /// Copper layers named by `(layer ..)` or `(layers ..)`.
    pub fn layers_of(&self, node: Node) -> Layers {
        let mut set = 0;
        for name in ["layer", "layers"].into_iter().flat_map(|list| node.children(list)).flat_map(Node::args) {
            let name = name.as_atom().unwrap_or_default();
            set |= match name {
                "*.Cu" => self.all_layers(),
                "F&B.Cu" => 1 | 1 << (self.layers.len() - 1),
                name => self.bit(name).map_or(0, |bit| 1 << bit),
            };
        }
        set
    }

    /// First and last copper layer of a via.
    pub fn span(&self, via: Node) -> (usize, usize) {
        let layers = self.layers_of(via);
        if layers == 0 {
            return (0, self.layers.len() - 1);
        }
        (layers.trailing_zeros() as usize, 63 - layers.leading_zeros() as usize)
    }

    /// The filled areas of a zone, and the layers that each is on.
    pub fn areas(&self, zone: Node) -> Vec<(Layers, Shape)> {
        let (pen, whole) = (pen_of_areas(self.version, zone) / 2.0, self.layers_of(zone));
        let area = |area: Node| {
            // before KiCad 6 a zone had one layer, written on the zone itself
            let layers = if area.child("layer").is_some() { self.layers_of(area) } else { whole };
            (layers, Shape::polygon(points(area), pen))
        };
        zone.children("filled_polygon").map(area).collect()
    }

    fn track(&self, node: Node, pcb: &mut Pcb) {
        let Some(points) = track(node) else { return };
        let shapes = vec![Shape::stroke(points, width(node) / 2.0)];
        let (net, layers) = (self.net(node), self.layers_of(node));
        pcb.items.push(Item { what: What::Track, layers, shapes, net, pad: None, bridge: None });
    }

    fn via(&self, node: Node, pcb: &mut Pcb) {
        let Some(at) = point(node, "at") else { return };
        let radius = node.child("size").and_then(|size| size.number(0)).unwrap_or(0.0) / 2.0;
        // a via joins every layer it is drilled through
        let (top, bottom) = self.span(node);
        let layers = (top..=bottom).fold(0, |set, bit| set | 1 << bit);
        let shapes = vec![Shape::stroke(vec![at], radius)];
        pcb.items.push(Item { what: What::Via, layers, shapes, net: self.net(node), pad: None, bridge: None });
    }

    /// Adds the filled areas. False if the zone should have copper but was never filled.
    fn zone(&self, node: Node, pcb: &mut Pcb) -> bool {
        let (net, areas) = (self.net(node), self.areas(node));
        let is_filled = !areas.is_empty();
        pcb.items.extend(areas.into_iter().map(|(layers, shape)| Item {
            what: What::Zone,
            layers,
            shapes: vec![shape],
            net: net.clone(),
            pad: None,
            bridge: None,
        }));
        is_filled || node.child("keepout").is_some() || self.layers_of(node) == 0
    }

    /// Returns how many of its zones are unfilled.
    fn footprint(&self, node: Node, pcb: &mut Pcb) -> usize {
        let place = Place::of(node);
        let reference = text_of(node, "Reference").unwrap_or_default();
        let value = text_of(node, "Value").unwrap_or_default();
        pcb.footprints.push(reference.to_owned());
        let fields = node.children("property").filter_map(|property| Some((property.arg(0)?, property.arg(1)?)));
        let fields = fields.filter(|(name, text)| !matches!(*name, "Reference" | "Value") && !text.is_empty());
        let mut words = node.children("attr").flat_map(Node::args).filter_map(Node::as_atom);
        pcb.parts.push(Component {
            reference: reference.to_owned(),
            value: if value == "~" { String::new() } else { value.to_owned() },
            footprint: node.arg(0).unwrap_or_default().to_owned(),
            symbol: ":".to_owned(),
            description: text_of(node, "Description").or(node.text("descr")).unwrap_or_default().to_owned(),
            fields: fields.map(|(name, text)| (name.to_owned(), text.to_owned())).collect(),
            fitted: !words.any(|word| word == "dnp"),
            marks: arrow::of_footprint(node),
            places: places(node),
            ..Component::default()
        });
        let first = pcb.items.len();
        let mut unfilled = 0;
        for child in node.args() {
            match child.name() {
                "pad" => self.pad(child, &place, reference, pcb),
                "zone" => unfilled += usize::from(!self.zone(child, pcb)),
                name if name.starts_with("fp_") => self.drawing(child, &place, pcb),
                _ => {}
            }
        }
        bridges::find(pcb, first, reference, node.child("net_tie_pad_groups").is_some());
        unfilled
    }

    fn pad(&self, node: Node, place: &Place, reference: &str, pcb: &mut Pcb) {
        let layers = self.layers_of(node);
        if layers == 0 || node.arg(1) == Some("np_thru_hole") {
            return;
        }
        let shapes = pad_copper(node, &place.of_pad(node));
        if node.child("padstack").is_some() {
            pcb.notes.push(format!("{reference} has pads that differ per layer; the front shape is used on all"));
        }
        // an item without copper would leave its pad pointing at nothing
        if shapes.is_empty() {
            return;
        }
        let item = Item { what: What::Pad, layers, shapes, net: self.net(node), pad: Some(pcb.pads.len()), bridge: None };
        let net = Some(item.net.clone()).filter(|net| !net.is_empty());
        let number = node.arg(0).unwrap_or_default();
        pcb.pads.push(Pad { reference: reference.to_owned(), number: number.to_owned(), net: net.clone() });
        if let Some(part) = pcb.parts.last_mut().filter(|_| !number.is_empty()) {
            // without a symbol the pads may be called after what they are for, "EN" or "VMOT"
            let named = if is_name(number) { number } else { "" };
            let function = node.text("pinfunction").map_or(named, |function| without_pad(function, number));
            part.pins.push(Pin {
                number: number.to_owned(),
                function: function_name(function),
                kind: node.text("pintype").unwrap_or_default().trim_end_matches("+no_connect").to_owned(),
                net,
                unit: 0,
            });
        }
        pcb.items.push(item);
    }

    fn drawing(&self, node: Node, place: &Place, pcb: &mut Pcb) {
        let layers = self.layers_of(node);
        if layers == 0 {
            return;
        }
        if node.name().ends_with("text") || node.name().ends_with("text_box") {
            pcb.texts += 1;
            return;
        }
        let shapes = outline(node).into_iter().map(|outline| placed(outline, place)).collect();
        let net = self.net(node);
        pcb.items.push(Item { what: What::Drawing, layers, shapes, net, pad: None, bridge: None });
    }
}

/// Points, filled, pen radius.
pub type Outline = (Vec<Point>, bool, f64);

pub fn placed((points, filled, radius): Outline, place: &Place) -> Shape {
    let points = points.into_iter().map(|p| place.apply(p)).collect();
    if filled { Shape::polygon(points, radius) } else { Shape::stroke(points, radius) }
}

/// Width of the pen that the areas of a zone were filled with. The copper reaches half of it beyond the outline in the file.
pub fn pen_of_areas(version: u32, zone: Node) -> f64 {
    let is_sharp = version >= SHARP_FILLS || zone.flag("filled_areas_thickness") == Some(false);
    zone.child("min_thickness").and_then(|width| width.number(0)).filter(|_| !is_sharp).unwrap_or(0.0)
}

/// The copper of a pad that is at this place on the board.
pub fn pad_copper(node: Node, place: &Place) -> Vec<Shape> {
    pad_shapes(node).into_iter().map(|outline| placed(outline, place)).filter(|shape| !shape.is_empty()).collect()
}

/// What is written at a footprint: "Reference", "Value"... Up to `KiCad` 7 these are texts, and not properties.
pub fn text_of<'a>(footprint: Node<'a>, name: &str) -> Option<&'a str> {
    let is_it = |own: &Node| own.arg(0).is_some_and(|own| own.eq_ignore_ascii_case(name));
    let own = |kind: &str| footprint.children(kind).find(is_it)?.arg(1);
    own("property").or_else(|| own("fp_text"))
}

/// The centre line of a track, an arc in short pieces.
pub fn track(node: Node) -> Option<Vec<Point>> {
    let (start, end) = (point(node, "start")?, point(node, "end")?);
    Some(point(node, "mid").map_or_else(|| vec![start, end], |mid| arc(start, mid, end)))
}

pub fn point(node: Node, name: &str) -> Option<Point> {
    let child = node.child(name)?;
    Some(Point::new(child.number(0)?, child.number(1)?))
}

pub fn width(node: Node) -> f64 {
    let stroke = node.child("stroke").and_then(|stroke| stroke.child("width"));
    stroke.or_else(|| node.child("width")).and_then(|width| width.number(0)).unwrap_or(0.0)
}

/// The corner list of a polygon, with any arcs in it flattened.
pub fn points(node: Node) -> Vec<Point> {
    let mut points = Vec::new();
    for corner in node.child("pts").into_iter().flat_map(Node::args) {
        if corner.name() == "arc" {
            if let (Some(a), Some(b), Some(c)) = (point(corner, "start"), point(corner, "mid"), point(corner, "end")) {
                points.extend(arc(a, b, c));
            }
        } else if let (Some(x), Some(y)) = (corner.number(0), corner.number(1)) {
            points.push(Point::new(x, y));
        }
    }
    points
}

/// Shape of a `gr_*`, `fp_*` or custom pad primitive, in its own coordinates.
pub fn outline(node: Node) -> Option<Outline> {
    let kind = node.name().split_once('_')?.1;
    let filled = node.text("fill").is_some_and(|fill| !matches!(fill, "no" | "none" | "false"));
    let radius = width(node) / 2.0;
    let (start, end) = (point(node, "start"), point(node, "end"));
    let closed = |mut points: Vec<Point>| {
        if !filled {
            points.extend(points.first().copied());
        }
        (points, filled, radius)
    };
    Some(match kind {
        "line" => (vec![start?, end?], false, radius),
        "arc" => {
            // up to KiCad 5: the centre, the start, and how far it turns, clockwise on the screen
            let old = || {
                let (centre, from) = (start?, end?);
                let turn = node.child("angle").and_then(|angle| angle.number(0))?;
                let at = |degrees: f64| Point::new(from.x - centre.x, from.y - centre.y).rotated(-degrees).offset(centre);
                Some(arc(from, at(turn / 2.0), at(turn)))
            };
            let points = match point(node, "mid") {
                Some(mid) => arc(start?, mid, end?),
                None => old()?,
            };
            (points, false, radius)
        }
        "rect" => {
            let (a, b) = (start?, end?);
            closed(vec![a, Point::new(b.x, a.y), b, Point::new(a.x, b.y)])
        }
        "circle" => {
            let (center, edge) = (point(node, "center")?, end?);
            let opposite = Point::new(2.0 * center.x - edge.x, 2.0 * center.y - edge.y);
            if filled {
                let size = (center.x - edge.x).hypot(center.y - edge.y);
                (vec![center], false, size + radius)
            } else {
                (arc(edge, opposite, edge), false, radius)
            }
        }
        "poly" => closed(points(node)),
        "curve" => (bezier(points(node).try_into().ok()?), false, radius),
        _ => return None,
    })
}

/// Shapes of a pad around its place, before rotation. Its hole is there, and the copper may be beside it.
pub fn pad_shapes(node: Node) -> Vec<Outline> {
    let mut shapes = shapes(node);
    if let Some(offset) = node.child("drill").and_then(|drill| point(drill, "offset")) {
        shapes.iter_mut().flat_map(|(points, ..)| points).for_each(|p| *p = p.offset(offset));
    }
    shapes
}

fn shapes(node: Node) -> Vec<Outline> {
    let size = |index| node.child("size").and_then(|size| size.number(index)).unwrap_or(0.0);
    let (w, h) = (size(0), size(1));
    let rect = |w: f64, h: f64| {
        let (x, y) = (w / 2.0, h / 2.0);
        vec![Point::new(-x, -y), Point::new(x, -y), Point::new(x, y), Point::new(-x, y)]
    };
    let oval = || {
        let radius = w.min(h) / 2.0;
        let (x, y) = (w / 2.0 - radius, h / 2.0 - radius);
        (vec![Point::new(-x, -y), Point::new(x, y)], false, radius)
    };
    match node.arg(2).unwrap_or_default() {
        "circle" => vec![(vec![Point::new(0.0, 0.0)], false, w / 2.0)],
        "oval" => vec![oval()],
        "roundrect" => vec![round_rect(node, w, h)],
        "trapezoid" => {
            // by how much its left side is longer than the right one, and the lower one than the upper one
            let half = |index| node.child("rect_delta").and_then(|delta| delta.number(index)).unwrap_or(0.0) / 2.0;
            let (x, y, dx, dy) = (w / 2.0, h / 2.0, half(0), half(1));
            let corners = [(-x + dy, -y - dx), (x - dy, -y + dx), (x + dy, y - dx), (-x - dy, y + dx)];
            vec![(corners.map(|(x, y)| Point::new(x, y)).to_vec(), true, 0.0)]
        }
        "custom" => {
            let anchor = node.child("options").and_then(|options| options.text("anchor"));
            let anchor =
                if anchor == Some("rect") { (rect(w, h), true, 0.0) } else { (vec![Point::new(0.0, 0.0)], false, w / 2.0) };
            let primitives = node.child("primitives").into_iter().flat_map(Node::args);
            std::iter::once(anchor).chain(primitives.filter_map(outline)).collect()
        }
        _ => vec![(rect(w, h), true, 0.0)],
    }
}

/// Whether a pad has a name instead of a place: "12" and "AB7" say where it is.
fn is_name(pad: &str) -> bool {
    let place = pad.trim_start_matches(|c: char| c.is_ascii_uppercase());
    pad.contains(|c: char| c.is_ascii_alphabetic()) && (place.is_empty() || place.contains(|c: char| !c.is_ascii_digit()))
}

fn round_rect(node: Node, w: f64, h: f64) -> Outline {
    let ratio = |name| node.child(name).and_then(|ratio| ratio.number(0)).unwrap_or(0.0);
    let short = w.min(h);
    let radius = ratio("roundrect_rratio") * short;
    let chamfer = ratio("chamfer_ratio") * short;
    let chamfered: Vec<&str> = node.child("chamfer").into_iter().flat_map(Node::args).filter_map(Node::as_atom).collect();
    // clockwise on screen from the top left; each corner is cut, rounded or both kinds of sharp
    let corners = [("top_left", -1.0, -1.0), ("top_right", 1.0, -1.0), ("bottom_right", 1.0, 1.0), ("bottom_left", -1.0, 1.0)];
    if chamfered.is_empty() {
        let (x, y) = (w / 2.0 - radius, h / 2.0 - radius);
        return (corners.iter().map(|(_, sx, sy)| Point::new(sx * x, sy * y)).collect(), true, radius);
    }
    let mut points = Vec::new();
    for (name, sx, sy) in corners {
        let cut = if chamfered.contains(&name) { chamfer } else { radius };
        let along_x = Point::new(sx * (w / 2.0 - cut), sy * h / 2.0);
        let along_y = Point::new(sx * w / 2.0, sy * (h / 2.0 - cut));
        // the outline arrives at top left and bottom right along y, at the others along x
        let (first, last) = if sx * sy > 0.0 { (along_y, along_x) } else { (along_x, along_y) };
        if chamfered.contains(&name) || radius == 0.0 {
            points.extend([first, last]);
        } else {
            let middle = radius * (1.0 - std::f64::consts::FRAC_1_SQRT_2);
            let mid = Point::new(sx * (w / 2.0 - middle), sy * (h / 2.0 - middle));
            points.extend(arc(first, mid, last));
        }
    }
    (points, true, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(text: &str) -> Shape {
        let tree = sexpr::parse(text).unwrap();
        let (points, filled, radius) = pad_shapes(tree.root()).remove(0);
        if filled { Shape::polygon(points, radius) } else { Shape::stroke(points, radius) }
    }

    fn covers(shape: &Shape, x: f64, y: f64) -> bool {
        shape.covers(Point::new(x, y))
    }

    #[test]
    fn pad_outlines() {
        let oval = pad(r#"(pad "1" smd oval (at 0 0) (size 1 0.4))"#);
        assert!(covers(&oval, 0.499, 0.0) && !covers(&oval, 0.45, 0.18));
        let rounded = pad(r#"(pad "1" smd roundrect (at 0 0) (size 1 0.4) (roundrect_rratio 0.25))"#);
        assert!(covers(&rounded, 0.399, 0.199) && !covers(&rounded, 0.495, 0.195));
        let cut =
            pad(r#"(pad "1" smd roundrect (at 0 0) (size 1 1) (roundrect_rratio 0.1) (chamfer_ratio 0.3) (chamfer top_left))"#);
        assert!(!covers(&cut, -0.4, -0.4) && covers(&cut, -0.34, -0.34), "top left is cut at 45 degrees");
        assert!(covers(&cut, 0.46, 0.46) && !covers(&cut, 0.49, 0.49), "bottom right is rounded");
        // the corners are those that KiCad 10 plots for these pads
        let left = pad(r#"(pad "1" smd trapezoid (at 0 0) (size 4 2) (rect_delta 1 0))"#);
        assert!(covers(&left, -1.99, 1.49) && covers(&left, 1.99, -0.49) && !covers(&left, 1.99, 0.51));
        let below = pad(r#"(pad "1" smd trapezoid (at 0 0) (size 4 2) (rect_delta 0 1))"#);
        assert!(covers(&below, 2.49, 0.999) && covers(&below, 1.49, -0.99) && !covers(&below, 1.6, -0.99));
    }

    /// The copper of an old zone reaches half its pen beyond the lines in the file, and so may meet what these do not.
    #[test]
    fn areas_of_old_files_were_drawn_with_a_pen() {
        let board = |version: u32| {
            format!(
                r#"(kicad_pcb (version {version}) (layers (0 F.Cu signal) (31 B.Cu signal)) (net 0 "") (net 1 A) (net 2 "1")
                (zone (net 2) (net_name "1") (layer F.Cu) (min_thickness 0.25) (filled_polygon (pts (xy 0 0) (xy 9 0) (xy 9 9) (xy 0 9)))))"#
            )
        };
        let right = |version: u32| {
            let zone = Pcb::parse(&board(version)).unwrap().items.remove(0);
            assert_eq!(zone.net, "1", "a name, and not a number");
            zone.bounds().unwrap().max.x
        };
        assert_eq!((right(20_171_130), right(20_211_014)), (9.125, 9.0));
    }
}

#[cfg(test)]
mod name_tests {
    use super::is_name;

    #[test]
    fn a_pad_may_be_called_after_what_it_is_for() {
        for name in ["EN", "VMOT", "1A", "GND@0", "K", "5V"] {
            assert!(is_name(name), "{name}");
        }
        for place in ["1", "28", "A4", "AB12"] {
            assert!(!is_name(place), "{place}");
        }
    }
}

//! One `.kicad_sch` file: what is drawn on it, as numbers and names, not yet connected.
use super::arrow;
use crate::geometry;
use crate::sexpr::{self, Node};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;

/// The newest format this was written for: `KiCad` 10.0.
const NEWEST: u32 = 20260306;
/// Format of the first release with this kind of file, `KiCad` 6. Older ones are from its development.
const OLDEST: u32 = 20211123;

/// In steps of 100 nm, as `KiCad` counts in schematics; y down.
pub type Point = (i32, i32);

#[derive(Debug, Default)]
pub struct Page {
    pub version: u32,
    pub uuid: String,
    /// TITLE, REVISION and so on, for text variables.
    pub title: BTreeMap<String, String>,
    pub library: BTreeMap<String, Symbol>,
    pub symbols: Vec<Placed>,
    pub sheets: Vec<Sheet>,
    pub wires: Vec<[Point; 2]>,
    pub buses: Vec<[Point; 2]>,
    /// Where a wire leaves a bus.
    pub entries: Vec<[Point; 2]>,
    pub junctions: Vec<Point>,
    pub no_connects: Vec<Point>,
    pub labels: Vec<Label>,
    pub areas: Vec<Area>,
    pub aliases: Vec<(String, Vec<String>)>,
    /// Page numbers of all sheets, in the root page of older files: path and number.
    pub numbers: Vec<(String, String)>,
    /// References of all symbols, in the root page of files before `KiCad` 7. The path ends with the symbol.
    pub references: Vec<(Instance, [String; 2])>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    /// Its value names a net of the whole schematic.
    Global,
    /// Of its sheet only.
    Local,
}

/// A symbol as copied from its library into the page.
#[derive(Debug, Clone, Default)]
pub struct Symbol {
    pub power: Option<Power>,
    /// A drawing aid without a part behind it, like the flag that says "this net has power".
    pub is_virtual: bool,
    pub description: String,
    pub units: u32,
    pub unit_names: BTreeMap<u32, String>,
    pub pins: Vec<Pin>,
    /// Pins that are joined inside the part: groups of numbers.
    pub jumpers: Vec<Vec<String>>,
    pub same_numbers_are_joined: bool,
    /// Pads of the anode and the cathode, if it is drawn as a diode.
    pub arrow: Option<[String; 2]>,
    /// Left, top, right, bottom of body and pins, relative to its place.
    pub bounds: Option<[i32; 4]>,
}

#[derive(Debug, Clone, Default)]
pub struct Pin {
    pub number: String,
    pub name: String,
    /// Electrical type, e.g. `power_in`.
    pub kind: String,
    pub hidden: bool,
    pub at: Point,
    /// 0: on every unit.
    pub unit: u32,
    /// 0: in every body style. 2 is the De Morgan one.
    pub style: u32,
    /// Other functions somebody can choose: name and electrical type.
    pub alternates: Vec<(String, String)>,
}

impl Pin {
    pub fn is_on(&self, unit: u32, style: u32) -> bool {
        (unit == 0 || self.unit == 0 || self.unit == unit) && (style == 0 || self.style == 0 || self.style == style)
    }

    /// Name and electrical type of the function somebody has chosen for it on the page, or its own.
    pub fn function<'a>(&'a self, placed: &'a Placed) -> (&'a str, &'a str) {
        let Some(chosen) = placed.alternates.get(&self.number).filter(|name| !name.is_empty()) else {
            return (&self.name, &self.kind);
        };
        let kind = self.alternates.iter().find(|(name, _)| name == chosen).map_or("", |(_, kind)| kind.as_str());
        (chosen, kind)
    }
}

/// Name and text, in the order of the file.
#[derive(Debug, Clone, Default)]
pub struct Fields(pub Vec<(String, String)>);

impl Fields {
    pub fn get(&self, name: &str) -> &str {
        self.0.iter().find(|(own, _)| own == name).map_or("", |(_, text)| text.as_str())
    }

    pub fn set(&mut self, name: &str, text: &str) {
        match self.0.iter_mut().find(|(own, _)| own == name) {
            Some((_, old)) => text.clone_into(old),
            None => self.0.push((name.to_owned(), text.to_owned())),
        }
    }
}

/// A symbol on the page.
#[derive(Debug, Default)]
pub struct Placed {
    pub uuid: String,
    /// "Device:R".
    pub id: String,
    /// Its name in `Page::library`, if that is another one: a symbol that was changed on this page.
    pub own_name: Option<String>,
    pub at: Point,
    /// Turned and mirrored: x' = m[0] x + m[1] y, y' = m[2] x + m[3] y.
    pub matrix: [i32; 4],
    pub unit: u32,
    pub style: u32,
    pub attributes: Attributes,
    pub fields: Fields,
    /// Chosen functions of pins, by pin number.
    pub alternates: BTreeMap<String, String>,
    pub instances: Vec<Instance>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Attributes {
    pub off_board: bool,
    /// Do not populate.
    pub dnp: bool,
}

/// What a symbol is on one of the sheets that show this page.
#[derive(Debug, Clone, Default)]
pub struct Instance {
    pub project: String,
    pub path: String,
    pub reference: String,
    pub unit: u32,
    pub variants: Vec<Variant>,
}

/// How a design variant differs from the design.
#[derive(Debug, Clone, Default)]
pub struct Variant {
    pub name: String,
    pub attributes: Attributes,
    pub fields: Vec<(String, String)>,
}

/// The box that stands for another page.
#[derive(Debug, Default)]
pub struct Sheet {
    pub uuid: String,
    pub at: Point,
    pub name: String,
    pub file: String,
    pub fields: Fields,
    pub attributes: Attributes,
    pub pins: Vec<SheetPin>,
    /// Page numbers and variants by the path of the sheet it is drawn on.
    pub instances: Vec<Instance>,
}

#[derive(Debug)]
pub struct SheetPin {
    pub name: String,
    pub at: Point,
    pub is_output: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelKind {
    Local,
    Global,
    Hierarchical,
    /// Says something about the net, for example its class. It names nothing.
    Directive,
}

#[derive(Debug)]
pub struct Label {
    pub kind: LabelKind,
    pub text: String,
    pub at: Point,
}

/// An area whose attributes hold for everything in it.
#[derive(Debug)]
pub struct Area {
    pub outline: Vec<Point>,
    pub attributes: Attributes,
}

fn coordinate(node: Node, index: usize) -> Result<i32> {
    let Some(millimetres) = node.number(index) else { bail!("line {}: '{}' needs numbers", node.line(), node.name()) };
    Ok((millimetres * 10_000.0).round() as i32)
}

fn point(node: Node) -> Result<Point> {
    Ok((coordinate(node, 0)?, coordinate(node, 1)?))
}

/// The bracket `name` in `node`, which cannot do without it.
fn need<'a>(node: Node<'a>, name: &str) -> Result<Node<'a>> {
    node.child(name).with_context(|| format!("line {}: '{}' without '{name}'", node.line(), node.name()))
}

fn at(node: Node) -> Result<Point> {
    point(need(node, "at")?)
}

fn corners(node: Node) -> Result<Vec<Point>> {
    need(node, "pts")?.children("xy").map(point).collect()
}

fn ends(node: Node) -> Result<[Point; 2]> {
    let corners = corners(node)?;
    let (Some(first), Some(last)) = (corners.first(), corners.last()) else {
        bail!("line {}: '{}' without ends", node.line(), node.name())
    };
    Ok([*first, *last])
}

fn owned(text: Option<&str>) -> String {
    text.unwrap_or_default().to_owned()
}

/// "/" in library names was once written as an escape.
fn library_name(text: &str) -> String {
    text.replace("{slash}", "/")
}

/// The names `KiCad` itself gives, however somebody has spelled them.
fn standard<'a>(name: &'a str, names: &[&'static str]) -> &'a str {
    names.iter().find(|own| own.eq_ignore_ascii_case(name)).copied().unwrap_or(name)
}

const SYMBOL_FIELDS: [&str; 5] = ["Reference", "Value", "Footprint", "Datasheet", "Description"];

/// Upper and lower case mean the same in an identifier.
fn path(text: &str) -> String {
    text.trim_end_matches('/').to_ascii_lowercase()
}

struct Reader {
    version: u32,
}

impl Reader {
    /// Before `KiCad` 10 "~" stood for an empty text.
    fn plain<'a>(&self, text: &'a str) -> &'a str {
        if self.version < 20250318 && text == "~" { "" } else { text }
    }

    /// Fields that are for the eyes of the symbol's author only are left out, as `KiCad` does when it exports.
    fn fields(&self, node: Node, standard_names: &[&'static str]) -> Fields {
        let mut fields = Fields::default();
        for property in node.children("property") {
            let mut args = property.args();
            let first = args.next();
            if first.is_some_and(|first| first.is_keyword("private")) {
                continue;
            }
            let (Some(name), Some(text)) = (first.and_then(Node::as_atom), args.next().and_then(Node::as_atom)) else { continue };
            let (name, text) = (standard(name, standard_names), self.plain(text));
            let is_taken = |fields: &Fields, name: &str| fields.0.iter().any(|(own, _)| own == name);
            if standard_names.contains(&name) || !is_taken(&fields, name) {
                fields.set(name, text);
            } else if let Some(free) = (1..10).map(|number| format!("{name}_{number}")).find(|name| !is_taken(&fields, name)) {
                fields.0.push((free, text.to_owned()));
            }
        }
        fields
    }

    fn attributes(node: Node) -> Attributes {
        Attributes { off_board: node.flag("on_board") == Some(false), dnp: node.flag("dnp") == Some(true) }
    }

    fn symbol(&self, node: Node) -> Result<Symbol> {
        let power = node.child("power").map(|power| if power.arg(0) == Some("local") { Power::Local } else { Power::Global });
        let fields = self.fields(node, &SYMBOL_FIELDS);
        let old_description = node.children("property").find(|property| property.arg(0) == Some("ki_description"));
        let description = old_description.and_then(|property| property.arg(1)).unwrap_or_else(|| fields.get("Description"));
        let mut symbol = Symbol {
            power,
            is_virtual: fields.get("Reference").starts_with('#'),
            description: self.plain(description).to_owned(),
            units: 1,
            same_numbers_are_joined: node.flag("duplicate_pin_numbers_are_jumpers") == Some(true),
            jumpers: node.children("jumper_pin_groups").flat_map(Node::args).map(group).collect(),
            ..Symbol::default()
        };
        self.draw(node, (1, 1), &mut symbol)?;
        for part in node.children("symbol") {
            // NAME_unit_style
            let mut words = part.arg(0).unwrap_or_default().rsplitn(3, '_');
            let (style, unit) = (words.next().map(str::parse), words.next().map(str::parse));
            let (Some(Ok(style)), Some(Ok(unit))) = (style, unit) else {
                bail!("line {}: '{}' is no unit of a symbol", part.line(), part.arg(0).unwrap_or_default())
            };
            symbol.units = symbol.units.max(unit);
            if let Some(name) = part.text("unit_name").filter(|name| !name.is_empty()) {
                symbol.unit_names.insert(unit, name.to_owned());
            }
            self.draw(part, (unit, style), &mut symbol)?;
        }
        symbol.arrow = arrow_of(node);
        Ok(symbol)
    }

    /// Pins and the space the drawing takes. In a symbol y points up.
    fn draw(&self, node: Node, (unit, style): (u32, u32), symbol: &mut Symbol) -> Result<()> {
        let mut grow = |(x, y): Point| {
            let own = symbol.bounds.get_or_insert([x, y, x, y]);
            *own = [own[0].min(x), own[1].min(y), own[2].max(x), own[3].max(y)];
        };
        let up = |(x, y): Point| (x, -y);
        for item in node.args().filter(|item| item.is_list()) {
            match item.name() {
                "pin" => {
                    let place = up(at(item)?);
                    grow(place);
                    let alternate = |node: Node| (owned(node.arg(0)), owned(node.arg(1)));
                    symbol.pins.push(Pin {
                        number: self.plain(item.text("number").unwrap_or_default()).to_owned(),
                        name: self.plain(item.text("name").unwrap_or_default()).to_owned(),
                        // KiCad 6 renamed it
                        kind: owned(item.arg(0).map(|kind| if kind == "unconnected" { "no_connect" } else { kind })),
                        hidden: item.flag("hide") == Some(true),
                        at: place,
                        unit,
                        style,
                        alternates: item.children("alternate").map(alternate).collect(),
                    });
                }
                "polyline" | "bezier" => corners(item)?.into_iter().for_each(|corner| grow(up(corner))),
                "rectangle" | "arc" | "circle" => {
                    // KiCad 6 wrote the radius of an arc as a bracket of its own
                    let radius = item.child("radius").filter(|radius| radius.number(0).is_some());
                    let radius = radius.map_or(Ok(0), |radius| coordinate(radius, 0))?;
                    for place in ["start", "mid", "end", "center"].iter().filter_map(|name| item.child(name)) {
                        let (x, y) = up(point(place)?);
                        grow((x.saturating_sub(radius), y.saturating_sub(radius)));
                        grow((x.saturating_add(radius), y.saturating_add(radius)));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn placed(&self, node: Node) -> Result<Placed> {
        let place = need(node, "at")?;
        let mut matrix = match place.number(2).unwrap_or(0.0) as i32 {
            0 => [1, 0, 0, 1],
            90 => [0, 1, -1, 0],
            180 => [-1, 0, 0, -1],
            270 => [0, -1, 1, 0],
            other => bail!("line {}: a symbol turned by {other} degrees", node.line()),
        };
        match node.text("mirror") {
            Some("x") => matrix = [matrix[0], matrix[1], -matrix[2], -matrix[3]],
            Some("y") => matrix = [-matrix[0], -matrix[1], matrix[2], matrix[3]],
            _ => {}
        }
        let number = |name: &str| node.child(name).and_then(|child| child.number(0)).map(|number| number as u32);
        let id = library_name(need(node, "lib_id")?.arg(0).unwrap_or_default());
        let attributes = Self::attributes(node);
        let mut placed = Placed {
            uuid: owned(node.text("uuid")),
            own_name: node.text("lib_name").map(library_name).filter(|name| *name != id),
            id,
            at: point(place)?,
            matrix,
            unit: number("unit").unwrap_or(1),
            style: number("body_style").or(number("convert")).unwrap_or(1),
            attributes,
            fields: self.fields(node, &SYMBOL_FIELDS),
            alternates: BTreeMap::new(),
            instances: Self::instances(node, attributes),
        };
        for pin in node.children("pin") {
            if let (Some(number), Some(function)) = (pin.arg(0), pin.text("alternate")) {
                placed.alternates.insert(number.to_owned(), function.to_owned());
            }
        }
        // some versions of the development of KiCad 7 wrote value and footprint here
        let places = node.children("instances").flat_map(Node::args).flat_map(Node::args);
        for place in places.filter(|place| place.is_list()).chain(node.child("default_instance")) {
            for (name, field) in [("value", "Value"), ("footprint", "Footprint")] {
                if let Some(text) = place.text(name) {
                    placed.fields.set(field, self.plain(text));
                }
            }
        }
        Ok(placed)
    }

    fn instances(node: Node, attributes: Attributes) -> Vec<Instance> {
        let projects = node.children("instances").flat_map(Node::args).filter(|project| project.is_list());
        projects
            .flat_map(|project| {
                let name = project.arg(0).unwrap_or_default();
                project
                    .children("path")
                    .map(move |place| Instance { project: name.to_owned(), ..Self::instance(place, attributes) })
            })
            .collect()
    }

    /// `(path "/uuid" (reference "R1") (unit 1))`, or with a page number for a sheet.
    fn instance(node: Node, attributes: Attributes) -> Instance {
        let variant = |node: Node| Variant {
            name: owned(node.text("name")),
            attributes: Attributes {
                off_board: node.flag("on_board").map_or(attributes.off_board, |on_board| !on_board),
                dnp: node.flag("dnp").unwrap_or(attributes.dnp),
            },
            fields: node.children("field").map(|field| (owned(field.text("name")), owned(field.text("value")))).collect(),
        };
        Instance {
            project: String::new(),
            path: path(node.arg(0).unwrap_or_default()),
            reference: owned(node.text("reference").or(node.text("page"))),
            unit: node.child("unit").and_then(|unit| unit.number(0)).map_or(1, |unit| unit as u32),
            variants: node.children("variant").map(variant).collect(),
        }
    }

    fn sheet(&self, node: Node) -> Result<Sheet> {
        const NAMES: [&str; 2] = ["Sheetname", "Sheetfile"];
        let mut fields = self.fields(node, &NAMES);
        for (old, new) in [("Sheet name", NAMES[0]), ("Sheet file", NAMES[1])] {
            if let Some((name, _)) = fields.0.iter_mut().find(|(name, _)| name.eq_ignore_ascii_case(old)) {
                new.clone_into(name);
            }
        }
        // the first format had them in this order, under other names
        for (index, name) in NAMES.iter().enumerate().filter(|_| self.version <= 20200310) {
            if let Some((old, _)) = fields.0.get_mut(index) {
                (*name).clone_into(old);
            }
        }
        if fields.get(NAMES[1]).is_empty() {
            bail!("line {}: a sheet without the name of its file", node.line());
        }
        let attributes = Self::attributes(node);
        let pin = |pin: Node| Ok(SheetPin { name: owned(pin.arg(0)), at: at(pin)?, is_output: pin.arg(1) == Some("output") });
        Ok(Sheet {
            uuid: owned(node.text("uuid")).to_ascii_lowercase(),
            at: at(node)?,
            name: fields.get(NAMES[0]).to_owned(),
            file: fields.get(NAMES[1]).to_owned(),
            fields,
            attributes,
            pins: node.children("pin").map(pin).collect::<Result<_>>()?,
            instances: Self::instances(node, attributes),
        })
    }
}

/// The pads of a symbol with two pins as its triangle and its bar show them: anode and cathode.
pub fn arrow_of(symbol: Node) -> Option<[String; 2]> {
    let is_drawn =
        |part: &Node| part.arg(0).and_then(|name| name.rsplit('_').next()).is_none_or(|style| style == "0" || style == "1");
    let parts = std::iter::once(symbol).chain(symbol.children("symbol").filter(is_drawn));
    let (pins, items): (Vec<Node>, Vec<Node>) =
        parts.flat_map(Node::args).filter(|item| item.is_list()).partition(|item| item.name() == "pin");
    let [one, two] = pins[..] else { return None };
    let place = |pin: Node| pin.child("at").and_then(|at| Some(geometry::Point::new(at.number(0)?, at.number(1)?)));
    let ways = arrow::points(&items, [place(one)?, place(two)?])?;
    let pad = |way: usize| super::text::pads([one, two][way].text("number")?).into_iter().next();
    Some([pad(ways[0])?, pad(ways[1])?])
}

fn owned_str(text: &str) -> String {
    text.to_owned()
}

fn group(node: Node) -> Vec<String> {
    // the first word of a group is a pin like the others
    std::iter::once(node.name())
        .chain(node.args().filter_map(Node::as_atom))
        .filter(|pin| !pin.is_empty())
        .map(str::to_owned)
        .collect()
}

impl Page {
    pub fn parse(text: &str) -> Result<Self> {
        let tree = sexpr::parse(text)?;
        let root = tree.root();
        if root.name() != "kicad_sch" {
            bail!("line {}: not a KiCad schematic (it starts with '{}')", root.line(), root.name());
        }
        let version = root.child("version").and_then(|version| version.number(0)).unwrap_or(0.0) as u32;
        let reader = Reader { version };
        let mut page = Self { version, uuid: owned(root.text("uuid")).to_ascii_lowercase(), ..Self::default() };
        if version > NEWEST {
            let by = root.text("generator_version").map_or(String::new(), |version| format!(" by KiCad {version}"));
            page.notes.push(format!(
                "written{by} in a newer format ({version}) than BoardSim knows ({NEWEST}); what is new in it is not seen"
            ));
        } else if version < OLDEST {
            page.notes.push(format!("written in the format {version}, from before KiCad 6; open and save it with a newer KiCad if something is missing"));
        }
        let mut parents = Vec::new();
        for node in root.args().filter(|node| node.is_list()) {
            match node.name() {
                "title_block" => page.read_title(node),
                "lib_symbols" => {
                    for symbol in node.children("symbol") {
                        let name = library_name(symbol.arg(0).unwrap_or_default());
                        parents.extend(symbol.text("extends").map(|parent| (name.clone(), library_name(parent))));
                        page.library.insert(name, reader.symbol(symbol)?);
                    }
                }
                "symbol" => page.symbols.push(reader.placed(node)?),
                "sheet" => page.sheets.push(reader.sheet(node)?),
                "wire" => page.wires.push(ends(node)?),
                "bus" => page.buses.push(ends(node)?),
                "bus_entry" => {
                    let (start, size) = (at(node)?, point(need(node, "size")?)?);
                    page.entries.push([start, (start.0.saturating_add(size.0), start.1.saturating_add(size.1))]);
                }
                "junction" => page.junctions.push(at(node)?),
                "no_connect" => page.no_connects.push(at(node)?),
                "label" => page.read_label(node, LabelKind::Local)?,
                "global_label" => page.read_label(node, LabelKind::Global)?,
                "hierarchical_label" => page.read_label(node, LabelKind::Hierarchical)?,
                "directive_label" | "netclass_flag" => page.read_label(node, LabelKind::Directive)?,
                "rule_area" => {
                    let outline = corners(need(node, "polyline")?)?;
                    page.areas.push(Area { outline, attributes: Reader::attributes(node) });
                }
                "bus_alias" => {
                    let members = node.children("members").flat_map(Node::args).filter_map(Node::as_atom).map(owned_str);
                    page.aliases.push((owned(node.arg(0)), members.collect()));
                }
                "sheet_instances" => {
                    let number = |node: Node| (path(node.arg(0).unwrap_or_default()), owned(node.text("page")));
                    page.numbers = node.children("path").map(number).collect();
                }
                "symbol_instances" => {
                    let texts = |node: Node| {
                        ["value", "footprint"].map(|name| reader.plain(node.text(name).unwrap_or_default()).to_owned())
                    };
                    let instance = |node: Node| (Reader::instance(node, Attributes::default()), texts(node));
                    page.references = node.children("path").map(instance).collect();
                }
                _ => {}
            }
        }
        for (name, parent) in parents {
            page.inherit(&name, &parent);
        }
        Ok(page)
    }

    /// A symbol that extends another one has its pins.
    fn inherit(&mut self, name: &str, parent: &str) {
        let is_parent = |own: &str| own == parent || own.rsplit(':').next() == Some(parent);
        let Some(parent) = self.library.iter().find(|(own, _)| is_parent(own)).map(|(_, symbol)| symbol.clone()) else { return };
        if let Some(symbol) = self.library.get_mut(name).filter(|symbol| symbol.pins.is_empty()) {
            let description = std::mem::take(&mut symbol.description);
            let own = if description.is_empty() { parent.description.clone() } else { description };
            *symbol = Symbol { description: own, ..parent };
        }
    }

    fn read_label(&mut self, node: Node, kind: LabelKind) -> Result<()> {
        self.labels.push(Label { kind, text: owned(node.arg(0)), at: at(node)? });
        Ok(())
    }

    fn read_title(&mut self, node: Node) {
        for (name, variable) in [("title", "TITLE"), ("date", "ISSUE_DATE"), ("rev", "REVISION"), ("company", "COMPANY")] {
            self.title.insert(variable.to_owned(), owned(node.text(name)));
        }
        for number in 1..=9 {
            self.title.insert(format!("COMMENT{number}"), String::new());
        }
        for comment in node.children("comment") {
            self.title.insert(format!("COMMENT{}", comment.arg(0).unwrap_or_default()), owned(comment.arg(1)));
        }
    }

    pub fn symbol_of(&self, placed: &Placed) -> Option<&Symbol> {
        self.library.get(placed.own_name.as_ref().unwrap_or(&placed.id))
    }
}

impl Placed {
    /// Where a point of its drawing is on the page.
    pub fn place(&self, own: Point) -> Point {
        let turned = |x: i32, y: i32| x.saturating_mul(own.0).saturating_add(y.saturating_mul(own.1));
        let [x_by_x, x_by_y, y_by_x, y_by_y] = self.matrix;
        (self.at.0.saturating_add(turned(x_by_x, x_by_y)), self.at.1.saturating_add(turned(y_by_x, y_by_y)))
    }
}

impl Area {
    /// Whether the symbol lies in it, wholly or partly. Its texts do not count here; they do in `KiCad`.
    pub fn covers(&self, placed: &Placed, symbol: Option<&Symbol>) -> bool {
        let Some([left, top, right, bottom]) = symbol.and_then(|symbol| symbol.bounds) else { return self.contains(placed.at) };
        let (a, b) = (placed.place((left, top)), placed.place((right, bottom)));
        let (low, high) = ((a.0.min(b.0), a.1.min(b.1)), (a.0.max(b.0), a.1.max(b.1)));
        let inside = |(x, y): Point| (low.0..=high.0).contains(&x) && (low.1..=high.1).contains(&y);
        let middle = (low.0.midpoint(high.0), low.1.midpoint(high.1));
        let of_box = [low, (high.0, low.1), high, (low.0, high.1)];
        self.outline.iter().any(|corner| inside(*corner))
            || self.contains(middle)
            || of_box.iter().any(|corner| self.contains(*corner))
            || self.edges().any(|edge| (0..4).any(|side| cross(edge, [of_box[side], of_box[(side + 1) % 4]])))
    }

    fn edges(&self) -> impl Iterator<Item = [Point; 2]> {
        self.outline.iter().zip(self.outline.iter().cycle().skip(1)).map(|(a, b)| [*a, *b])
    }

    fn contains(&self, (x, y): Point) -> bool {
        let crossings = self.edges().filter(|[a, b]| {
            let (above, below) = if a.1 < b.1 { (a, b) } else { (b, a) };
            above.1 <= y && y < below.1 && side(*above, *below, (x, y)) > 0
        });
        crossings.count() % 2 == 1
    }
}

/// On which side of the line through `a` and `b` a point is: the sign says it.
fn side(a: Point, b: Point, p: Point) -> i128 {
    let difference = |a: i32, b: i32| i128::from(a) - i128::from(b);
    difference(b.0, a.0) * difference(p.1, a.1) - difference(b.1, a.1) * difference(p.0, a.0)
}

fn cross([a, b]: [Point; 2], [c, d]: [Point; 2]) -> bool {
    side(a, b, c).signum() * side(a, b, d).signum() < 0 && side(c, d, a).signum() * side(c, d, b).signum() < 0
}

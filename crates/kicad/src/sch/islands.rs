//! What touches what on a sheet: wires, pins, labels. The result is islands of things that are one net as drawn.
use super::bus::Bus;
use super::design::{Design, Scope};
use super::page::{LabelKind, Page, Point, Power};
use super::text::escape_net;
use std::collections::HashMap;

/// How near to a wire a label has to be, in steps of 100 nm: rounding only.
const NEAR: i64 = 1;
/// How near to a bus its entries have to be: half the width it is drawn with.
const NEAR_BUS: i64 = 1525;

/// What gives a net its name; the later ones win.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Pin,
    SheetPin,
    HierarchicalLabel,
    LocalLabel,
    LocalPower,
    /// From here on the name holds on every sheet.
    GlobalPower,
    GlobalLabel,
}

#[derive(Debug, Clone)]
pub struct Driver {
    pub rank: Rank,
    /// Among drivers of the same rank the lowest number is preferred.
    pub order: u8,
    /// Without the path of its sheet.
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinOf {
    pub symbol: usize,
    /// In `Symbol::pins`.
    pub pin: usize,
}

#[derive(Debug, Default)]
pub struct Island {
    pub sheet: usize,
    pub drivers: Vec<Driver>,
    /// Pins that count when it is decided whether a pin is alone.
    pub pins: Vec<PinOf>,
    pub no_connect: bool,
    /// Names of its hierarchical labels: ways up.
    pub ports: Vec<String>,
    /// Boxes and names of sheet pins on it: ways down.
    pub sheet_pins: Vec<(usize, String)>,
    /// Set if its name is that of a bus.
    pub bus: Option<Bus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Wire(usize),
    Bus(usize),
    Entry,
    Junction,
    NoConnect,
    Label(usize),
    /// Box and pin.
    SheetPin(usize, usize),
    Pin(PinOf),
}

/// Which items are one.
#[derive(Debug, Default)]
pub struct Union(Vec<usize>);

impl Union {
    pub fn new(count: usize) -> Self {
        Self((0..count).collect())
    }

    pub fn find(&mut self, mut item: usize) -> usize {
        while self.0[item] != item {
            self.0[item] = self.0[self.0[item]];
            item = self.0[item];
        }
        item
    }

    pub fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        self.0[a.max(b)] = a.min(b);
    }
}

/// Finds the lines that pass a point, without looking at all of them.
struct Lines<'a> {
    all: &'a [[Point; 2]],
    /// Place across its direction, and index: vertical lines by x, horizontal ones by y.
    vertical: Vec<(i32, usize)>,
    horizontal: Vec<(i32, usize)>,
    slanted: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn new(lines: &'a [[Point; 2]]) -> Self {
        let mut sorted = Self { all: lines, vertical: vec![], horizontal: vec![], slanted: vec![] };
        for (index, [a, b]) in lines.iter().enumerate() {
            if a.0 == b.0 {
                sorted.vertical.push((a.0, index));
            } else if a.1 == b.1 {
                sorted.horizontal.push((a.1, index));
            } else {
                sorted.slanted.push(index);
            }
        }
        sorted.vertical.sort_unstable();
        sorted.horizontal.sort_unstable();
        sorted
    }

    /// Lines no further from `at` than `distance`, in the order of the page.
    fn at(&self, at: Point, distance: i64) -> Vec<usize> {
        let near = |list: &[(i32, usize)], place: i32, found: &mut Vec<usize>| {
            let from = list.partition_point(|(own, _)| i64::from(*own) < i64::from(place) - distance);
            let there = list[from..].iter().take_while(|(own, _)| i64::from(*own) <= i64::from(place) + distance);
            found.extend(there.map(|(_, index)| *index));
        };
        let mut found = self.slanted.clone();
        near(&self.vertical, at.0, &mut found);
        near(&self.horizontal, at.1, &mut found);
        found.retain(|index| is_near(self.all[*index], at, distance));
        found.sort_unstable();
        found
    }
}

fn is_near([start, end]: [Point; 2], place: Point, distance: i64) -> bool {
    let from_start = |to: Point| ((i64::from(to.0) - i64::from(start.0)) as f64, (i64::from(to.1) - i64::from(start.1)) as f64);
    let ((x, y), (to_x, to_y)) = (from_start(end), from_start(place));
    let length = x * x + y * y;
    let along = if length > 0.0 { ((to_x * x + to_y * y) / length).clamp(0.0, 1.0) } else { 0.0 };
    (to_x - along * x).hypot(to_y - along * y) <= distance as f64
}

/// The island of everything on a sheet, in the order of `Page`: as an index into the islands of that sheet.
#[derive(Debug, Default)]
pub struct Places {
    pub wires: Vec<usize>,
    pub buses: Vec<usize>,
    pub entries: Vec<usize>,
    pub junctions: Vec<usize>,
    pub labels: Vec<usize>,
    /// By box and pin.
    pub sheet_pins: HashMap<(usize, usize), usize>,
    /// By symbol and pin.
    pub pins: HashMap<(usize, usize), usize>,
}

impl Places {
    fn add(&mut self, item: Item, island: usize) {
        match item {
            Item::Wire(_) => self.wires.push(island),
            Item::Bus(_) => self.buses.push(island),
            Item::Entry => self.entries.push(island),
            Item::Junction => self.junctions.push(island),
            Item::NoConnect => {}
            Item::Label(_) => self.labels.push(island),
            Item::SheetPin(drawn, pin) => {
                self.sheet_pins.insert((drawn, pin), island);
            }
            Item::Pin(pin) => {
                self.pins.insert((pin.symbol, pin.pin), island);
            }
        }
    }
}

/// The islands of one sheet, and what is on which. `below` finds the sheet that a box on the page stands for.
pub fn of_sheet(design: &Design, sheet: usize, below: &HashMap<(usize, usize), usize>) -> (Vec<Island>, Places) {
    let page = &design.pages[design.sheets[sheet].page];
    let (wires, buses) = (Lines::new(&page.wires), Lines::new(&page.buses));
    let mut items = Vec::new();
    let mut points: Vec<(Point, usize)> = Vec::new();
    let mut add = |item: Item, places: &[Point]| {
        points.extend(places.iter().map(|place| (*place, items.len())));
        items.push(item);
    };
    page.wires.iter().enumerate().for_each(|(index, ends)| add(Item::Wire(index), ends));
    page.buses.iter().enumerate().for_each(|(index, ends)| add(Item::Bus(index), ends));
    page.entries.iter().for_each(|ends| add(Item::Entry, ends));
    page.junctions.iter().for_each(|at| add(Item::Junction, &[*at]));
    page.no_connects.iter().for_each(|at| add(Item::NoConnect, &[*at]));
    page.labels.iter().enumerate().for_each(|(index, label)| add(Item::Label(index), &[label.at]));
    for (index, drawn) in page.sheets.iter().enumerate() {
        drawn.pins.iter().enumerate().for_each(|(pin, own)| add(Item::SheetPin(index, pin), &[own.at]));
    }
    let mut jumpers = Vec::new();
    for (symbol, placed) in page.symbols.iter().enumerate() {
        let Some(library) = page.symbol_of(placed) else { continue };
        let unit = design.sheets[sheet].symbols[symbol].1;
        let first = items.len();
        for (pin, own) in library.pins.iter().enumerate().filter(|(_, own)| own.is_on(unit, placed.style)) {
            points.push((placed.place(own.at), items.len()));
            items.push(Item::Pin(PinOf { symbol, pin }));
        }
        jumpers.extend(joined_inside(library, &items, first));
    }
    points.sort_unstable();

    let mut union = Union::new(items.len());
    for (one, other) in jumpers {
        union.join(one, other);
    }
    for here in points.chunk_by(|a, b| a.0 == b.0) {
        join_at(page, &items, here, (&wires, &buses), &mut union);
    }
    collect(design, sheet, &items, &mut union, below)
}

/// Pins of one symbol that its author has declared to be one, starting with item `first`.
fn joined_inside(library: &super::page::Symbol, items: &[Item], first: usize) -> Vec<(usize, usize)> {
    if library.jumpers.is_empty() && !library.same_numbers_are_joined {
        return Vec::new();
    }
    let numbers: Vec<(usize, &str)> =
        items[first..]
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                if let Item::Pin(pin) = item { Some((first + index, library.pins[pin.pin].number.as_str())) } else { None }
            })
            .collect();
    let mut joined = Vec::new();
    for group in &library.jumpers {
        let is_in = |number: &str| group.iter().any(|own| own == number || super::text::pads(number).contains(own));
        let own: Vec<usize> = numbers.iter().filter(|(_, number)| is_in(number)).map(|(item, _)| *item).collect();
        joined.extend(own.windows(2).map(|pair| (pair[0], pair[1])));
    }
    for (at, (item, number)) in numbers.iter().enumerate().filter(|_| library.same_numbers_are_joined) {
        joined.extend(numbers[..at].iter().find(|(_, other)| other == number).map(|(other, _)| (*other, *item)));
    }
    joined
}

/// Joins what meets at one point.
fn join_at(page: &Page, items: &[Item], here: &[(Point, usize)], (wires, buses): (&Lines, &Lines), union: &mut Union) {
    let at = here[0].0;
    let kinds = || here.iter().map(|(_, item)| (*item, items[*item]));
    let has = |test: fn(Item) -> bool| kinds().any(|(_, item)| test(item));
    let is_label = |item: Item| matches!(item, Item::Label(_));
    // wires have their ends here, or are drawn through it
    let mut nets: Vec<usize> = kinds().filter(|(_, item)| matches!(item, Item::Wire(_))).map(|(index, _)| index).collect();
    let mut trunks: Vec<usize> = kinds().filter(|(_, item)| matches!(item, Item::Bus(_))).map(|(index, _)| index).collect();
    let is_junction = has(|item| item == Item::Junction);
    if is_junction || has(is_label) {
        // wires are the first items of a page, then come buses
        let through = wires.at(at, NEAR).into_iter();
        let trunk = buses.at(at, NEAR).into_iter().map(|index| page.wires.len() + index);
        let ends = nets.len() + trunks.len();
        let passing: Vec<usize> = through.chain(trunk).filter(|item| !nets.contains(item) && !trunks.contains(item)).collect();
        // a label on a pin belongs to the pin, not to a wire that only passes there
        let on_pin = has(|item| matches!(item, Item::Pin(_) | Item::NoConnect));
        if is_junction || !on_pin || passing.len() + ends > 1 {
            for item in passing {
                if item < page.wires.len() { nets.push(item) } else { trunks.push(item) }
            }
        }
    }
    let bus_labels = |index: usize| {
        page.labels[index].text.contains(['[', '{'])
            && Bus::parse(&page.labels[index].text, &super::bus::Aliases::new()).is_some()
    };
    let on_bus = !trunks.is_empty() || has(|item| item == Item::Entry) && !buses.at(at, NEAR_BUS).is_empty();
    let (mut net, mut trunk) = (None, None);
    let mut join = |hub: &mut Option<usize>, item: usize| match hub {
        Some(hub) => union.join(*hub, item),
        None => *hub = Some(item),
    };
    for item in nets.iter().copied() {
        join(&mut net, item);
    }
    for item in trunks.iter().copied() {
        join(&mut trunk, item);
    }
    for (index, item) in kinds() {
        match item {
            Item::Wire(_) | Item::Bus(_) => {}
            // where an entry leaves a bus the net changes; the names say how
            Item::Entry if on_bus => {}
            Item::Label(label) if !trunks.is_empty() && (nets.is_empty() || bus_labels(label)) => join(&mut trunk, index),
            Item::SheetPin(..) if !trunks.is_empty() && nets.is_empty() => join(&mut trunk, index),
            // the junction of a bus is no junction of the wires that cross it
            Item::Junction if nets.is_empty() => join(&mut trunk, index),
            Item::Pin(pin) if is_isolated(page, pin) => {}
            _ => join(&mut net, index),
        }
    }
}

/// A pin whose type says that nothing may be connected stays alone, whatever is drawn there.
fn is_isolated(page: &Page, pin: PinOf) -> bool {
    let placed = &page.symbols[pin.symbol];
    page.symbol_of(placed).is_some_and(|library| library.pins[pin.pin].function(placed).1 == "no_connect")
}

fn collect(
    design: &Design,
    sheet: usize,
    items: &[Item],
    union: &mut Union,
    below: &HashMap<(usize, usize), usize>,
) -> (Vec<Island>, Places) {
    let page = &design.pages[design.sheets[sheet].page];
    let mut places = Places::default();
    let mut place = vec![usize::MAX; items.len()];
    let mut islands: Vec<Island> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let root = union.find(index);
        if place[root] == usize::MAX {
            place[root] = islands.len();
            islands.push(Island { sheet, ..Island::default() });
        }
        places.add(*item, place[root]);
        let island = &mut islands[place[root]];
        match *item {
            Item::NoConnect => island.no_connect = true,
            Item::Label(label) => {
                let label = &page.labels[label];
                let name = || escape_net(&design.shown(Scope::Sheet(sheet), &label.text));
                let rank = match label.kind {
                    LabelKind::Local => Rank::LocalLabel,
                    LabelKind::Global => Rank::GlobalLabel,
                    LabelKind::Hierarchical => {
                        island.ports.push(name());
                        Rank::HierarchicalLabel
                    }
                    LabelKind::Directive => continue,
                };
                island.drivers.push(Driver { rank, order: 0, name: name() });
            }
            Item::SheetPin(drawn, pin) => {
                let pin = &page.sheets[drawn].pins[pin];
                let child = below.get(&(sheet, drawn)).copied();
                let name = escape_net(&design.shown(Scope::Sheet(child.unwrap_or(sheet)), &pin.name));
                island.sheet_pins.extend(child.map(|child| (child, name.clone())));
                island.drivers.push(Driver { rank: Rank::SheetPin, order: u8::from(!pin.is_output), name });
            }
            Item::Pin(pin) => {
                island.pins.push(pin);
                island.no_connect |= is_isolated(page, pin);
            }
            _ => {}
        }
    }
    for island in &mut islands {
        for index in 0..island.pins.len() {
            let driver = pin_driver(design, sheet, island.pins[index], island.no_connect);
            island.drivers.extend(driver);
        }
        // the best first; names that end with a pad number are the last choice
        island.drivers.sort_by_cached_key(|driver| {
            (std::cmp::Reverse(driver.rank), driver.order, driver.name.contains("-Pad"), driver.name.clone())
        });
        island.bus = island.drivers.first().and_then(|driver| Bus::parse(&driver.name, &design.aliases));
    }
    (islands, places)
}

/// The name a pin gives to its net, if it is a pin that does.
fn pin_driver(design: &Design, sheet: usize, pin: PinOf, no_connect: bool) -> Option<Driver> {
    let (placed, library) = design.symbol(sheet, pin.symbol);
    let library = library?;
    let own = &library.pins[pin.pin];
    if own.function(placed).1 == "power_in" {
        let (rank, order) = match library.power {
            Some(Power::Global) => (Rank::GlobalPower, 0),
            Some(Power::Local) => (Rank::LocalPower, 0),
            // before there were power symbols, hidden supply pins were connected by their names
            None if own.hidden => (Rank::GlobalPower, 1),
            None => return default_name(design, sheet, pin, no_connect),
        };
        let name = if order == 0 { design.power_net(sheet, pin.symbol) } else { own.name.clone() };
        return Some(Driver { rank, order, name: escape_net(&name) });
    }
    default_name(design, sheet, pin, no_connect)
}

/// "Net-(U1-SCK)": what `KiCad` calls a net that nobody has named.
pub fn default_name(design: &Design, sheet: usize, pin: PinOf, no_connect: bool) -> Option<Driver> {
    let (placed, library) = design.symbol(sheet, pin.symbol);
    let library = library?;
    let reference = design.reference(sheet, pin.symbol, false);
    if library.is_virtual || reference.starts_with('#') || placed.attributes.off_board {
        return None;
    }
    let own = &library.pins[pin.pin];
    let unconnected = no_connect || own.function(placed).1 == "no_connect";
    let unit = design.sheets[sheet].symbols[pin.symbol].1;
    let pad = super::text::pads(&own.number).swap_remove(0);
    let is_like = |other: &super::page::Pin| {
        let (name, kind) = other.function(placed);
        name == own.function(placed).0 && other.number != own.number && unconnected == (kind == "no_connect")
    };
    let mut on_unit = library.pins.iter().filter(|pin| pin.is_on(unit, placed.style));
    let start = if unconnected { "unconnected-(" } else { "Net-(" };
    let name = if reference.ends_with('?') {
        format!("{start}{reference}-{}-Pad{pad})", placed.uuid.get(..8).unwrap_or_default())
    } else if own.name.is_empty() || own.name == own.number {
        format!("{start}{reference}-Pad{})", escape_net(&pad))
    } else {
        let several = unconnected || on_unit.any(is_like);
        let pad = if several { format!("-Pad{}", escape_net(&pad)) } else { String::new() };
        format!("{start}{}-{}{pad})", design.reference(sheet, pin.symbol, true), escape_net(&own.name))
    };
    Some(Driver { rank: Rank::Pin, order: 0, name })
}

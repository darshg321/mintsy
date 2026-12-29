//! Joins the islands of all sheets into nets, and names them as `KiCad` does.
//!
//! Islands are one net if they share the name of a label on a sheet, a global name anywhere, a sheet pin and the label inside
//! that sheet, or a wire of a bus. The name comes from the best driver among them all.
use super::bus::Bus;
use super::design::Design;
use super::islands::{Driver, Island, Rank, default_name};
use crate::union::Union;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};

/// How good a name is; the lowest is taken. Better kinds of drivers go first, then sheets nearer to the top.
type Merit = (Reverse<Rank>, usize, String);

/// The name of a wire of a bus.
#[derive(Debug, Clone)]
struct Wire {
    /// Of the bus it has the name from, and the sheet of that bus.
    merit: Merit,
    sheet: usize,
    name: String,
}

struct Link {
    sheet: usize,
    /// The first island with this name, or if there is none the first wire.
    place: usize,
    wire: usize,
}

struct Net<'a> {
    design: &'a Design,
    islands: &'a [Island],
    /// Of the islands, and after them of the wires of all buses.
    union: Union,
    /// Of the islands, but only what is joined on one sheet.
    on_sheet: Union,
    /// The same numbers as `union`, but only what buses join.
    trunks: Union,
    /// First wire of each island that is a bus.
    wires: Vec<usize>,
    /// Wires of buses that meet because they have the same name on a sheet.
    links: Vec<Link>,
}

/// Name of each island, `None` for one that has nothing with a name on it.
pub fn of(design: &Design, islands: &[Island]) -> Vec<Option<String>> {
    let mut wires = Vec::with_capacity(islands.len());
    let mut count = islands.len();
    for island in islands {
        wires.push(count);
        count += island.bus.as_ref().map_or(0, |bus| bus.members.len());
    }
    let new = || Union::new(count);
    let mut net = Net { design, islands, union: new(), on_sheet: new(), trunks: new(), wires, links: vec![] };
    net.join_by_name();
    net.join_sheets();
    net.join_buses();
    net.name()
}

/// Names under which other islands of the sheet, or of all sheets, find this one. A sheet pin is not a label.
fn labels(island: &Island) -> impl Iterator<Item = &Driver> {
    island.drivers.iter().filter(|driver| driver.rank >= Rank::HierarchicalLabel)
}

impl Net<'_> {
    fn join(&mut self, a: usize, b: usize) {
        self.union.join(a, b);
        if let (Some(first), Some(second)) = (&self.islands[a].bus, &self.islands[b].bus) {
            for (index, member) in second.members.iter().enumerate() {
                if let Some(same) = first.find(member) {
                    self.union.join(self.wires[a] + same, self.wires[b] + index);
                    self.trunks.join(self.wires[a] + same, self.wires[b] + index);
                }
            }
        }
    }

    fn join_by_name(&mut self) {
        let mut on_sheet: HashMap<(usize, bool, &str), usize> = HashMap::new();
        let mut anywhere: HashMap<(bool, &str), usize> = HashMap::new();
        let islands = self.islands;
        for (index, island) in islands.iter().enumerate() {
            for driver in labels(island) {
                let is_bus = island.bus.is_some();
                let first = *on_sheet.entry((island.sheet, is_bus, &driver.name)).or_insert(index);
                self.join(first, index);
                self.on_sheet.join(first, index);
                if driver.rank >= Rank::GlobalPower {
                    let first = *anywhere.entry((is_bus, &driver.name)).or_insert(index);
                    self.join(first, index);
                }
            }
        }
    }

    fn join_sheets(&mut self) {
        let mut ports: HashMap<(usize, &str), Vec<usize>> = HashMap::new();
        let islands = self.islands;
        for (index, island) in islands.iter().enumerate() {
            for port in &island.ports {
                ports.entry((island.sheet, port)).or_default().push(index);
            }
        }
        for (index, island) in islands.iter().enumerate() {
            for (sheet, name) in &island.sheet_pins {
                for inside in ports.get(&(*sheet, name.as_str())).into_iter().flatten() {
                    self.join(index, *inside);
                }
            }
        }
    }

    /// A net is on a bus if it has the name of one of its wires, on the same sheet. So are the wires of another bus.
    fn join_buses(&mut self) {
        let islands = self.islands;
        let mut nets: HashMap<(usize, &str), usize> = HashMap::new();
        for (index, island) in islands.iter().enumerate().filter(|(_, island)| island.bus.is_none()) {
            for driver in labels(island) {
                nets.entry((island.sheet, &driver.name)).or_insert(index);
            }
        }
        let mut buses = Vec::new();
        for (index, island) in islands.iter().enumerate() {
            let Some(bus) = &island.bus else { continue };
            let names = labels(island).filter_map(|driver| Bus::parse(&driver.name, &self.design.aliases));
            let names: Vec<Bus> = names.collect();
            let has_label = !names.is_empty();
            // each of its names, translated to the wires of the first one
            let names = if has_label { names } else { vec![bus.clone()] };
            let wires = names.into_iter().flat_map(|bus| bus.members);
            let wires: Vec<_> = wires.filter_map(|wire| Some((self.wires[index] + bus.find(&wire)?, wire.name))).collect();
            buses.push((!has_label, island.sheet, wires));
        }
        // a bus that only has sheet pins finds the labels on the sheet, but not the pins of other sheets
        buses.sort_by_key(|(only_pins, ..)| *only_pins);
        for (only_pins, sheet, wires) in &buses {
            for (wire, name) in wires {
                let key = (*sheet, name.as_str());
                let place = if *only_pins { nets.get(&key).copied() } else { Some(*nets.entry(key).or_insert(*wire)) };
                let Some(place) = place else { continue };
                self.union.join(*wire, place);
                self.links.push(Link { sheet: *sheet, place, wire: *wire });
            }
        }
    }

    fn full_name(&self, island: &Island, rank: Rank, name: &str) -> String {
        let has_path = !matches!(rank, Rank::Pin | Rank::GlobalPower | Rank::GlobalLabel);
        if has_path { format!("{}{name}", self.design.sheets[island.sheet].name) } else { name.to_owned() }
    }

    fn merit(&self, island: &Island, driver: &Driver, name: String) -> Merit {
        // a global name is as good at the bottom as at the top
        let depth = if driver.rank >= Rank::GlobalPower { 0 } else { self.design.sheets[island.sheet].depth };
        (Reverse(driver.rank), depth, name)
    }

    /// What the wires of buses are called, by their place in `trunks`.
    fn wire_names(&mut self) -> HashMap<usize, Wire> {
        let mut names: HashMap<usize, Wire> = HashMap::new();
        for (index, island) in self.islands.iter().enumerate() {
            let (Some(bus), Some(driver)) = (&island.bus, island.drivers.first()) else { continue };
            let merit = self.merit(island, driver, self.full_name(island, driver.rank, &driver.name));
            for (at, member) in bus.members.iter().enumerate() {
                let trunk = self.trunks.find(self.wires[index] + at);
                if names.get(&trunk).is_none_or(|best| merit < best.merit) {
                    let name = self.full_name(island, driver.rank, &member.name);
                    names.insert(trunk, Wire { merit: merit.clone(), sheet: island.sheet, name });
                }
            }
        }
        names
    }

    /// Names that nets have from the buses they are on, by their place in `on_sheet`. Where a net joins wires with different names,
    /// it gives them its own; those are in the second map, by their place in `union`.
    fn names_from_buses(&mut self) -> (HashMap<usize, String>, HashMap<usize, String>) {
        let wires = self.wire_names();
        let mut on: BTreeMap<usize, (usize, Vec<usize>)> = BTreeMap::new();
        let mut places_on: HashMap<usize, Vec<usize>> = HashMap::new();
        for link in std::mem::take(&mut self.links) {
            let (place, trunk) = (self.on_sheet.find(link.place), self.trunks.find(link.wire));
            on.entry(place).or_insert((link.sheet, vec![])).1.push(trunk);
            places_on.entry(trunk).or_default().push(place);
        }
        let mut own: HashMap<usize, String> = HashMap::new();
        for (place, (here, trunks)) in &on {
            let there = || trunks.iter().filter_map(|trunk| wires.get(trunk));
            // what the bus is called where it comes from holds more than its name here
            let Some(best) = there().min_by_key(|wire| (wire.sheet == *here, &wire.merit)) else { continue };
            // wires of one bus that are shorted: the name wanders to the last one where the bus has its name, and stays with
            // the first one on the sheets below
            let same = there().filter(|wire| wire.merit == best.merit).map(|wire| &wire.name);
            let name = if best.sheet == *here { same.max() } else { same.min() };
            own.extend(name.map(|name| (*place, name.clone())));
        }
        let mut renamed: HashMap<String, String> = HashMap::new();
        let mut joined = HashMap::new();
        for (place, (_, trunks)) in &on {
            let Some(name) = own.get(place).map(|name| newest(&renamed, name).to_owned()) else { continue };
            for trunk in trunks {
                let Some(old) = wires.get(trunk).map(|wire| newest(&renamed, &wire.name).to_owned()) else { continue };
                if old != name {
                    renamed.insert(old, name.clone());
                    own.extend(places_on[trunk].iter().map(|place| (*place, name.clone())));
                    joined.insert(self.union.find(*place), name.clone());
                }
            }
        }
        for name in own.values_mut().chain(joined.values_mut()) {
            *name = newest(&renamed, name).to_owned();
        }
        (own, joined)
    }

    fn name(mut self) -> Vec<Option<String>> {
        let islands = self.islands;
        let (from_bus, joined) = self.names_from_buses();
        let mut best: HashMap<usize, Merit> = HashMap::new();
        let mut order = Vec::new();
        let mut nets = Vec::with_capacity(islands.len());
        for (index, island) in islands.iter().enumerate() {
            let Some(driver) = self.driver(island) else {
                nets.push(None);
                continue;
            };
            let net = self.union.find(index);
            let bus = from_bus.get(&self.on_sheet.find(index)).filter(|_| driver.rank < Rank::GlobalPower);
            let name = bus.cloned().unwrap_or_else(|| self.full_name(island, driver.rank, &driver.name));
            let merit = self.merit(island, &driver, name);
            if let Some(best) = best.get_mut(&net) {
                if merit < *best {
                    *best = merit;
                }
            } else {
                best.insert(net, merit);
                order.push(net);
            }
            nets.push(Some(net));
        }
        for (net, name) in joined {
            if let Some(best) = best.get_mut(&net).filter(|(Reverse(rank), ..)| *rank < Rank::GlobalPower) {
                best.2 = name;
            }
        }
        number(&mut best, &order);
        nets.into_iter().map(|net| net.and_then(|net| best.get(&net)).map(|(_, _, name)| name.clone())).collect()
    }

    /// The first driver, as it is after everything on the sheet is known: a pin that is alone is "unconnected".
    fn driver(&self, island: &Island) -> Option<Driver> {
        let first = island.drivers.first()?;
        let is_alone = first.rank == Rank::Pin && island.pins.len() == 1 && !island.no_connect;
        if is_alone { default_name(self.design, island.sheet, island.pins[0], true) } else { Some(first.clone()) }
    }
}

/// What a name has become. Nothing is ever renamed to a name that was given up, so this ends.
fn newest<'a>(renamed: &'a HashMap<String, String>, name: &'a str) -> &'a str {
    let mut name = name;
    while let Some(next) = renamed.get(name) {
        name = next;
    }
    name
}

/// Nets that nobody has named may get the same name by chance, if a reference is used twice. They stay apart.
fn number(best: &mut HashMap<usize, Merit>, order: &[usize]) {
    let mut uses: HashMap<String, usize> = HashMap::new();
    for (_, _, name) in best.values() {
        *uses.entry(name.clone()).or_default() += 1;
    }
    let mut taken: HashSet<String> = uses.keys().cloned().collect();
    for net in order {
        let Some((Reverse(rank), _, name)) = best.get_mut(net) else { continue };
        let Some(count) = uses.get_mut(name.as_str()).filter(|count| *rank <= Rank::SheetPin && **count > 1) else { continue };
        *count -= 1;
        let free = (1..=taken.len() + 1).map(|number| format!("{name}_{number}")).find(|name| !taken.contains(name));
        if let Some(free) = free {
            taken.insert(free.clone());
            *name = free;
        }
    }
}

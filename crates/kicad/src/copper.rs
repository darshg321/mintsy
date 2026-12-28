//! Works out which pads the copper really joins, and compares that with the schematic.
use crate::finding;
use crate::netlist::{Netlist, Pin, natural_key};
use crate::pcb::{Item, Pcb, What};
use board::{Finding, Kind, Severity};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Copper closer than this counts as touching (mm). `KiCad` allows clearances down to about 0.05 mm, and
/// flattens curves to within 0.005 mm, always inside the copper it draws.
const TOUCH: f64 = 0.001;
/// Grid cell (mm); about the size of a pad.
const CELL: f64 = 1.0;
/// Items covering more cells than this are compared with everything instead.
const LARGE: usize = 256;

#[derive(Debug, Default, Clone, Serialize)]
pub struct CopperReport {
    /// False when there is no board file to compare.
    pub compared: bool,
    pub pads: usize,
    pub tracks: usize,
    pub vias: usize,
    pub zones: usize,
    /// Separate pieces of copper that carry at least one pad.
    pub islands: usize,
    /// Schematic nets the copper leaves in several pieces. Only pieces with a pad count: `KiCad` also reports scraps
    /// of a ground pour that are cut off, but nothing is connected to those.
    pub opens: usize,
    /// Pieces of copper that join different schematic nets.
    pub shorts: usize,
    pub findings: Vec<Finding>,
    /// What the comparison could not take into account.
    pub notes: Vec<String>,
}

/// Two pieces that touch although `KiCad` has them on different nets.
#[derive(Debug)]
struct Contact {
    items: (usize, usize),
    at: (f64, f64),
}

#[derive(Debug)]
pub struct Islands {
    parent: Vec<usize>,
    /// Item of each pad.
    pad_items: Vec<usize>,
    contacts: Vec<Contact>,
}

impl Islands {
    pub fn find(pcb: &Pcb) -> Self {
        let mut pad_items = vec![0; pcb.pads.len()];
        for (at, item) in pcb.items.iter().enumerate() {
            if let Some(pad) = item.pad {
                pad_items[pad] = at;
            }
        }
        let mut islands = Self { parent: (0..pcb.items.len()).collect(), pad_items, contacts: Vec::new() };
        let (same_net, other_net): (Vec<_>, Vec<_>) =
            near_pairs(&pcb.items).into_iter().partition(|(a, b)| pcb.items[*a].net == pcb.items[*b].net);
        // Copper on the same net first: then every contact between nets that is found joins two finished pieces.
        for (a, b) in same_net {
            if islands.root(a) != islands.root(b) && contact(&pcb.items[a], &pcb.items[b]).is_some() {
                islands.join(a, b);
            }
        }
        // A track that ends at a pad of a bridge may lie over the pads joined with it. It belongs to the one on its own net.
        let meant = |item: usize, touched: usize| {
            let bridge = pcb.items[touched].bridge.map(|bridge| &pcb.bridges[bridge])?;
            let pads = bridge.pads.iter().map(|pad| islands.pad_items[*pad]);
            pads.into_iter().find(|pad| pcb.items[*pad].net == pcb.items[item].net)
        };
        let found = contacts(&pcb.items, &other_net).into_iter();
        let found: Vec<_> =
            found.map(|((a, b), at)| (a, b, meant(a, b).map(|pad| (a, pad)).or(meant(b, a).map(|pad| (b, pad))), at)).collect();
        for (item, pad) in found.iter().filter_map(|(.., meant, _)| *meant) {
            islands.join(item, pad);
        }
        for (a, b, _, at) in found.into_iter().filter(|(.., meant, _)| meant.is_none()) {
            if islands.root(a) != islands.root(b) {
                islands.join(a, b);
                islands.contacts.push(Contact { items: (a, b), at });
            }
        }
        islands
    }

    /// Copper that was left out as the inside of a part turned out to join nets.
    pub fn short(&mut self, contacts: &[Touch]) {
        for (items, at) in contacts {
            if self.root(items.0) != self.root(items.1) {
                self.join(items.0, items.1);
                self.contacts.push(Contact { items: *items, at: *at });
            }
        }
    }

    fn join(&mut self, a: usize, b: usize) {
        let (from, to) = (self.root(a), self.root(b));
        self.parent[from.max(to)] = from.min(to);
    }

    fn root(&mut self, mut item: usize) -> usize {
        while self.parent[item] != item {
            self.parent[item] = self.parent[self.parent[item]];
            item = self.parent[item];
        }
        item
    }

    fn of_pad(&mut self, pad: usize) -> usize {
        self.root(self.pad_items[pad])
    }
}

/// Item pairs whose bounds come close on a shared layer, in a fixed order.
fn near_pairs(items: &[Item]) -> Vec<(usize, usize)> {
    let bounds: Vec<_> = items.iter().map(Item::bounds).collect();
    let cell = |v: f64| (v / CELL).floor() as i64;
    let mut cells: Vec<((i64, i64), usize)> = Vec::with_capacity(items.len() * 2);
    let mut large = Vec::new();
    for (at, bounds) in bounds.iter().enumerate() {
        let Some(b) = bounds else { continue };
        let (columns, rows) = (cell(b.min.x)..=cell(b.max.x), cell(b.min.y)..=cell(b.max.y));
        let area = (columns.end() - columns.start() + 1).saturating_mul(rows.end() - rows.start() + 1);
        if area > LARGE as i64 {
            large.push(at);
            continue;
        }
        for column in columns {
            for row in rows.clone() {
                cells.push(((column, row), at));
            }
        }
    }
    let ties = |a: usize, b: usize| items[a].bridge.is_some() && items[a].bridge == items[b].bridge;
    let bridge = |at: usize| items[at].bridge.is_some() && items[at].what == What::Drawing;
    let near = |a: usize, b: usize| {
        let close = match (&bounds[a], &bounds[b]) {
            (Some(first), Some(second)) => first.overlaps(second, TOUCH),
            _ => false,
        };
        // the copper of a jumper is a component, not a connection
        close && items[a].layers & items[b].layers != 0 && !ties(a, b) && !bridge(a) && !bridge(b)
    };
    let mut pairs = Vec::new();
    cells.sort_unstable();
    for members in cells.chunk_by(|a, b| a.0 == b.0) {
        for (index, (_, a)) in members.iter().enumerate() {
            pairs.extend(members[index + 1..].iter().filter(|(_, b)| near(*a, *b)).map(|(_, b)| (*a, *b)));
        }
    }
    for (index, a) in large.iter().enumerate() {
        let others = (0..items.len()).filter(|b| !large[..=index].contains(b) && near(*a, *b));
        pairs.extend(others.map(|b| (b.min(*a), b.max(*a))));
    }
    pairs.sort_unstable();
    pairs.dedup();
    pairs
}

/// Two items that touch, and where.
pub type Touch = ((usize, usize), (f64, f64));
type Contacts = Vec<Touch>;

/// The pairs that touch, in the same order. On a good board there are none, and finding that out is most of the work here: every
/// track has to be compared with the edges of the ground plane around it. Several threads share it.
fn contacts(items: &[Item], pairs: &[(usize, usize)]) -> Contacts {
    /// Fewer are not worth a thread.
    const SHARE: usize = 2000;
    const THREADS: usize = 6;
    let of = |pairs: &[(usize, usize)]| -> Contacts {
        pairs.iter().filter_map(|(a, b)| Some(((*a, *b), contact(&items[*a], &items[*b])?))).collect()
    };
    let share = pairs.len().div_ceil(THREADS).max(SHARE);
    let (first, rest) = pairs.split_at(share.min(pairs.len()));
    host::thread::scope(|scope| {
        let others: Vec<_> = rest.chunks(share).map(|pairs| scope.spawn(move || of(pairs))).collect();
        let mut found = of(first);
        for (other, pairs) in others.into_iter().zip(rest.chunks(share)) {
            // a thread that failed is no reason to miss a short
            found.extend(other.join().unwrap_or_else(|_| of(pairs)));
        }
        found
    })
}

/// Where two items of one footprint touch.
pub fn touching(a: &Item, b: &Item) -> Option<(f64, f64)> {
    let close = a.bounds()?.overlaps(&b.bounds()?, TOUCH) && a.layers & b.layers != 0;
    close.then(|| contact(a, b)).flatten()
}

/// Where two items touch.
fn contact(a: &Item, b: &Item) -> Option<(f64, f64)> {
    let pairs = a.shapes.iter().flat_map(|first| b.shapes.iter().map(move |second| (first, second)));
    let (first, second) = pairs.into_iter().find(|(first, second)| first.touches(second, TOUCH))?;
    let middle = |low1: f64, low2: f64, high1: f64, high2: f64| f64::midpoint(low1.max(low2), high1.min(high2));
    let (p, q) = (&first.bounds, &second.bounds);
    Some((middle(p.min.x, q.min.x, p.max.x, q.max.x), middle(p.min.y, q.min.y, p.max.y, q.max.y)))
}

/// Compares copper and schematic.
pub fn compare(netlist: &Netlist, pcb: &Pcb, islands: &mut Islands) -> CopperReport {
    let count = |what| pcb.items.iter().filter(|item| item.what == what).count();
    let mut report = CopperReport {
        compared: true,
        pads: count(What::Pad),
        tracks: count(What::Track),
        vias: count(What::Via),
        zones: count(What::Zone),
        notes: pcb.notes.clone(),
        ..CopperReport::default()
    };
    report.notes.sort();
    report.notes.dedup();
    let drawn = drawn_nets(netlist);

    // net -> piece of copper -> its pads
    let mut pieces: BTreeMap<&str, BTreeMap<usize, BTreeSet<String>>> = BTreeMap::new();
    let mut nets_of: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    let mut foreign = BTreeSet::new();
    for (index, pad) in pcb.pads.iter().enumerate() {
        let island = islands.of_pad(index);
        let name = format!("{}.{}", pad.reference, pad.number);
        match drawn.get(&(pad.reference.as_str(), pad.number.as_str())) {
            Some(Some(net)) => {
                pieces.entry(net).or_default().entry(island).or_default().insert(name);
                nets_of.entry(island).or_default().insert((*net).to_owned());
            }
            Some(None) => {
                nets_of.entry(island).or_default().insert(format!("{name}, which the schematic leaves unconnected"));
            }
            None if pad.number.is_empty() => {}
            None => {
                nets_of.entry(island).or_default();
                if !netlist.components.iter().any(|component| component.reference == pad.reference) {
                    foreign.insert(pad.reference.clone());
                }
            }
        }
    }
    report.islands = nets_of.len();

    for (net, parts) in &pieces {
        // the part itself joins pads that have the same number, like the tab of a regulator and its middle pin
        let mut parts_joined: Vec<BTreeSet<String>> = Vec::new();
        for pads in parts.values() {
            let mut pads = pads.clone();
            parts_joined.retain(|other| {
                let is_joined = !other.is_disjoint(&pads);
                if is_joined {
                    pads.extend(other.iter().cloned());
                }
                !is_joined
            });
            parts_joined.push(pads);
        }
        let parts = parts_joined;
        if parts.len() < 2 {
            continue;
        }
        report.opens += 1;
        let mut groups: Vec<_> = parts.iter().collect();
        groups.sort_by_key(|pads| std::cmp::Reverse(pads.len()));
        let text: Vec<_> = groups.iter().map(|pads| list(pads)).collect();
        report.findings.push(finding(
            Severity::Error,
            Kind::Signal,
            &[],
            &[net],
            format!(
                "{net} is one net in the schematic, but the copper leaves it in {} pieces: {}",
                parts.len(),
                text.join(" | ")
            ),
        ));
    }
    for (island, nets) in nets_of.iter().filter(|(_, nets)| nets.len() > 1) {
        report.shorts += 1;
        let contacts: Vec<String> = (0..islands.contacts.len())
            .filter(|at| islands.root(islands.contacts[*at].items.0) == *island)
            .collect::<Vec<_>>()
            .into_iter()
            .take(3)
            .map(|at| describe(pcb, &islands.contacts[at]))
            .collect();
        let place = if contacts.is_empty() { String::new() } else { format!(": {}", contacts.join("; ")) };
        let refs: Vec<&str> = nets.iter().map(String::as_str).collect();
        report.findings.push(finding(
            Severity::Error,
            Kind::Conflict,
            &[],
            &refs,
            format!("copper joins {}{place}", refs.join(" and ")),
        ));
    }
    missing(netlist, pcb, &mut report);
    if !foreign.is_empty() {
        report.notes.push(format!("on the board but not in the schematic: {}", list(&foreign)));
    }
    report
}

type Drawn<'a> = BTreeMap<(&'a str, &'a str), Option<&'a str>>;

fn drawn_nets(netlist: &Netlist) -> Drawn<'_> {
    let pins = netlist.components.iter().flat_map(|component| component.pins.iter().map(move |pin| (component, pin)));
    pins.map(|(component, pin)| ((component.reference.as_str(), pin.number.as_str()), pin.net.as_deref())).collect()
}

/// Up to eight names, in natural order.
fn list(names: &BTreeSet<String>) -> String {
    let mut names: Vec<_> = names.iter().map(String::as_str).collect();
    names.sort_by_cached_key(|name| natural_key(name));
    let more = names.len().saturating_sub(8);
    names.truncate(8);
    let tail = if more > 0 { format!(" and {more} more") } else { String::new() };
    format!("{}{tail}", names.join(", "))
}

fn describe(pcb: &Pcb, contact: &Contact) -> String {
    let (a, b) = (&pcb.items[contact.items.0], &pcb.items[contact.items.1]);
    let name = |item: &Item| {
        let what = match (item.what, item.pad.and_then(|pad| pcb.pads.get(pad))) {
            (_, Some(pad)) => format!("pad {}.{}", pad.reference, pad.number),
            (What::Track, _) => "a track".to_owned(),
            (What::Via, _) => "a via".to_owned(),
            (What::Zone, _) => "a zone".to_owned(),
            (What::Drawing | What::Pad, _) => "a copper drawing".to_owned(),
        };
        if item.net.is_empty() { what } else { format!("{what} of {}", item.net) }
    };
    let layer = (a.layers & b.layers).trailing_zeros() as usize;
    let layer = pcb.layer_names.get(layer).map_or("", String::as_str);
    format!("{} touches {} at ({:.2}, {:.2}) mm on {layer}", name(a), name(b), contact.at.0, contact.at.1)
}

/// Parts and pins drawn in the schematic that have no copper at all.
fn missing(netlist: &Netlist, pcb: &Pcb, report: &mut CopperReport) {
    let pads: BTreeSet<_> = pcb.pads.iter().map(|pad| (pad.reference.as_str(), pad.number.as_str())).collect();
    for component in netlist.components.iter().filter(|component| component.fitted && !component.pins.is_empty()) {
        let reference = component.reference.as_str();
        if !pcb.footprints.iter().any(|footprint| footprint == reference) {
            // the board works without a place for a probe
            let is_test_point = component.symbol.contains("TestPoint") || component.footprint.contains("TestPoint");
            report.findings.push(finding(
                if is_test_point { Severity::Warning } else { Severity::Error },
                Kind::Signal,
                &[reference],
                &[],
                format!("{reference} ({}) is in the schematic but not on the board", component.value),
            ));
            continue;
        }
        let without = component.pins.iter().filter(|pin| !pads.contains(&(reference, &pin.number)));
        // the metal shell of a connector works without a connection, only not as a shield
        let (shell, without): (Vec<_>, Vec<_>) = without.partition(|pin| {
            matches!(pin.function.to_ascii_uppercase().as_str(), "SHIELD" | "SHELL" | "SHLD" | "MP" | "MOUNTPIN")
        });
        let numbers = |pins: Vec<&Pin>| pins.into_iter().map(|pin| pin.number.clone()).collect::<BTreeSet<String>>();
        let (shell, without) = (numbers(shell), numbers(without));
        if !shell.is_empty() {
            report.findings.push(finding(
                Severity::Warning,
                Kind::Signal,
                &[reference],
                &[],
                format!(
                    "{reference} has no pad for schematic pin {}, its metal shell: the footprint numbers those pads \
                     differently, so they are not connected",
                    list(&shell)
                ),
            ));
        }
        if !without.is_empty() {
            report.findings.push(finding(
                Severity::Error,
                Kind::Signal,
                &[reference],
                &[],
                format!("{reference} has no pad for schematic pin {}", list(&without)),
            ));
        }
    }
}

/// Replaces the drawn connections by the routed ones. Also returns the names of nets that vanished in a short,
/// with the net that swallowed them.
pub fn as_routed(netlist: &Netlist, pcb: &Pcb, islands: &mut Islands) -> (Netlist, BTreeMap<String, String>) {
    let drawn = drawn_nets(netlist);
    // several pads with one number are one pin: the part itself joins them
    let mut first_pad: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let mut joined: Vec<(usize, usize)> = Vec::new();
    for (index, pad) in pcb.pads.iter().enumerate().filter(|(_, pad)| !pad.number.is_empty()) {
        let key = (pad.reference.as_str(), pad.number.as_str());
        if let Some(first) = first_pad.get(&key) {
            joined.push((*first, index));
        } else {
            first_pad.insert(key, index);
        }
    }
    let mut whole = Islands { parent: islands.parent.clone(), pad_items: islands.pad_items.clone(), contacts: Vec::new() };
    for (a, b) in joined {
        let (a, b) = (whole.of_pad(a), whole.of_pad(b));
        whole.parent[a.max(b)] = a.min(b);
    }

    // piece of copper -> how many pins of each drawn net it carries, and how many pins in all
    let mut votes: BTreeMap<usize, (BTreeMap<&str, usize>, usize)> = BTreeMap::new();
    for (key, pad) in &first_pad {
        if let Some(net) = drawn.get(key) {
            let (nets, pins) = votes.entry(whole.of_pad(*pad)).or_default();
            *pins += 1;
            if let Some(net) = net {
                *nets.entry(*net).or_default() += 1;
            }
        }
    }
    let mut claims: Vec<(usize, &str, usize)> = Vec::new();
    let mut names: BTreeMap<usize, String> = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    for (island, (nets, pins)) in &votes {
        let best = nets.iter().max_by_key(|(name, count)| (**count, std::cmp::Reverse(**name)));
        match best {
            Some((name, count)) => claims.push((*count, name, *island)),
            // pads the schematic leaves open, but copper joins
            None if *pins > 1 => {
                names.insert(*island, format!("copper-{island}"));
            }
            None => {}
        }
        if let Some((best, _)) = best {
            aliases.extend(nets.keys().filter(|net| *net != best).map(|net| ((*net).to_owned(), (*island, *best))));
        }
    }
    // the biggest piece keeps the name, the others become "name~2", "name~3"
    claims.sort_by_key(|(count, name, island)| (std::cmp::Reverse(*count), *name, *island));
    let mut used: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, name, island) in claims {
        let number = used.entry(name).or_default();
        *number += 1;
        names.insert(island, if *number == 1 { name.to_owned() } else { format!("{name}~{number}") });
    }
    let mut routed = netlist.clone();
    for component in &mut routed.components {
        for pin in &mut component.pins {
            let pad = first_pad.get(&(component.reference.as_str(), pin.number.as_str()));
            pin.net = pad.and_then(|pad| names.get(&whole.of_pad(*pad)).cloned());
        }
    }
    let used: BTreeSet<String> = names.values().cloned().collect();
    let gone = aliases.into_iter().filter(|(net, _)| !used.contains(net));
    let aliases = gone.filter_map(|(net, (island, _))| Some((net, names.get(&island)?.clone()))).collect();
    routed.nets = used.into_iter().collect();
    routed.nets.sort_by_cached_key(|net| natural_key(net));
    (routed, aliases)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netlist::{Component, Pin};

    /// R1.1 -- track -- via -- track on the back -- R2.1, and a zone on R1.2 and R2.2.
    fn board(extra: &str) -> String {
        let footprint = |name: &str, x: f64| {
            format!(
                r#"(footprint "R" (layer "F.Cu") (at {x} 10 90) (property "Reference" "{name}" (at 0 0))
                 (pad "1" smd roundrect (at -1 0 90) (size 0.6 0.6) (layers "F.Cu" "F.Mask") (roundrect_rratio 0.25) (net 1 "/A"))
                 (pad "2" smd rect (at 1 0 90) (size 0.6 0.6) (layers "F.Cu") (net 2 "GND")))"#
            )
        };
        // turned by 90 degrees: pad 1 sits at y = 11, pad 2 at y = 9
        format!(
            r#"(kicad_pcb (version 20241229) (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (5 "F.SilkS" user))
            (net 0 "") (net 1 "/A") (net 2 "GND") {} {}
            (segment (start 5 11) (end 7 11) (width 0.2) (layer "F.Cu") (net 1))
            (via (at 7 11) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
            (arc (start 7 11) (mid 10 14) (end 13 11) (width 0.2) (layer "B.Cu") (net 1))
            (via (at 13 11) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
            (segment (start 13 11) (end 15 11) (width 0.2) (layer "F.Cu") (net 1))
            (zone (net 2) (net_name "GND") (layer "F.Cu") (filled_polygon (layer "F.Cu")
              (pts (xy 4 8) (xy 16 8) (xy 16 10) (xy 4 10))))
            {extra})"#,
            footprint("R1", 5.0),
            footprint("R2", 15.0)
        )
    }

    fn drawn() -> Netlist {
        let pin = |number: &str, net: &str| Pin { number: number.into(), net: Some(net.into()), ..Pin::default() };
        let part = |name: &str| Component {
            reference: name.into(),
            fitted: true,
            pins: vec![pin("1", "/A"), pin("2", "GND")],
            ..Component::default()
        };
        Netlist { nets: vec!["/A".into(), "GND".into()], components: vec![part("R1"), part("R2")], notes: vec![] }
    }

    fn run(text: &str) -> (CopperReport, Netlist, BTreeMap<String, String>) {
        let pcb = Pcb::parse(text).unwrap();
        let mut islands = Islands::find(&pcb);
        let report = compare(&drawn(), &pcb, &mut islands);
        let (routed, aliases) = as_routed(&drawn(), &pcb, &mut islands);
        (report, routed, aliases)
    }

    fn net(netlist: &Netlist, part: usize, pin: usize) -> &str {
        netlist.components[part].pins[pin].net.as_deref().unwrap_or("-")
    }

    #[test]
    fn follows_tracks_vias_arcs_and_zones() {
        let (report, routed, _) = run(&board(""));
        assert_eq!((report.opens, report.shorts, report.islands), (0, 0, 2), "{:?}", report.findings);
        assert_eq!((net(&routed, 0, 0), net(&routed, 1, 0), net(&routed, 1, 1)), ("/A", "/A", "GND"));
    }

    #[test]
    fn finds_opens() {
        let (report, routed, _) = run(&board("").replace("(at 13 11)", "(at 13 12.5)"));
        assert_eq!((report.opens, report.shorts), (1, 0));
        assert!(report.findings[0].message.contains("R1.1 | R2.1"), "{}", report.findings[0].message);
        assert_eq!((net(&routed, 0, 0), net(&routed, 1, 0)), ("/A", "/A~2"));
    }

    /// The tab of a regulator has the number of its middle pin. Nobody has to draw a track between two pads that the part joins.
    #[test]
    fn a_part_joins_its_pads_with_the_same_number() {
        let broken = board("").replace("(at 13 11)", "(at 13 12.5)");
        let bridge = r#"(footprint "x" (layer "F.Cu") (at 0 0) (property "Reference" "R1" (at 0 0))
            (pad "1" smd rect (at 15 12) (size 0.4 0.4) (layers "F.Cu") (net 1 "/A")))"#;
        assert_eq!(run(&broken).0.opens, 1);
        let joined = broken.replacen(
            "(segment",
            &format!("{bridge} (segment (start 15 12) (end 15 11) (width 0.2) (layer \"F.Cu\") (net 1)) (segment"),
            1,
        );
        assert_eq!(run(&joined).0.opens, 0);
    }

    #[test]
    fn finds_shorts_and_where() {
        let (report, routed, aliases) = run(&board(r#"(segment (start 7 11) (end 7 9.9) (width 0.2) (layer "F.Cu") (net 1))"#));
        assert_eq!((report.opens, report.shorts), (0, 1));
        let message = &report.findings[0].message;
        assert!(message.contains("a zone of GND touches a track of /A at (7.00, 9.90) mm on F.Cu"), "{message}");
        assert_eq!(net(&routed, 0, 0), net(&routed, 0, 1));
        assert_eq!(aliases.len(), 1);
        // the same track on the back passes under the zone
        let (report, ..) = run(&board(r#"(segment (start 7 11) (end 7 9.9) (width 0.2) (layer "B.Cu") (net 1))"#));
        assert_eq!(report.shorts, 0);
    }

    #[test]
    fn close_is_not_touching() {
        let track = |y: f64| board(&format!(r#"(segment (start 7 11) (end 7 {y}) (width 0.2) (layer "F.Cu") (net 1))"#));
        assert_eq!(run(&track(10.15)).0.shorts, 0, "0.05 mm clearance");
        assert_eq!(run(&track(10.10)).0.shorts, 1, "edges meet");
    }

    #[test]
    fn reports_parts_missing_from_the_board() {
        let (report, routed, _) = run(&board("").replace("\"R2\"", "\"R9\""));
        assert!(report.findings.iter().any(|f| f.kind.name() == "signal" && f.is_about("R2")));
        assert!(report.notes.iter().any(|note| note.contains("R9")));
        assert_eq!(net(&routed, 1, 0), "-");
    }
}

//! Every pinout of the library against the symbols that `KiCad` 10 brings along, which other people have drawn from the same
//! data sheets. They are not part of `BoardSim`: see `symbols` for where the test looks for them.
use crate::identify::{self, Status};
use crate::netlist::{Component, Pin};
use crate::{pinout, sexpr};
use library::{Library, pattern};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
struct Symbol {
    extends: Option<String>,
    fields: BTreeMap<String, String>,
    pins: Vec<Pin>,
}

fn tools(inside: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tools").join(inside)
}

/// The symbols of `KiCad`, unpacked from gitlab.com/kicad/libraries/kicad-symbols, tag 10.0.0. None if they are not there.
fn symbols() -> Vec<Component> {
    let mut all = Vec::new();
    for library in std::fs::read_dir(tools("kicad-symbols/kicad-symbols-10.0.0")).into_iter().flatten().flatten() {
        let library = library.path();
        let Some(name) = library.file_name().and_then(|name| name.to_str()?.strip_suffix(".kicad_symdir")) else { continue };
        let mut read = BTreeMap::new();
        for file in std::fs::read_dir(&library).unwrap().flatten() {
            let text = std::fs::read_to_string(file.path()).unwrap();
            let tree = sexpr::parse(&text).unwrap();
            read.extend(tree.root().children("symbol").map(symbol));
        }
        for (own, symbol) in &read {
            let mut symbol = symbol.clone();
            while let Some(base) = symbol.extends.take().and_then(|base| read.get(&base)) {
                symbol.extends.clone_from(&base.extends);
                symbol.pins.clone_from(&base.pins);
                for (name, text) in &base.fields {
                    symbol.fields.entry(name.clone()).or_insert_with(|| text.clone());
                }
            }
            symbol.pins.sort_by(|a, b| a.number.cmp(&b.number));
            symbol.pins.dedup_by(|a, b| a.number == b.number);
            let take = |name: &str| symbol.fields.get(name).cloned().unwrap_or_default();
            all.push(Component {
                reference: "U1".to_owned(),
                value: own.clone(),
                footprint: take("Footprint"),
                symbol: format!("{name}:{own}"),
                description: take("Description"),
                fields: symbol.fields.clone(),
                fitted: true,
                pins: symbol.pins,
                bridged: Vec::new(),
            });
        }
    }
    all
}

fn symbol(node: sexpr::Node) -> (String, Symbol) {
    fn pins(node: sexpr::Node, found: &mut Vec<Pin>) {
        for pin in node.children("pin") {
            let (number, name) = (pin.text("number").unwrap_or_default(), pin.text("name").unwrap_or_default());
            found.push(Pin {
                number: number.to_owned(),
                function: if name == "~" { String::new() } else { name.to_owned() },
                kind: pin.arg(0).unwrap_or_default().to_owned(),
                net: Some(format!("N{number}")),
                unit: 0,
            });
        }
        node.children("symbol").for_each(|unit| pins(unit, found));
    }
    let mut symbol = Symbol { extends: node.text("extends").map(str::to_owned), ..Symbol::default() };
    pins(node, &mut symbol.pins);
    let fields = node.children("property").filter_map(|field| Some((field.arg(0)?.to_owned(), field.arg(1)?.to_owned())));
    symbol.fields = fields.filter(|(_, text)| !text.is_empty()).collect();
    (node.arg(0).unwrap_or_default().to_owned(), symbol)
}

/// All footprints that `KiCad` has, by name.
fn footprints() -> Vec<String> {
    let names = std::fs::read_to_string(tools("kicad-footprints/names.txt")).unwrap_or_default();
    let name = |line: &str| Some(line.strip_suffix(".kicad_mod")?.replace(".pretty/", ":"));
    names.lines().filter_map(name).collect()
}

/// Whether a footprint can have so many pads, one of them below the chip: "QFN-28-1EP" with 32 is a mistake of the filter.
fn may_have(footprint: &str, pads: usize) -> bool {
    let mut numbers = footprint.split(['-', '_']).filter_map(|word| word.parse::<usize>().ok());
    numbers.find(|number| *number > 7 && *number != 23).is_none_or(|number| (number..=number + 1).contains(&pads))
}

/// Differences that are none of ours, with the reason.
const EXPLAINED: &[(&str, &str)] = &[
    // SLVSAQ5E, pin functions: pad 4 is EN_hys. KiCad draws the TPS62125 with the pins of the TPS62170
    ("tps62125", "Regulator_Switching:TPS62125DSG"),
];

#[test]
fn pinouts_against_the_symbols_of_kicad() {
    linked::register();
    let library = Library::built_in().unwrap();
    let footprints = footprints();
    // what an entry looks at in the name of a footprint
    let mut asks: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (entry, rule) in library.rules() {
        let packages = rule.package.iter().flat_map(|package| &package.footprint);
        let all = packages.chain(rule.when.iter().flat_map(|when| &when.footprint));
        asks.entry(&entry.id).or_default().extend(all.map(String::as_str));
    }
    let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut checked = BTreeSet::new();
    let mut confirmed = BTreeSet::new();
    for component in symbols() {
        let filters = component.fields.get("ki_fp_filters").cloned().unwrap_or_default();
        let filters: Vec<&str> = filters.split_whitespace().collect();
        let fits = |name: &&String| {
            let own = name.split_once(':').map_or("", |(_, own)| own);
            filters.iter().any(|filter| pattern::matches(filter, if filter.contains(':') { name } else { own }).is_some())
        };
        let known = |component: &Component| {
            let found = identify::identify(library, component);
            let is_real = found.coverage.status != Status::Unmodelled
                && library.head(&found.coverage.entry).is_some_and(|head| !head.generic);
            found.part.filter(|_| is_real).map(|part| (found.coverage, part))
        };
        let Some((coverage, _)) = known(&component) else { continue };
        let asks = asks.get(coverage.entry.as_str()).cloned().unwrap_or_default();
        // one footprint of each sort is enough
        let sort = |name: &str| -> Vec<bool> { asks.iter().map(|ask| pattern::matches(ask, name).is_some()).collect() };
        let mut all: BTreeMap<Vec<bool>, String> = BTreeMap::from([(sort(&component.footprint), component.footprint.clone())]);
        if !asks.is_empty() {
            for footprint in footprints.iter().filter(fits).filter(|name| may_have(name, component.pins.len())) {
                all.entry(sort(footprint)).or_insert_with(|| footprint.clone());
            }
        }
        for footprint in all.into_values() {
            let component = Component { footprint, ..component.clone() };
            let Some((coverage, part)) = known(&component) else { continue };
            if let Some(rule) = library.rules().find(|(entry, _)| entry.id == coverage.entry) {
                let same = |package: &&library::Package| {
                    let is_there = |pad: &String| part.pins.iter().any(|pin| pin.number == *pad);
                    package.pads.iter().all(|(pad, role)| is_there(pad) || matches!(role.as_str(), "NC" | "GND" | "EP" | "DNC"))
                        && part.pins.iter().all(|pin| package.pads.get(&pin.number).is_none_or(|role| *role == pin.name))
                };
                let all = library.rules().filter(|(entry, _)| entry.id == rule.0.id).flat_map(|(_, rule)| &rule.package);
                confirmed.extend(all.filter(same).map(|package| format!("{:?}", package.pads)));
            }
            checked.insert((coverage.entry.clone(), component.symbol.clone()));
            let drawn: Vec<(&str, &str)> =
                component.pins.iter().map(|pin| (pin.number.as_str(), pin.function.as_str())).collect();
            let wrong = pinout::contradictions(&drawn, &part.pins, &BTreeMap::new());
            if !wrong.is_empty() && !EXPLAINED.contains(&(coverage.entry.as_str(), component.symbol.as_str())) {
                let pads: Vec<String> = wrong.iter().map(|w| format!("{}: {} is {}", w.pad, w.symbol, w.library)).collect();
                let what = format!("{} {} [{}]", coverage.entry, component.symbol, pads.join(", "));
                seen.entry(what).or_default().insert(component.footprint);
            }
        }
    }
    let entries: BTreeSet<&String> = checked.iter().map(|(entry, _)| entry).collect();
    let open = library.rules().flat_map(|(entry, rule)| rule.package.iter().map(move |package| (entry, package)));
    let open = open.filter(|(_, package)| !confirmed.contains(&format!("{:?}", package.pads)));
    let open: BTreeSet<String> =
        open.map(|(entry, package)| format!("{} {:?} {} pads", entry.id, package.footprint, package.pads.len())).collect();
    println!("{} symbols of {} entries; without a symbol: {open:#?}", checked.len(), entries.len());
    assert!(seen.is_empty(), "the pinout of the library and the symbol of KiCad differ: {seen:#?}");
    assert!(checked.is_empty() || checked.len() > 800 && entries.len() > 120, "{} symbols compared", checked.len());
}

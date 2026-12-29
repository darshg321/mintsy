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
    arrow: Option<[String; 2]>,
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
                symbol.arrow.clone_from(&base.arrow);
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
                arrow: symbol.arrow,
                marks: None,
                ..Component::default()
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
    let extends = node.text("extends").map(str::to_owned);
    let mut symbol = Symbol { extends, arrow: crate::arrow::of_symbol(node), ..Symbol::default() };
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
    // SCLS081 and SCLS078: these pads are the outputs of the gates. KiCad's IEEE symbols call some or all of them inputs
    ("and", "74xx_IEEE:7408"),
    ("inverter", "74xx_IEEE:7404"),
];

/// What came out of holding symbols against the library.
#[derive(Default)]
struct Compared {
    /// Entry and symbol.
    pairs: BTreeSet<(String, String)>,
    /// Pinouts that a symbol with names has agreed with, and all others.
    confirmed: BTreeSet<String>,
    /// What differs, and in which footprint.
    wrong: BTreeMap<String, BTreeSet<String>>,
}

impl Compared {
    fn add(&mut self, component: &Component) {
        let Some((coverage, part)) = known(component) else { return };
        let drawn: Vec<(&str, &str)> = component.pins.iter().map(|pin| (pin.number.as_str(), pin.function.as_str())).collect();
        let wrong = pinout::contradictions(&drawn, &part.pins, &BTreeMap::new());
        let kinds = if part.model == "Logic" { wrong_kinds(component, &part) } else { None };
        let is_explained = EXPLAINED.contains(&(coverage.entry.as_str(), component.symbol.as_str()));
        if let Some(wrong) = kinds.as_ref().filter(|wrong| !wrong.is_empty() && !is_explained) {
            let what = format!("{} {} {wrong:?}", coverage.entry, component.symbol);
            self.wrong.entry(what).or_default().insert(component.footprint.clone());
        }
        if wrong.is_empty() {
            let named = drawn.iter().filter(|(pad, name)| !name.is_empty() && name != pad).count();
            let of_entry = library().rules().filter(|(entry, _)| entry.id == coverage.entry).flat_map(|(_, rule)| &rule.package);
            let is_there = |pad: &String| part.pins.iter().any(|pin| pin.number == *pad);
            let same = |package: &&library::Package| {
                package.pads.iter().all(|(pad, role)| is_there(pad) || matches!(role.as_str(), "NC" | "GND" | "EP" | "DNC"))
                    && part.pins.iter().all(|pin| package.pads.get(&pin.number).is_none_or(|role| *role == pin.name))
            };
            if named * 2 > drawn.len() || kinds.is_some_and(|wrong| wrong.is_empty()) {
                self.confirmed.extend(of_entry.filter(same).map(|package| format!("{:?}", package.pads)));
            }
        } else if !is_explained {
            let pads: Vec<String> = wrong.iter().map(|w| format!("{}: {} is {}", w.pad, w.symbol, w.library)).collect();
            let what = format!("{} {} [{}]", coverage.entry, component.symbol, pads.join(", "));
            self.wrong.entry(what).or_default().insert(component.footprint.clone());
        }
        self.pairs.insert((coverage.entry, component.symbol.clone()));
    }
    fn entries(&self) -> usize {
        self.pairs.iter().map(|(entry, _)| entry).collect::<BTreeSet<_>>().len()
    }
}

/// Most gates have pins without names, but with their electrical types: they must be those of the function tables.
fn wrong_kinds(component: &Component, part: &board::PartSpec) -> Option<Vec<String>> {
    let cells = part.params.get("cells")?.as_array()?;
    let is_in = |side: &str, role: &str| {
        let names = cells.iter().filter_map(|cell| cell.get(side)?.as_array()).flatten().filter_map(|name| name.as_str());
        names.map(|name| name.replace(['#', '<'], "*")).any(|name| pattern::matches(&name, role).is_some())
    };
    let is_supply = |role: &str| role.starts_with("VCC") || role == "GND";
    let is_wrong = |pin: &&Pin| {
        let role = part.pins.iter().find(|other| other.number == pin.number).map_or("", |pin| pin.name.as_str());
        match pin.kind.as_str() {
            "output" | "tri_state" | "open_collector" => !is_in("out", role),
            "input" => !is_in("in", role),
            "power_in" => !is_supply(role),
            _ => false,
        }
    };
    let typed =
        component.pins.iter().filter(|pin| matches!(pin.kind.as_str(), "output" | "tri_state" | "open_collector" | "input"));
    (typed.count() > 1)
        .then(|| component.pins.iter().filter(is_wrong).map(|pin| format!("{} {}", pin.number, pin.kind)).collect())
}

fn library() -> &'static Library {
    linked::register();
    Library::built_in().unwrap()
}

/// What a component is if it is one of the real parts of the library.
fn known(component: &Component) -> Option<(identify::Coverage, board::PartSpec)> {
    let found = identify::identify(library(), component);
    let is_real =
        found.coverage.status != Status::Unmodelled && library().head(&found.coverage.entry).is_some_and(|head| !head.generic);
    found.part.filter(|_| is_real).map(|part| (found.coverage, part))
}

/// Every symbol of `KiCad` in every sort of footprint that it is meant for.
fn with_kicad() -> Compared {
    let footprints = footprints();
    // what an entry looks at in the name of a footprint
    let mut asks: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (entry, rule) in library().rules() {
        let packages = rule.package.iter().flat_map(|package| &package.footprint);
        let all = packages.chain(rule.when.iter().flat_map(|when| &when.footprint));
        asks.entry(&entry.id).or_default().extend(all.map(String::as_str));
    }
    let mut compared = Compared::default();
    for component in symbols() {
        let Some((coverage, _)) = known(&component) else { continue };
        let filters = component.fields.get("ki_fp_filters").cloned().unwrap_or_default();
        let filters: Vec<&str> = filters.split_whitespace().collect();
        let fits = |name: &&String| {
            let own = name.split_once(':').map_or("", |(_, own)| own);
            filters.iter().any(|filter| pattern::matches(filter, if filter.contains(':') { name } else { own }).is_some())
        };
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
            compared.add(&Component { footprint, ..component.clone() });
        }
    }
    compared
}

/// The symbols on the boards of others that lie in `.ref`, and on those of the owner of this project.
fn with_boards() -> Compared {
    fn schematics(folder: &Path, depth: u32, found: &mut Vec<PathBuf>) {
        for item in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = item.path();
            if path.is_dir() && depth > 0 {
                schematics(&path, depth - 1, found);
            } else if path.extension().is_some_and(|extension| extension == "kicad_pro") {
                found.push(path.with_extension("kicad_sch"));
            }
        }
    }
    let mut all = Vec::new();
    schematics(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.ref/boards"), 8, &mut all);
    let home = std::env::var_os("HOME").map_or_default(PathBuf::from).join("coding");
    for own in ["icey", "ultisense", "mini-air"] {
        schematics(&home.join(own), 3, &mut all);
    }
    let mut compared = Compared::default();
    for schematic in all.iter().filter(|schematic| schematic.is_file()) {
        let Ok(netlist) = crate::sch::read(schematic, None) else { continue };
        netlist.components.iter().filter(|component| !component.pins.is_empty()).for_each(|component| compared.add(component));
    }
    compared
}

#[test]
fn pinouts_against_the_symbols_of_others() {
    let (kicad, boards) = (with_kicad(), with_boards());
    let open = library().rules().flat_map(|(entry, rule)| rule.package.iter().map(move |package| (entry, package)));
    let open = open.filter(|(_, package)| {
        let pads = format!("{:?}", package.pads);
        !kicad.confirmed.contains(&pads) && !boards.confirmed.contains(&pads)
    });
    let open: BTreeSet<String> =
        open.map(|(entry, package)| format!("{} {:?} {} pads", entry.id, package.footprint, package.pads.len())).collect();
    println!("KiCad: {} symbols of {} entries", kicad.pairs.len(), kicad.entries());
    println!("boards: {} symbols of {} entries", boards.pairs.len(), boards.entries());
    println!("no symbol for {open:#?}");
    assert!(kicad.wrong.is_empty(), "the pinout of the library and the symbol of KiCad differ: {:#?}", kicad.wrong);
    assert!(boards.wrong.is_empty(), "the pinout of the library and the symbol of a board differ: {:#?}", boards.wrong);
    // they are not there on every computer, but where they are, most of the library is in them
    assert!(kicad.pairs.is_empty() || kicad.pairs.len() > 800 && kicad.entries() > 120, "{} symbols", kicad.pairs.len());
    assert!(boards.pairs.is_empty() || boards.entries() > 60, "{} entries on boards", boards.entries());
}

/// Symbols of `KiCad` that are drawn with triangle and bar and have an A and a K at their pins: both must say the same.
#[test]
fn drawings_of_diodes_against_their_names() {
    let (mut same, mut wrong, mut undrawn) = (0, Vec::new(), Vec::new());
    for component in symbols() {
        let pad = |name: &str| component.pins.iter().find(|pin| pin.function == name).map(|pin| pin.number.clone());
        let [Some(anode), Some(cathode)] = [pad("A"), pad("K")] else { continue };
        if component.pins.len() != 2 {
            continue;
        }
        match &component.arrow {
            None => undrawn.push(component.symbol.clone()),
            Some(arrow) if *arrow == [anode, cathode] => same += 1,
            Some(_) => wrong.push(component.symbol.clone()),
        }
    }
    println!("{same} agree, not drawn as a diode: {undrawn:?}");
    assert!(wrong.is_empty(), "{wrong:?}");
    assert!(same + undrawn.len() == 0 || same > 500 && undrawn.len() * 20 < same, "{same} agree, {} are not seen", undrawn.len());
}

/// The marks of footprints on the boards of others against the names of the pins that go to their pads.
#[test]
fn marks_of_diodes_against_their_names() {
    fn boards(folder: &Path, depth: u32, found: &mut Vec<PathBuf>) {
        for path in std::fs::read_dir(folder).into_iter().flatten().flatten().map(|item| item.path()) {
            if path.is_dir() && depth > 0 {
                boards(&path, depth - 1, found);
            } else if path.extension().is_some_and(|extension| extension == "kicad_pcb") {
                found.push(path);
            }
        }
    }
    let mut all = Vec::new();
    boards(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.ref/boards"), 8, &mut all);
    let (mut same, mut wrong) = (0, Vec::new());
    for path in &all {
        let Ok(pcb) = crate::pcb::Pcb::load(path) else { continue };
        for part in &pcb.parts {
            let pad = |names: &[&str]| {
                part.pins.iter().find(|pin| names.contains(&pin.function.as_str())).map(|pin| pin.number.clone())
            };
            let ends = [pad(&["A"]), pad(&["K", "C"])];
            match (&part.marks, ends) {
                (Some(marks), [Some(anode), Some(cathode)]) if *marks == [anode.clone(), cathode.clone()] => same += 1,
                (Some(_), [Some(_), Some(_)]) => wrong.push(format!("{} {}", path.display(), part.reference)),
                _ => {}
            }
        }
    }
    println!("{same} agree");
    assert!(wrong.is_empty(), "{wrong:?}");
    assert!(all.is_empty() || same > 100, "{same} agree");
}

/// Symbols that stand for no product, only for a sort of part. A board that uses one has it simulated, and where the names of its pins say what they
/// are, the pads are those.
#[test]
fn symbols_without_a_product_are_known() {
    // not simulated: what measures or makes voltages by itself, transformers, what is there for high voltages, and codes
    const NOT_YET: &[&str] = &[
        "Ammeter",
        "Voltmeter",
        "Ohmmeter",
        "Oscilloscope",
        "FrequencyCounter",
        "Galvanometer",
        "Battery",
        "Solar",
        "Thermocouple",
        "Transformer",
        "GDT",
        "SparkGap",
        "Memristor",
        "Circulator",
        "CircuitBreaker",
        "DelayLine",
        "HallGenerator",
        "Peltier",
        "Lamp",
        "Microphone",
        "DIAC",
        "D_Bridge",
        "D_Laser",
        "D_Photo",
        "D_SiPM",
        "D_Shockley",
        "D_Current-regulator",
        "D_Capacitance",
        "D_Radiation",
        "D_Temperature",
        "D_Tunnel",
        "D_Unitunnel",
        "D_TVS",
        "D_Zener",
        "Varistor",
        "Filter_EMI_C",
        "Filter_EMI_LCL",
        "Filter_EMI_LLL",
        "L_Pack",
        "NetTie_3",
        "NetTie_4",
        "Opamp",
        "Thermistor",
        "R_Potentiometer_Dual",
        "R_Shunt",
        "VoltageDivider",
        "C_Feedthrough",
        "C_Trim_Differential",
        "C_Polarized",
        "Heater",
        "LED_Pad",
        "LED_Series_Pad",
        "SW_Coded",
        "SW_DP",
        "SW_E3",
        "SW_MMI",
        "SW_MEC_5G",
        "SW_NKK",
        "SW_Push_DPDT",
        "SW_Push_Dual",
        "SW_Push_Lamp",
        "SW_Push_Open_Dual",
        "SW_Reed_SPDT",
        "SW_Rotary_2x6",
        "SW_Rotary_3x4",
        "SW_Rotary_4x3",
        "SW_SPST_L",
        "SW_Slide_DPDT",
        "Q_Dual_NMOS_PMOS",
        "Q_Dual_NPN_C2",
        "Q_Dual_PNP_C2",
        "Q_Dual_NPN_NPN_BRT",
        "Q_Dual_NPN_PNP_BRT",
        "Q_Dual_PNP_NPN_BRT",
        "Q_Dual_PNP_PNP_BRT",
        "Q_NPN_Darlington",
        "Q_PNP_Darlington",
        "Q_NPN_BRT",
        "Q_PNP_BRT",
        "Q_NPN_CurrentMirror",
        "Q_PNP_CurrentMirror",
        "Q_NIGBT",
        "Q_NJFET",
        "Q_PJFET",
        "Q_NUJT",
        "Q_PUJT",
        "Q_Photo",
        "Q_SCR",
        "Q_Triac",
    ];
    let (mut unknown, mut count) = (Vec::new(), 0);
    for symbol in symbols() {
        let (library, name) = symbol.symbol.split_once(':').unwrap();
        let is_sort =
            matches!(library, "Device" | "Switch" | "Jumper") || library.starts_with("Transistor_") && name.starts_with("Q_");
        // resistors are known by their value alone
        if !is_sort
            || name == "R"
            || name.starts_with("R_") && !name.contains("Potentiometer")
            || NOT_YET.iter().any(|open| name.starts_with(open))
        {
            continue;
        }
        let letters = symbol.fields.get("Reference").cloned().unwrap_or_default();
        let found = identify::identify(self::library(), &Component { reference: format!("{letters}1"), ..symbol.clone() });
        count += 1;
        if found.coverage.status == Status::Unmodelled {
            unknown.push(format!("{} ({})", symbol.symbol, found.coverage.why));
            continue;
        }
        // S, G and D of twins, whose symbols do not say which of the two they mean
        let Some(part) = found.part.filter(|_| name.contains("MOS_") || name.contains("NPN_") || name.contains("PNP_")) else {
            continue;
        };
        for (drawn, pin) in symbol.pins.iter().zip(&part.pins) {
            assert_eq!(drawn.function.get(..1), pin.name.get(..1), "{}, pad {}", symbol.symbol, pin.number);
        }
    }
    println!("{count} symbols");
    assert!(unknown.is_empty(), "{unknown:#?}");
}

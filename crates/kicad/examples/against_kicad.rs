//! Development tool: compares our netlists with those of `kicad-cli`, which is the only judge of what a net is called.
//!
//! `cargo run -p kicad --example against_kicad -- [-v] PROJECTS NETLISTS`
//!
//! PROJECTS is a folder of KiCad projects; NETLISTS holds, at the same relative path with `.net` added, what
//! `kicad-cli sch export netlist --format kicadsexpr` said about each schematic in it. Nothing of BoardSim needs this.
use kicad::{Component, Netlist};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn schematics(folder: &Path, found: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            schematics(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "kicad_sch") {
            found.push(path);
        }
    }
}

fn version(path: &Path) -> String {
    let text = std::fs::read(path).unwrap_or_default();
    let head = String::from_utf8_lossy(&text[..text.len().min(300)]).into_owned();
    let version = head.split_once("(version ").map_or("", |(_, rest)| rest.split(')').next().unwrap_or("")).trim().to_owned();
    let release = match version.parse().unwrap_or(0) {
        0..20211123 => "before 6",
        20211123 => "6",
        20211124..=20230121 => "7",
        20230122..=20231120 => "8",
        20231121..=20250114 => "9",
        _ => "10",
    };
    format!("KiCad {release:<8} {version}")
}

/// Without those for SPICE, which KiCad rewrites when it loads a file from before version 7. BoardSim has no use for them.
fn fields(part: &Component) -> String {
    let is_spice = |name: &str| ["Spice_", "Sim.", "SpiceMapping"].iter().any(|start| name.starts_with(start));
    let fields = part.fields.iter().map(|(name, text)| (name, text.trim()));
    let fields: Vec<_> = fields.filter(|(name, text)| !is_spice(name) && !text.is_empty()).collect();
    format!("{fields:?}")
}

/// References that do not say which part is meant: "R?", or one that several parts have. `KiCad` names their nets by numbers it
/// makes up or by the order in its memory, so nobody can know these.
fn vague(netlist: &Netlist) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let again = |part: &&Component| part.reference.ends_with('?') || !seen.insert(part.reference.clone());
    netlist.components.iter().filter(again).map(|part| part.reference.clone()).collect()
}

/// The netlist without what is vague.
fn clear(netlist: &Netlist, vague: &BTreeSet<String>) -> Netlist {
    let is_vague = |net: &str| {
        let own = net.split_once('(').map_or("", |(_, rest)| rest);
        vague
            .iter()
            .any(|part| own.strip_prefix(part.as_str()).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit())))
    };
    let mut clear = netlist.clone();
    clear.nets.retain(|net| !is_vague(net));
    clear.components.retain(|part| !vague.contains(&part.reference));
    for pin in clear.components.iter_mut().flat_map(|part| &mut part.pins) {
        if pin.net.as_deref().is_some_and(is_vague) {
            pin.net = Some("a net of a vague part".to_owned());
        }
    }
    clear
}

/// What differs, one line each.
fn differences(ours: &Netlist, theirs: &Netlist) -> Vec<String> {
    let mut lines = Vec::new();
    let nets = |netlist: &Netlist| netlist.nets.iter().cloned().collect::<BTreeSet<_>>();
    let (our_nets, their_nets) = (nets(ours), nets(theirs));
    lines.extend(their_nets.difference(&our_nets).map(|net| format!("net missing: {net}")));
    lines.extend(our_nets.difference(&their_nets).map(|net| format!("net too many: {net}")));
    let parts = |netlist: &Netlist| netlist.components.iter().map(|part| (part.reference.clone(), part.clone())).collect();
    let (ours, theirs): (BTreeMap<String, Component>, BTreeMap<String, Component>) = (parts(ours), parts(theirs));
    for (reference, part) in &theirs {
        let Some(own) = ours.get(reference) else {
            lines.push(format!("part missing: {reference}"));
            continue;
        };
        let mut check = |what: &str, own: &str, part: &str| {
            if own != part {
                lines.push(format!("{reference}: {what} is '{part}', not '{own}'"));
            }
        };
        check("value", &own.value, &part.value);
        check("footprint", &own.footprint, &part.footprint);
        check("description", own.description.trim(), part.description.trim());
        check("fitted", &own.fitted.to_string(), &part.fitted.to_string());
        // a symbol that was changed on its page has lost its library there; we keep it
        if !part.symbol.starts_with(':') {
            check("symbol", &own.symbol, &part.symbol);
        }
        check("fields", &fields(own), &fields(part));
        let pins = |part: &Component| {
            // where one drawn pin is several pads, KiCad fills in the pad number for a missing name
            let function = |pin: &kicad::Pin| if pin.function == pin.number { String::new() } else { pin.function.clone() };
            let pin = |pin: &kicad::Pin| (pin.number.clone(), format!("{} {} {:?}", function(pin), pin.kind, pin.net));
            part.pins.iter().map(pin).collect::<BTreeMap<_, _>>()
        };
        let (own, part) = (pins(own), pins(part));
        for number in own.keys().chain(part.keys()).collect::<BTreeSet<_>>() {
            let text = |pins: &BTreeMap<String, String>| pins.get(number).cloned().unwrap_or_else(|| "absent".to_owned());
            check(&format!("pad {number}"), &text(&own), &text(&part));
        }
    }
    lines.extend(ours.keys().filter(|reference| !theirs.contains_key(*reference)).map(|own| format!("part too many: {own}")));
    lines
}

fn main() {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    let verbose = arguments.iter().any(|argument| argument == "-v");
    arguments.retain(|argument| argument != "-v");
    let [projects, netlists] = &arguments[..] else {
        eprintln!("usage: against_kicad [-v] PROJECTS NETLISTS");
        std::process::exit(2);
    };
    let mut files = Vec::new();
    schematics(Path::new(projects), &mut files);
    let mut table: BTreeMap<String, [usize; 4]> = BTreeMap::new();
    for file in files {
        let name = file.strip_prefix(projects).unwrap_or(&file).display().to_string();
        let reference = Path::new(netlists).join(format!("{name}.net"));
        let row = table.entry(version(&file)).or_default();
        let started = Instant::now();
        let ours = Netlist::load(&file);
        let time = started.elapsed();
        let theirs = Netlist::load(&reference);
        match (ours, theirs) {
            (Ok(ours), Ok(theirs)) => {
                let vague = vague(&theirs);
                let lines = differences(&clear(&ours, &vague), &clear(&theirs, &vague));
                row[if lines.is_empty() { usize::from(!vague.is_empty()) } else { 2 }] += 1;
                if !lines.is_empty() {
                    println!("{name}: {} differences", lines.len());
                    lines.iter().take(if verbose { 60 } else { 4 }).for_each(|line| println!("    {line}"));
                } else if verbose {
                    println!("{name}: same, {} parts, {} nets, {time:.1?}", ours.components.len(), ours.nets.len());
                }
            }
            (Err(why), Ok(_)) => {
                row[2] += 1;
                println!("{name}: only KiCad can read it: {why:#}");
            }
            (own, Err(_)) => {
                row[3] += 1;
                if verbose {
                    println!(
                        "{name}: no netlist from KiCad; ours: {}",
                        own.map_or_else(|why| format!("{why:#}"), |_| "read".to_owned())
                    );
                }
            }
        }
    }
    let print = |name: &str, [same, vague, different, without]: [&str; 4]| {
        println!("{name:<28} {same:>6} {vague:>12} {different:>10} {without:>13}");
    };
    print("format", ["same", "same, vague", "different", "no reference"]);
    let mut total = [0; 4];
    for (version, row) in &table {
        let texts = row.map(|count| count.to_string());
        print(version, [&texts[0], &texts[1], &texts[2], &texts[3]]);
        total.iter_mut().zip(row).for_each(|(sum, count)| *sum += count);
    }
    let texts = total.map(|count| count.to_string());
    print("all", [&texts[0], &texts[1], &texts[2], &texts[3]]);
}

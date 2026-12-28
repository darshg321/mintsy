//! Reads schematics of `KiCad` 7 and later (`.kicad_sch`, with their sheets and `.kicad_pro`) and works out the netlist.
//!
//! `page` reads a file, `design` puts the pages into their hierarchy, `islands` finds what touches on a sheet, and `names` joins
//! that across sheets and buses and names it. The names have to be `KiCad`'s, because people know their nets by them.
//! What the rules are was learned from its documentation, its source and its own netlists (`tests/against_kicad.rs`).
mod arrow;
mod bus;
pub mod design;
mod islands;
mod names;
pub mod page;
pub mod project;
mod text;

pub use islands::Places;
pub use text::{expand, pads, unescape};

use crate::netlist::{Component, Netlist, Pin, function_name, natural_key};
use anyhow::Result;
use design::Design;
use islands::Island;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// All sheets, and what is connected on them.
pub struct Connected {
    pub design: Design,
    /// Of all sheets, one sheet after the other.
    pub islands: Vec<Island>,
    /// Of each island. One with nothing on it that gives a name has none.
    pub names: Vec<Option<String>>,
    /// For every sheet its first island, and what belongs to which, counted from there.
    pub places: Vec<(usize, Places)>,
    /// The sheet that a box stands for: by the sheet it is drawn on, and its number there.
    pub below: HashMap<(usize, usize), usize>,
}

impl Connected {
    pub fn load(schematic: &Path, variant: Option<&str>) -> Result<Self> {
        let design = Design::load(schematic, variant)?;
        let sheets = 0..design.sheets.len();
        let below = sheets.clone().filter_map(|index| Some((design.box_of(index)?, index))).collect();
        let (mut islands, mut places) = (Vec::new(), Vec::new());
        for sheet in sheets {
            let (own, on) = islands::of_sheet(&design, sheet, &below);
            places.push((islands.len(), on));
            islands.extend(own);
        }
        let names = names::of(&design, &islands);
        Ok(Self { design, islands, names, places, below })
    }
}

/// The netlist of a schematic, as drawn or in one of its design variants.
pub fn read(schematic: &Path, variant: Option<&str>) -> Result<Netlist> {
    let Connected { design, islands, names, .. } = Connected::load(schematic, variant)?;
    let mut parts = Parts::of(&design);

    let mut nets: BTreeMap<&str, Vec<(usize, Pin)>> = BTreeMap::new();
    for (island, name) in islands.iter().zip(&names) {
        let Some(name) = name else { continue };
        for pin in &island.pins {
            let Some(part) = parts.places.get(&(island.sheet, pin.symbol)) else { continue };
            let (placed, library) = design.symbol(island.sheet, pin.symbol);
            let Some(own) = library.map(|library| &library.pins[pin.pin]) else { continue };
            let (function, kind) = own.function(placed);
            let pads = text::pads(&own.number).into_iter();
            let (function, kind, unit) = (function_name(function), kind.to_owned(), own.unit);
            let pins = pads.map(|number| Pin { number, function: function.clone(), kind: kind.clone(), net: None, unit });
            nets.entry(name).or_default().extend(pins.map(|pin| (*part, pin)));
        }
    }
    let mut nets: Vec<_> = nets.into_iter().map(|(name, pins)| (name.to_owned(), pins)).collect();
    nets.sort_by(|(a, _), (b, _)| text::compare(a, b, false));
    parts.notes.splice(..0, design.notes.iter().cloned());
    Ok(Netlist { notes: parts.notes, ..Netlist::assemble(parts.components, nets) })
}

/// The first page of a project whose schematic has another name than the project.
pub fn first_page(project: &Path) -> Result<Option<PathBuf>> {
    let folder = project.parent().unwrap_or(Path::new("."));
    let pages = project::Project::of(project)?.tops.into_iter().map(|top| folder.join(top.file));
    Ok(pages.into_iter().find(|page| host::fs::is_file(page)))
}

/// The symbols that are parts.
#[derive(Default)]
struct Parts {
    components: Vec<Component>,
    /// Component of a symbol, by sheet and symbol. The units of a part are one component.
    places: HashMap<(usize, usize), usize>,
    notes: Vec<String>,
}

impl Parts {
    fn of(design: &Design) -> Self {
        let mut units: BTreeMap<&str, Vec<(usize, usize)>> = BTreeMap::new();
        for (sheet, place) in design.sheets.iter().enumerate() {
            for (symbol, (reference, _)) in place.symbols.iter().enumerate() {
                units.entry(reference).or_default().push((sheet, symbol));
            }
        }
        let mut parts = Self::default();
        let mut units: Vec<_> = units.into_iter().filter(|(reference, _)| !reference.starts_with('#')).collect();
        units.sort_by_cached_key(|(reference, _)| natural_key(reference));
        for (reference, places) in units {
            parts.add(design, reference, &places);
        }
        parts
    }

    fn add(&mut self, design: &Design, reference: &str, places: &[(usize, usize)]) {
        let mut on_board = Vec::new();
        for (sheet, symbol) in places.iter().copied() {
            let (placed, library) = design.symbol(sheet, symbol);
            match library {
                None => {
                    self.notes.push(format!("{reference} is left out: its symbol {} is not in the schematic file", placed.id));
                }
                Some(library) if library.power.is_some() || design.attributes(sheet, symbol).off_board => {}
                Some(library) => on_board.push((sheet, symbol, library.units)),
            }
        }
        // the unit that speaks for the part: on the first sheet, the one drawn first
        let first = |(sheet, symbol, _): &&(usize, usize, u32)| (*sheet, design.symbol(*sheet, *symbol).0.uuid.clone());
        let Some((sheet, symbol, units)) = on_board.iter().min_by_key(first).copied() else { return };
        if units == 1 && on_board.len() > 1 && !reference.ends_with('?') {
            self.notes.push(format!("{} symbols are called {reference}; they are taken for one part", on_board.len()));
        }
        let (placed, library) = design.symbol(sheet, symbol);
        let mut fields = texts(design, (sheet, symbol), places, units);
        let take = |name: &str| fields.get(name).cloned().unwrap_or_default();
        let (value, footprint, own_description) = (take("Value"), take("Footprint"), take("Description"));
        fields.remove("Value");
        fields.retain(|_, text| !text.is_empty());
        let of_library = library.map(|library| design.shown(design::Scope::Symbol(sheet, symbol), &library.description));
        for (sheet, symbol, _) in &on_board {
            self.places.insert((*sheet, *symbol), self.components.len());
        }
        self.components.push(Component {
            reference: reference.to_owned(),
            value: if value == "~" { String::new() } else { value },
            footprint,
            symbol: placed.id.clone(),
            description: if own_description.is_empty() { of_library.unwrap_or_default() } else { own_description },
            fields,
            fitted: !design.attributes(sheet, symbol).dnp,
            arrow: library.and_then(|library| library.arrow.clone()),
            ..Component::default()
        });
    }
}

/// The fields of a part. Each unit has its own; the first unit that says something counts.
fn texts(design: &Design, main: (usize, usize), places: &[(usize, usize)], units: u32) -> BTreeMap<String, String> {
    let unit_of = |(sheet, symbol): (usize, usize)| design.sheets[sheet].symbols[symbol].1;
    let mut lowest = unit_of(main);
    let mut texts: BTreeMap<String, String> = BTreeMap::new();
    let same_part = places.iter().copied().filter(|place| *place == main || units > 1);
    for (sheet, symbol) in same_part {
        let unit = unit_of((sheet, symbol));
        for (name, _) in &design.symbol(sheet, symbol).0.fields.0 {
            if name == "Reference" {
                continue;
            }
            let text = text::unescape(&design.field(sheet, symbol, name)).trim().to_owned();
            let name = text::unescape(name);
            let known = texts.get(&name).is_some_and(|known| !known.is_empty());
            if !known || (unit < lowest && !text.is_empty()) {
                texts.insert(name, text);
            }
        }
        lowest = lowest.min(unit);
    }
    texts
}

#[cfg(test)]
mod tests;

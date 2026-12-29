//! Looks for mistakes in an entry. A typo in a role name would silently leave a chip pin dead, so be strict.
use crate::entry::{Capacitor, Cell, Cite, Entry, Match, Package, Trust};
use crate::logic::{self, Row};
use crate::models::{self, Model};
use std::collections::BTreeMap;
use std::fmt::Write;
use toml::de::{DeTable, DeValue};
use toml::{Table, Value};

/// Stands in an entry where somebody still has to write something. `parts new` leaves it there.
pub(crate) const OPEN: &str = "?";

#[derive(Debug, Clone, PartialEq)]
enum Step {
    Key(String),
    Index(usize),
}

pub(crate) struct Problem {
    path: Vec<Step>,
    pub message: String,
}

macro_rules! at {
    ($($step:expr),*) => { vec![$(Step::from($step)),*] };
}

impl From<&str> for Step {
    fn from(key: &str) -> Self {
        Self::Key(key.to_owned())
    }
}
impl From<&String> for Step {
    fn from(key: &String) -> Self {
        Self::Key(key.clone())
    }
}
impl From<usize> for Step {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

impl Problem {
    /// "match[0].package[1].pads.3"
    pub fn field(&self) -> String {
        let mut text = String::new();
        for step in &self.path {
            let _ = match step {
                Step::Key(key) if text.is_empty() => write!(text, "{key}"),
                Step::Key(key) => write!(text, ".{key}"),
                Step::Index(index) => write!(text, "[{index}]"),
            };
        }
        text
    }

    /// The line of the field, or of the closest thing around it that is there.
    pub fn line_in(&self, text: &str) -> usize {
        let mut offset = 0;
        if let Ok(root) = DeTable::parse(text) {
            let mut here = DeValue::Table(root.into_inner());
            for step in &self.path {
                let next = match (here, step) {
                    (DeValue::Table(table), Step::Key(key)) => {
                        table.into_iter().find(|(name, _)| name.get_ref() == key).map(|(name, value)| (name.span().start, value))
                    }
                    (DeValue::Array(array), Step::Index(index)) => {
                        array.into_iter().nth(*index).map(|value| (value.span().start, value))
                    }
                    _ => None,
                };
                let Some((start, value)) = next else { break };
                offset = start;
                here = value.into_inner();
            }
        }
        1 + text.as_bytes().iter().take(offset).filter(|byte| **byte == b'\n').count()
    }
}

/// Every mistake that can be seen, the most basic ones first. `text` is that of the file.
pub(crate) fn problems(entry: &Entry, text: &str) -> Vec<Problem> {
    let mut found = Vec::new();
    if text.contains("\"?\"")
        && let Ok(table) = text.parse::<Table>()
    {
        table.iter().for_each(|(key, value)| open_places(value, &[Step::from(key)], &mut found));
    }
    let open = found.len();
    let mut note = |checked: Checked| {
        // what is not written yet is one problem, not two
        found.extend(checked.err().filter(|problem| !found[..open].iter().any(|open| open.path == problem.path)));
    };
    check(entry, &mut note);
    found
}

/// Where something is still to be filled in. Without page and quote an entry works, so `verify` asks for them.
fn open_places(value: &Value, path: &[Step], found: &mut Vec<Problem>) {
    match value {
        Value::String(text) if text == OPEN => {
            found.push(Problem { path: path.to_vec(), message: "is still to be filled in".to_owned() });
        }
        // a figure without a value is one open place, whatever else it lacks
        Value::Table(table) if table.get("value").is_some_and(|value| value.as_str() == Some(OPEN)) => {
            found.push(Problem { path: path.to_vec(), message: "is still to be filled in".to_owned() });
        }
        Value::Table(table) => {
            for (key, value) in table.iter().filter(|(key, _)| !["quote", "page", "derived"].contains(&key.as_str())) {
                open_places(value, &step(path, at![key]), found);
            }
        }
        Value::Array(list) => list.iter().enumerate().for_each(|(at, value)| open_places(value, &step(path, at![at]), found)),
        _ => {}
    }
}

type Checked = Result<(), Problem>;

fn fail(path: Vec<Step>, message: impl Into<String>) -> Checked {
    Err(Problem { path, message: message.into() })
}

fn check(entry: &Entry, note: &mut dyn FnMut(Checked)) {
    note(names(entry));
    datasheets(entry, note);
    for (name, figure) in &entry.rules {
        note(sourced(entry, &figure.cite(), at!["rules", name], "value"));
    }
    for (index, package) in entry.package.iter().enumerate() {
        note(known_document(entry, &package.cite(), at!["package", index, "datasheet"]));
    }
    for (index, cell) in entry.cell.iter().enumerate() {
        note(known_document(entry, &cell.cite(), at!["cell", index, "datasheet"]));
    }
    capacitors(entry, None, &entry.capacitor, at!["capacitor"], note);
    if !entry.family.is_empty() {
        return note(family(entry));
    }
    note(inside(entry));
    // Opening the library must not load every model there is. Entries are held against models that are at hand; `Library::rule`,
    // `parts check` and the tests load the others first.
    let external = models::known(&entry.model).is_some_and(|model| model.external);
    let unknown = models::known(&entry.model).is_none() && loader::promised(&entry.model);
    if entry.matches.is_empty() && !external && !unknown {
        note(fail(at!["match"], "is missing: nothing says how to recognise the part"));
    }
    if external {
        note(needs(entry, None, at!["model"]));
    }
    for (index, own) in entry.matches.iter().enumerate() {
        for (name, figure) in &own.rules {
            note(sourced(entry, &figure.cite(), at!["match", index, "rules", name], ""));
        }
        capacitors(entry, Some(own), &own.capacitor, at!["match", index, "capacitor"], note);
        note(one_match(entry, own, index));
    }
}

/// A figure says where it is from. `field`: what to point at.
fn sourced(entry: &Entry, cite: &Cite, path: Vec<Step>, field: &str) -> Checked {
    // somebody may try a part of his own first and look up later where each figure stands: until then it is only assumed
    let is_a_try = entry.user && entry.status == Trust::Assumed;
    if cite.source.is_empty() && !entry.generic && !is_a_try {
        let path = if field.is_empty() { path } else { step(&path, at![field]) };
        return fail(path, "needs a source: the table or page of the datasheet it comes from");
    }
    known_document(entry, cite, step(&path, at!["datasheet"]))
}
fn known_document(entry: &Entry, cite: &Cite, path: Vec<Step>) -> Checked {
    if cite.datasheet.is_empty() || entry.datasheet.iter().any(|sheet| sheet.title == cite.datasheet) {
        return Ok(());
    }
    let titles: Vec<&str> = entry.datasheet.iter().map(|sheet| sheet.title.as_str()).collect();
    fail(path, format!("is no title of a [[datasheet]] here. There are: {}", titles.join(", ")))
}

fn names(entry: &Entry) -> Checked {
    let is_id = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if entry.id.is_empty() || !entry.id.chars().all(is_id) {
        return fail(at!["name"], "the file name may only have lower-case letters, digits and dashes");
    }
    if entry.name.trim().is_empty() {
        return fail(at!["name"], "is empty");
    }
    Ok(())
}

fn datasheets(entry: &Entry, note: &mut dyn FnMut(Checked)) {
    if entry.generic {
        if entry.status != Trust::Assumed {
            note(fail(at!["status"], "must be \"assumed\" for a generic entry: it stands for parts nobody has looked at"));
        }
        return;
    }
    if entry.datasheet.is_empty() && entry.status != Trust::Assumed {
        note(fail(at!["datasheet"], "is missing. Without one the status can only be \"assumed\""));
    }
    for (index, sheet) in entry.datasheet.iter().enumerate() {
        if sheet.title.trim().is_empty() {
            note(fail(at!["datasheet", index, "title"], "is empty"));
        }
        if !sheet.url.starts_with("http") {
            note(fail(at!["datasheet", index, "url"], "is no web address"));
        }
        if !sheet.sha256.is_empty() && (sheet.sha256.len() != 64 || !sheet.sha256.bytes().all(|b| b.is_ascii_hexdigit())) {
            note(fail(at!["datasheet", index, "sha256"], "is not 64 hexadecimal digits"));
        }
        let is_day = |day: &str| {
            let words: Vec<&str> = day.split('-').collect();
            words.iter().map(|word| word.len()).eq([4, 2, 2]) && words.concat().bytes().all(|byte| byte.is_ascii_digit())
        };
        if !sheet.gone.is_empty() && !is_day(&sheet.gone) {
            note(fail(at!["datasheet", index, "gone"], "is not a day like 2026-12-28"));
        }
        let is_name = |file: &str| file.ends_with(".pdf") && !file.starts_with('.') && !file.contains(['/', '\\']);
        if !sheet.file.is_empty() && !is_name(&sheet.file) {
            note(fail(at!["datasheet", index, "file"], "is not the name of a PDF file in library/datasheets/"));
        }
    }
}

fn family(entry: &Entry) -> Checked {
    if !logic::FAMILIES.contains(&entry.family.as_str()) {
        return fail(at!["family"], format!("unknown. There are: {}", logic::FAMILIES.join(", ")));
    }
    match models::FAMILY_FIGURES.iter().find(|name| !entry.rules.contains_key(**name)) {
        Some(name) => fail(at!["rules"], format!("the figure {name} is missing")),
        None => Ok(()),
    }
}

/// Capacitors at pins that there are, of a size that there is.
fn capacitors(entry: &Entry, own: Option<&Match>, list: &[Capacitor], path: Vec<Step>, note: &mut dyn FnMut(Checked)) {
    use board::needs::BEHIND_COIL;
    let name = own.map(|own| &own.model).filter(|model| !model.is_empty()).unwrap_or(&entry.model);
    let model = models::known(name);
    let packages =
        || entry.package.iter().chain(own.into_iter().flat_map(|own| &own.package)).flat_map(|package| package.pads.values());
    let is_pin = |role: &str| {
        // of a model that is not loaded yet nobody knows the pins
        model.is_none_or(|model| model.roles.contains(&role) || (role == BEHIND_COIL && model.roles.contains(&"SW")))
            || entry.pads.values().chain(packages()).any(|own| own == role)
    };
    for (index, one) in list.iter().enumerate() {
        let path = step(&path, at![index]);
        note(sourced(entry, &one.cite(), path.clone(), "at"));
        for (field, role) in [("at", &one.at), ("to", &one.to)].into_iter().filter(|(_, role)| !role.is_empty()) {
            if !is_pin(role) {
                note(fail(step(&path, at![field]), format!("model {name} has no pin {role}")));
            }
        }
        // 1 F is a million of these
        if !(0.0..1e6).contains(&one.uf)
            || one.left_uf.is_some_and(|left| left > one.uf)
            || one.uf_max.is_some_and(|most| most < one.uf)
        {
            note(fail(step(&path, at!["uf"]), "is no capacitance in microfarads that fits the others"));
        }
    }
}

/// Every figure the model cannot do without, from the entry, the match or the part number.
fn needs(entry: &Entry, own: Option<&Match>, path: Vec<Step>) -> Checked {
    let name = own.map(|own| &own.model).filter(|model| !model.is_empty()).unwrap_or(&entry.model);
    let Some(model) = models::known(name) else {
        if loader::promised(name) {
            return Ok(());
        }
        let known: Vec<&str> = models::all().map(|model| model.name).collect();
        let message = if name.is_empty() { "no model is named".to_owned() } else { format!("there is no model {name}") };
        return fail(path, format!("{message}. There are: {}", known.join(", ")));
    };
    let has = |params: &serde_json::Map<String, serde_json::Value>, figure: &str| params.contains_key(figure);
    let captured = |figure: &str| {
        let patterns = [format!("{{{figure}}}"), format!("{{{figure}<")];
        let has = |id: &String| patterns.iter().any(|pattern| id.contains(pattern));
        own.is_some_and(|own| own.when.iter().all(|c| !c.id.is_empty() && c.id.iter().all(has)))
    };
    let known = |figure: &&&str| {
        has(&entry.defaults(), figure)
            || own.is_some_and(|own| {
                has(&own.params, figure) || own.rules.contains_key(**figure) || (**figure == "cells" && !own.cell.is_empty())
            })
            || captured(figure)
    };
    match model.needs.iter().find(|figure| !known(figure)) {
        Some(figure) => fail(path, format!("model {name} needs the figure {figure}: add it to [rules]")),
        None => Ok(()),
    }
}

fn one_match(entry: &Entry, own: &Match, index: usize) -> Checked {
    for (number, condition) in own.when.iter().enumerate() {
        let nothing = condition.id.is_empty()
            && condition.logic.is_empty()
            && condition.symbol.is_empty()
            && condition.refs.is_empty()
            && condition.named.is_empty()
            && condition.bridged.is_empty()
            // many parts share a package, but those that catch what is left may go by it: a header without a name
            && (condition.footprint.is_empty() || !entry.generic)
            && condition.description.is_empty();
        if nothing {
            return fail(at!["match", index, "when", number], "would match every part");
        }
    }
    if own.when.is_empty() {
        return fail(at!["match", index, "when"], "is empty, so it never matches");
    }
    let path = if own.model.is_empty() { at!["model"] } else { at!["match", index, "model"] };
    needs(entry, Some(own), path)?;
    let rule = entry.resolve(own);
    let Some(model) = models::known(&rule.model) else { return Ok(()) }; // see `needs`

    let outer = || at!["match", index];
    let place = |field: &str, own_has_it: bool| {
        let mut path = if own_has_it { outer() } else { Vec::new() };
        path.push(field.into());
        path
    };
    roles(
        model,
        rule.gpio,
        &rule.functions.keys().map(|role| (role, role)).collect(),
        &place("functions", !own.functions.is_empty()),
    )?;
    roles(model, rule.gpio, &rule.pads.iter().collect(), &place("pads", !own.pads.is_empty()))?;
    packages(model, rule.gpio, &rule.package, &place("package", !own.package.is_empty()))?;
    let cells = if own.cell.is_empty() { &entry.cell } else { &own.cell };
    cells.iter().enumerate().try_for_each(|(number, cell)| one_cell(cell, number, &place("cell", !own.cell.is_empty()), model))
}

/// The parts of a module: each once, wired, and no wire that leads nowhere.
fn inside(entry: &Entry) -> Checked {
    let is_module = entry.model == "Module";
    if is_module == entry.inside.is_empty() {
        let message = if is_module { "is missing: a Module consists of parts" } else { "is only for the model Module" };
        return fail(at!["inside"], message);
    }
    let packages = entry.package.iter().chain(entry.matches.iter().flat_map(|own| &own.package));
    let functions = entry.functions.keys().chain(entry.matches.iter().flat_map(|own| own.functions.keys()));
    let named = entry.pads.values().chain(entry.matches.iter().flat_map(|own| own.pads.values()));
    let pads: Vec<&String> = packages.flat_map(|package| package.pads.values()).chain(functions).chain(named).collect();
    for (index, part) in entry.inside.iter().enumerate() {
        if part.reference.is_empty() || part.reference.contains(['/', '.', ' ']) {
            return fail(at!["inside", index, "ref"], "must be a plain name, like U1");
        }
        if entry.inside[..index].iter().any(|other| other.reference == part.reference) {
            return fail(at!["inside", index, "ref"], format!("{} is there twice", part.reference));
        }
        for (pin, net) in part.wires.iter().filter(|(_, net)| !net.is_empty()) {
            let ends = entry.inside.iter().flat_map(|other| other.wires.values()).filter(|other| *other == net).count();
            if ends < 2 && !pads.contains(&net) {
                let message = format!("{net} is neither a pad of the module nor on another part");
                return fail(at!["inside", index, "wires", pin], message);
            }
        }
    }
    Ok(())
}

fn step(path: &[Step], more: Vec<Step>) -> Vec<Step> {
    path.iter().cloned().chain(more).collect()
}

/// `named`: where it is written -> the role.
fn roles(model: &Model, gpio: bool, named: &BTreeMap<&String, &String>, path: &[Step]) -> Checked {
    if model.name == "Module" {
        return Ok(()); // the pads of a module are called what its maker calls them
    }
    for (key, role) in named {
        let known = model.roles.contains(&role.as_str()) || (gpio && models::gpio_name(role).is_some());
        if !known {
            let known = if model.roles.len() > 40 { String::new() } else { format!(". It has: {}", model.roles.join(", ")) };
            return fail(step(path, at![*key]), format!("model {} has no pin {role}{known}", model.name));
        }
    }
    Ok(())
}

fn packages(model: &Model, gpio: bool, packages: &[Package], path: &[Step]) -> Checked {
    for (number, package) in packages.iter().enumerate() {
        roles(model, gpio, &package.pads.iter().collect(), &step(path, at![number, "pads"]))?;
    }
    Ok(())
}

fn one_cell(cell: &Cell, number: usize, path: &[Step], model: &Model) -> Checked {
    let mut rows = Vec::new();
    for (index, text) in cell.rows.iter().enumerate() {
        match Row::parse(text, cell.inputs.len(), cell.outputs.len()) {
            Ok(row) => rows.push(row),
            Err(why) => return fail(step(path, at![number, "rows", index]), why),
        }
    }
    if let Err(why) = logic::check(&rows, cell.inputs.len()) {
        return fail(step(path, at![number, "rows"]), why);
    }
    // the letters are filled in later; check the first copy
    let first = |letters: &str| letters.chars().next().map_or_else(String::new, |c| c.to_string());
    for (field, names) in [("in", &cell.inputs), ("out", &cell.outputs)] {
        for (index, name) in names.iter().enumerate().filter(|(_, name)| !name.starts_with('.')) {
            let role = name.replace('#', &first(&cell.units)).replace('*', &first(&cell.bits));
            if !model.roles.contains(&role.as_str()) {
                return fail(step(path, at![number, field, index]), format!("model {} has no pin {role}", model.name));
            }
        }
    }
    Ok(())
}

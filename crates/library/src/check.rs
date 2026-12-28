//! Looks for mistakes in an entry. A typo in a role name would silently leave a chip pin dead, so be strict.
use crate::entry::{Cell, Entry, Match, Package, Trust};
use crate::logic::{self, Row};
use crate::models::{self, Model};
use std::collections::BTreeMap;
use std::fmt::Write;
use toml::de::{DeTable, DeValue};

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

/// The first mistake, `None` when there is none.
pub(crate) fn problem(entry: &Entry) -> Option<Problem> {
    check(entry).err()
}

type Checked = Result<(), Problem>;

fn fail(path: Vec<Step>, message: impl Into<String>) -> Checked {
    Err(Problem { path, message: message.into() })
}

fn check(entry: &Entry) -> Checked {
    let is_id = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if entry.id.is_empty() || !entry.id.chars().all(is_id) {
        return fail(at!["name"], "the file name may only have lower-case letters, digits and dashes");
    }
    if entry.name.trim().is_empty() {
        return fail(at!["name"], "is empty");
    }
    datasheets(entry)?;
    for (name, figure) in &entry.rules {
        if figure.source.is_empty() && !entry.generic {
            return fail(at!["rules", name, "value"], "needs a source: the table or page of the datasheet it comes from");
        }
    }
    if !entry.family.is_empty() {
        return family(entry);
    }
    // Opening the library must not load every model there is. Entries are held against models that are at hand; `parts check`
    // and the tests load the others first.
    let external = models::known(&entry.model).is_some_and(|model| model.external);
    let unknown = models::known(&entry.model).is_none() && loader::promised(&entry.model);
    if entry.matches.is_empty() && !external && !unknown {
        return fail(at!["match"], "is missing: nothing says how to recognise the part");
    }
    if external {
        needs(entry, None, at!["model"])?;
    }
    entry.matches.iter().enumerate().try_for_each(|(index, own)| one_match(entry, own, index))
}

fn datasheets(entry: &Entry) -> Checked {
    if entry.generic {
        return match entry.status {
            Trust::Assumed => Ok(()),
            _ => fail(at!["status"], "must be \"assumed\" for a generic entry: it stands for parts nobody has looked at"),
        };
    }
    if entry.datasheet.is_empty() && entry.status != Trust::Assumed {
        return fail(at!["datasheet"], "is missing. Without one the status can only be \"assumed\"");
    }
    for (index, sheet) in entry.datasheet.iter().enumerate() {
        if sheet.title.trim().is_empty() {
            return fail(at!["datasheet", index, "title"], "is empty");
        }
        if !sheet.url.starts_with("http") {
            return fail(at!["datasheet", index, "url"], "is no web address");
        }
        if !sheet.sha256.is_empty() && (sheet.sha256.len() != 64 || !sheet.sha256.bytes().all(|b| b.is_ascii_hexdigit())) {
            return fail(at!["datasheet", index, "sha256"], "is not 64 hexadecimal digits");
        }
    }
    Ok(())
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
        let pattern = format!("{{{figure}}}");
        own.is_some_and(|own| own.when.iter().all(|c| !c.id.is_empty() && c.id.iter().all(|id| id.contains(&pattern))))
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
            && condition.description.is_empty();
        if nothing {
            return fail(at!["match", index, "when", number], "would match every part");
        }
    }
    if own.when.is_empty() {
        return fail(at!["match", index, "when"], "is empty, so it never matches");
    }
    for (name, figure) in &own.rules {
        if figure.source.is_empty() && !entry.generic {
            return fail(at!["match", index, "rules", name], "needs a source: the table or page of the datasheet it comes from");
        }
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

fn step(path: &[Step], more: Vec<Step>) -> Vec<Step> {
    let copy = path.iter().map(|step| match step {
        Step::Key(key) => Step::Key(key.clone()),
        Step::Index(index) => Step::Index(*index),
    });
    copy.chain(more).collect()
}

/// `named`: where it is written -> the role.
fn roles(model: &Model, gpio: bool, named: &BTreeMap<&String, &String>, path: &[Step]) -> Checked {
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

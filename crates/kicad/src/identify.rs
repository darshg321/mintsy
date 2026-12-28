//! Decides which simulation model a component is, and says so honestly in the coverage report.
use crate::finding;
use crate::netlist::Component;
use crate::pairs;
use crate::values::{self, Unit};
use board::{Finding, Gives, PartSpec, PinSpec, Severity};
use library::pattern::{self, Captures};
use library::{Condition, Kind, Library, Rule, ValueOf, Way, logic, models};
use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// Simulated from its value or datasheet.
    Modelled,
    /// Simulated, but with a guess named in `why`.
    Assumed,
    /// Its pins float: it does nothing in the simulation.
    Unmodelled,
    /// Nothing electrical to simulate.
    Mechanical,
    /// Marked "do not populate", or removed by the harness.
    NotFitted,
}

/// One line of the coverage report.
#[derive(Debug, Clone, Serialize)]
pub struct Coverage {
    #[serde(rename = "ref")]
    pub reference: String,
    pub value: String,
    pub model: String,
    pub status: Status,
    pub kind: Kind,
    /// Which rule or value led to this, and what is missing.
    pub why: String,
    /// Id of the library entry, empty when the library has none for this part.
    pub entry: String,
}

#[derive(Debug)]
pub struct Identified {
    /// `None` when there is nothing to put in the simulation.
    pub part: Option<PartSpec>,
    /// Params read from the value string or part number.
    pub from_value: Vec<String>,
    pub coverage: Coverage,
    pub findings: Vec<Finding>,
    /// The model that the library names for it, if that cannot be used.
    pub useless: Option<String>,
}

pub fn identify(library: &Library, component: &Component) -> Identified {
    let not_fitted = !component.fitted || is_dnp(&component.value) || has_dnp_field(component);
    if not_fitted {
        return without_part(component, Status::NotFitted, Kind::Chip, "marked do not populate");
    }
    let mut near_miss = None;
    let fit = |way: &Way| library.when(way).iter().find_map(|condition| fits(condition, component));
    let mut ways: Vec<&Way> = library.ways(ids(component)).collect();
    // Many draw a part with the symbol of a relative: an LMV321 with that of an LMV331. What the value says comes first.
    let by_value = |way: &&Way| !library.head_of(way).generic && fit(way).is_some_and(|(_, text)| text == 0);
    let first = ways.iter().position(|way| fit(way).is_some());
    if let Some(first) = first.filter(|first| fit(ways[*first]).is_some_and(|(_, text)| text > 0))
        && let Some(better) = ways.iter().position(by_value)
        // a value that is only the short name of the same part does not hide what the order number says about it
        && library.head_of(ways[better]).id != library.head_of(ways[first]).id
    {
        ways[first..=better].rotate_right(1);
    }
    for way in ways {
        let Some((captures, _)) = fit(way) else { continue };
        let entry = &library.head_of(way).id;
        let rule = match library.rule(way) {
            Ok(rule) => rule,
            Err(problem) => return useless(component, entry, &format!("its entry in the library has a mistake. {problem}")),
        };
        if component.pins.is_empty() {
            let kind = rule.kind;
            return without_part(component, Status::Mechanical, kind, "has no pads");
        }
        if let Err(why) = models::need(&rule.model) {
            return Identified { useless: Some(rule.model.clone()), ..useless(component, entry, &why) };
        }
        match apply(library, rule, &captures, component) {
            // a rule for whatever else looks like this must not hide why the right one does not fit
            Ok(identified) if near_miss.is_some() && identified.coverage.status == Status::Unmodelled => break,
            Ok(mut identified) => {
                identified.coverage.entry.clone_from(entry);
                return identified;
            }
            Err(why) => near_miss = near_miss.or(Some(why)),
        }
    }
    if component.pins.is_empty() {
        return without_part(component, Status::Mechanical, Kind::Mechanical, "has no pads");
    }
    let what = if component.value.is_empty() { &component.symbol } else { &component.value };
    let why = near_miss.unwrap_or_else(|| format!("no model for {what} ({})", component.symbol));
    unmodelled(component, why)
}

pub fn is_dnp(value: &str) -> bool {
    value
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| ["DNP", "DNF", "DNI", "DNM", "NOFIT"].iter().any(|mark| word.eq_ignore_ascii_case(mark)))
}

/// Many projects mark such parts with a field of their own instead of the attribute that `KiCad` has since version 7.
fn has_dnp_field(component: &Component) -> bool {
    let says_so = |text: &str| ["yes", "y", "true", "1", "x", "dnp"].iter().any(|yes| text.trim().eq_ignore_ascii_case(yes));
    component.fields.iter().any(|(name, text)| is_dnp(name) && says_so(text))
}

fn without_part(component: &Component, status: Status, kind: Kind, why: &str) -> Identified {
    let coverage = Coverage {
        reference: component.reference.clone(),
        value: component.value.clone(),
        model: String::new(),
        status,
        kind,
        why: why.to_owned(),
        entry: String::new(),
    };
    Identified { part: None, from_value: Vec::new(), coverage, findings: Vec::new(), useless: None }
}

/// The library knows the part, but its entry or model cannot be used.
fn useless(component: &Component, entry: &str, why: &str) -> Identified {
    let mut identified = unmodelled(component, why.to_owned());
    let name = &component.reference;
    let story = format!("{name} ({}) does nothing here: {why}", component.value);
    identified.findings.push(finding(Severity::Error, board::Kind::Library, &[name], &[], story));
    entry.clone_into(&mut identified.coverage.entry);
    identified
}

fn unmodelled(component: &Component, why: String) -> Identified {
    let pins = component.pins.iter().map(|pin| (pin.number.clone(), pin.net.clone()));
    let pins = pins.map(|(number, net)| PinSpec { name: number.clone(), number, net }).collect();
    let mut identified = finish(component, "Unmodelled", Kind::Chip, Status::Unmodelled, why, Map::new(), pins);
    if let Some(part) = &mut identified.part {
        part.gives = component.pins.iter().filter_map(|pin| Some((pin.number.clone(), gives(&pin.kind)?))).collect();
    }
    identified
}

/// What a pin of this electrical type does to its net. Many symbols do not say it.
fn gives(kind: &str) -> Option<Gives> {
    match kind {
        "input" | "power_in" | "no_connect" | "free" => None,
        "power_out" => Some(Gives::Power),
        "output" | "bidirectional" | "tri_state" | "open_collector" | "open_emitter" => Some(Gives::Signal),
        _ => Some(Gives::Perhaps),
    }
}

fn finish(
    component: &Component,
    model: &str,
    kind: Kind,
    status: Status,
    why: String,
    params: Map<String, Value>,
    pins: Vec<PinSpec>,
) -> Identified {
    let (reference, value, model) = (component.reference.clone(), component.value.clone(), model.to_owned());
    let coverage = Coverage {
        reference: reference.clone(),
        value: value.clone(),
        model: model.clone(),
        status,
        kind,
        why,
        entry: String::new(),
    };
    let part = PartSpec { reference, value, model, params, pins, ..PartSpec::default() };
    Identified { part: Some(part), from_value: Vec::new(), coverage, findings: Vec::new(), useless: None }
}

/// The strings that may hold a part number, best first.
pub(crate) fn ids(component: &Component) -> impl Iterator<Item = &str> {
    let symbol = component.symbol.split_once(':').map_or("", |(_, name)| name);
    let skipped = |name: &str| matches!(name, "Datasheet" | "Description" | "Footprint") || name.starts_with("Sim.");
    let fields = component.fields.iter().filter(move |(name, _)| !skipped(name)).map(|(_, value)| value.as_str());
    [component.value.as_str(), symbol].into_iter().chain(fields)
}

/// With the place of the text in `ids` that it was: 0 for the value, and for conditions that ask for no part number.
fn fits(condition: &Condition, component: &Component) -> Option<(Captures, usize)> {
    let any = |patterns: &[String], text: &str| patterns.iter().any(|p| pattern::matches(p, text).is_some());
    let name = component.reference.rsplit(crate::inside::MARK).next().unwrap_or_default();
    let letters = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let holds = (condition.symbol.is_empty() || any(&condition.symbol, &component.symbol))
        && (condition.footprint.is_empty() || any(&condition.footprint, &component.footprint))
        && (condition.description.is_empty() || any(&condition.description, &component.description))
        && (condition.refs.is_empty() || condition.refs.iter().any(|r| r.eq_ignore_ascii_case(letters)))
        && condition.pins.is_none_or(|count| count == component.pins.len())
        && condition.named.iter().all(|p| component.pins.iter().any(|pin| pattern::matches(p, &clean(&pin.function)).is_some()))
        && (condition.bridged.is_empty()
            || component.bridged.iter().any(|joined| condition.bridged.iter().all(|pad| joined.contains(pad))));
    if !holds {
        return None;
    }
    if !condition.logic.is_empty() {
        return ids(component).enumerate().find_map(|(at, text)| Some((logic::matches(&condition.logic, text)?, at)));
    }
    if condition.id.is_empty() {
        return Some((Captures::new(), 0));
    }
    let holds = |text: &str| condition.id.iter().find_map(|p| pattern::matches(p, text));
    ids(component).enumerate().find_map(|(at, text)| Some((holds(text)?, at)))
}

/// Builds the part, or says why this rule cannot be used after all.
fn apply(library: &Library, rule: &Rule, captures: &Captures, component: &Component) -> Result<Identified, String> {
    let model = models::need(&rule.model)?;
    if model.name == "Unmodelled" {
        return Ok(unmodelled(component, rule.note.clone().unwrap_or_default()));
    }
    let package =
        rule.package.iter().find(|package| package.footprint.iter().any(|p| pattern::matches(p, &component.footprint).is_some()));
    let ends = match (model.name == "ResistorPack").then(|| pairs::of(component)) {
        Some(None) => return Err("looks like an array of resistors, but which pads belong together is not known".to_owned()),
        Some(Some(ends)) => Some(ends),
        None => None,
    };
    let mut pins = Vec::with_capacity(component.pins.len());
    let mut nameless = Vec::new();
    let mut findings = Vec::new();
    for pin in &component.pins {
        let by_symbol = if rule.by_pad { None } else { role_of(rule, model.roles, &pin.function) };
        let by_datasheet = package.and_then(|package| package.pads.get(&pin.number)).cloned();
        // CBUS3 of an FT232R is also its PWREN: the entry knows both names
        let is_same = |datasheet: &String| {
            let names = rule.functions.get(datasheet).into_iter().flatten();
            names.into_iter().any(|name| pattern::matches(name, &clean(&pin.function)).is_some())
        };
        if let (Some(symbol), Some(datasheet)) = (&by_symbol, &by_datasheet)
            && symbol != datasheet
            && !is_same(datasheet)
        {
            findings.push(finding(
                Severity::Error,
                board::Kind::Library,
                &[&component.reference],
                &[],
                format!(
                    "{} pad {} is {datasheet} on the {} in this package, but the schematic symbol calls it {}. \
                         The simulation follows the datasheet.",
                    component.reference, pin.number, component.value, pin.function
                ),
            ));
        }
        // A pin with a name we do not know is not what its pad number suggests: pad 1 of a crystal is OSC1, but
        // the "EN" on pad 1 of a powered oscillator is not. Two-pin parts leave no room for that mistake.
        let unnamed = pin.function.is_empty() || pin.function == pin.number || component.pins.len() == 2;
        let by_datasheet = by_datasheet.or_else(|| ends.as_ref()?.0.get(&pin.number).cloned());
        let role = by_datasheet.or(by_symbol).or_else(|| rule.pads.get(&pin.number).filter(|_| unnamed).cloned());
        let name = role.unwrap_or_else(|| {
            let plain = clean(&pin.function);
            let harmless = model.roles.is_empty() || matches!(plain.as_str(), "EP" | "EH" | "NC" | "PAD");
            if model.numbered_io && !harmless {
                return pin.number.clone();
            }
            if !harmless {
                nameless.push(pin.number.as_str());
            }
            if plain.is_empty() || model.roles.is_empty() { pin.number.clone() } else { plain }
        });
        pins.push(PinSpec { number: pin.number.clone(), name, net: pin.net.clone() });
    }
    let missing: Vec<_> = model.required.iter().copied().filter(|role| !pins.iter().any(|pin| pin.name == *role)).collect();
    if !missing.is_empty() {
        return Err(format!("looks like {}, but no pad could be matched to {}", model.name, missing.join(", ")));
    }

    let (mut params, from_value, unread) = params(library, rule, captures, component)?;
    if model.name == "Led"
        && !params.contains_key("color")
        && let Some(color) = color_of(component)
    {
        params.insert("color".to_owned(), color.into());
    }
    let mut why: Vec<String> = [&rule.note, &rule.assumed, &unread].into_iter().flatten().cloned().collect();
    if ends.is_some_and(|(_, is_guess)| is_guess) {
        why.push("pads that face each other are taken as one resistor".to_owned());
    }
    if !nameless.is_empty() && !rule.pads.is_empty() {
        why.push(format!("pads {} have no electrical role", nameless.join(", ")));
    } else if !nameless.is_empty() {
        why.push(format!("pads {} are ignored: their names are unknown", nameless.join(", ")));
    }
    let status = match rule.kind {
        Kind::Mechanical => Status::Mechanical,
        _ if rule.assumed.is_some() || unread.is_some() => Status::Assumed,
        _ => Status::Modelled,
    };
    let mut identified = finish(component, model.name, rule.kind, status, why.join("; "), params, pins);
    identified.from_value = from_value;
    identified.findings = findings;
    Ok(identified)
}

/// The colour of an LED, from a word in its value, symbol or fields: "GRN", "`LED_GREEN`", "green 0603". `None` where two are named.
fn color_of(component: &Component) -> Option<&'static str> {
    const COLORS: [(&str, &[&str]); 7] = [
        ("red", &["RED"]),
        ("green", &["GREEN", "GRN"]),
        ("blue", &["BLUE", "BLU"]),
        ("yellow", &["YELLOW", "YEL"]),
        ("orange", &["ORANGE", "ORG"]),
        ("amber", &["AMBER"]),
        ("white", &["WHITE", "WHT"]),
    ];
    let color = |word: &str| COLORS.iter().find(|(_, names)| names.iter().any(|name| word.eq_ignore_ascii_case(name)));
    ids(component).chain([component.description.as_str()]).find_map(|text| {
        let mut found = text.split(|c: char| !c.is_ascii_alphabetic()).filter_map(color).map(|(color, _)| *color);
        let first = found.next()?;
        Some(found.all(|other| other == first).then_some(first))
    })?
}

type Params = (Map<String, Value>, Vec<String>, Option<String>);

fn params(library: &Library, rule: &Rule, captures: &Captures, component: &Component) -> Result<Params, String> {
    let mut params = library.params(rule, captures);
    let mut from_value: Vec<String> =
        captures.iter().map(|(name, _)| if name == "mhz" { "hz".to_owned() } else { name.clone() }).collect();
    let mut unread = None;
    let (key, unit) = match rule.value {
        None => return Ok((params, from_value, None)),
        Some(ValueOf::Ohms) => ("ohms", Unit::Ohm),
        Some(ValueOf::Farads) => ("farads", Unit::Farad),
        Some(ValueOf::Hz) => ("hz", Unit::Hertz),
    };
    let anywhere =
        |unit| ids(component).chain([component.description.as_str()]).find_map(|text| values::parse_explicit(text, unit));
    match values::parse(&component.value, unit).or_else(|| anywhere(unit)) {
        Some(number) => {
            params.insert(key.to_owned(), number.into());
            from_value.push(key.to_owned());
        }
        None => match &rule.value_optional {
            Some(text) => unread = Some(format!("cannot read '{}': {text}", component.value)),
            None => return Err(format!("value '{}' is not understood", component.value)),
        },
    }
    if unit == Unit::Farad
        && let Some(volts) = anywhere(Unit::Volt)
    {
        params.insert("volts_max".to_owned(), volts.into());
    }
    Ok((params, from_value, unread))
}

/// "~{CS}" and "#CS" -> "CS"
fn clean(function: &str) -> String {
    function.chars().filter(|c| !matches!(c, '~' | '{' | '}' | '#')).collect::<String>().trim().to_ascii_uppercase()
}

/// A pin named "`AP_SDA/AP_SDIO/AP_SDI`" is any of its names.
fn role_of(rule: &Rule, roles: &[&str], function: &str) -> Option<String> {
    let whole = clean(function);
    if whole.is_empty() {
        return None;
    }
    if rule.gpio
        && let Some(port) = models::gpio_name(&whole)
    {
        return Some(port);
    }
    let names: Vec<&str> =
        std::iter::once(whole.as_str()).chain(whole.split(['/', '(', ')', ' ']).filter(|name| !name.is_empty())).collect();
    let exact = names.iter().find(|name| roles.contains(name)).map(|name| (*name).to_owned());
    exact.or_else(|| {
        names.iter().find_map(|name| {
            let known = |patterns: &Vec<String>| patterns.iter().any(|p| pattern::matches(p, name).is_some());
            rule.functions.iter().find(|(_, patterns)| known(patterns)).map(|(role, _)| role.clone())
        })
    })
}

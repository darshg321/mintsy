//! Decides which simulation model a component is, and says so honestly in the coverage report.
use crate::finding;
use crate::names::{self, Says};
use crate::netlist::{Component, Pin};
use crate::pairs;
use crate::pinout::{self, Contradiction};
use crate::shape;
use crate::values::{self, Unit};
use board::{Finding, Gives, PartSpec, PinSpec, Severity, Story};
use library::models::{self, Model};
use library::pattern::{self, Captures};
use library::{Condition, Head, Kind, Library, Package, Rule, ValueOf, Way, logic};
use serde::Serialize;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// What is said about a diode without names at its pins, in a symbol that is not drawn as one and a footprint that `KiCad` does not have.
const WHICH_WAY: &str = "neither symbol nor footprint says which end is which";
/// Pads in the evidence of a finding.
const MOST_SHOWN: usize = 8;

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

#[derive(Debug, Clone)]
pub struct Identified {
    /// `None` when there is nothing to put in the simulation.
    pub part: Option<PartSpec>,
    /// Params read from the value string or part number.
    pub from_value: Vec<String>,
    /// The param that its value should have told and did not, and what `coverage.why` says about it.
    pub unread: Option<(&'static str, String)>,
    pub coverage: Coverage,
    pub findings: Vec<Finding>,
    /// The model that the library names for it, if that cannot be used.
    pub useless: Option<String>,
}

/// What the parts of a board are, found out once for everybody who asks while it is loaded: nothing else takes as long.
pub struct Known<'a> {
    library: &'a Library,
    pub components: &'a [Component],
    /// By reference, with the component that this is about.
    found: BTreeMap<&'a str, (&'a Component, Identified)>,
}

impl<'a> Known<'a> {
    pub fn of(library: &'a Library, components: &'a [Component]) -> Self {
        let found = host::thread::each(components, |component| identify(library, component));
        let found = components.iter().zip(found).map(|(component, found)| (component.reference.as_str(), (component, found)));
        Self { library, components, found: found.collect() }
    }

    /// One that a fault, a cable or a board file has changed since is looked at again.
    pub fn identify(&self, component: &Component) -> Cow<'_, Identified> {
        match self.found.get(component.reference.as_str()) {
            Some((own, found)) if *own == component => Cow::Borrowed(found),
            _ => Cow::Owned(identify(self.library, component)),
        }
    }
}

/// Whether something that is written at a part leads to an entry with this model. The entry itself is not read for that.
pub fn may_be(library: &Library, component: &Component, model: &str) -> bool {
    let texts = names::texts(component);
    let mut ways = library.ways(texts.iter().map(|(_, text)| *text)).filter(|way| library.head_of(way).model == model);
    ways.any(|way| library.when(way).iter().any(|condition| fits(condition, component, &texts).is_some()))
}

pub fn identify(library: &Library, component: &Component) -> Identified {
    let mut broken = None;
    let mut found = look(library, component, &mut broken);
    let Some((entry, problem)) = broken else { return found };
    let why = format!("its entry in the library has a mistake. {problem}");
    // Somebody has begun to describe it, or made a slip. What worked without that entry goes on working meanwhile.
    if found.useless.is_some() || !matches!(found.coverage.status, Status::Modelled | Status::Assumed) {
        return useless(component, &entry, &why);
    }
    let name = &component.reference;
    let story = format!("{name} ({}) is not simulated the way its entry says: {why}", component.value);
    found.findings.push(finding(Severity::Warning, board::Kind::Library, &[name], &[], story));
    let known = std::mem::take(&mut found.coverage.why);
    found.coverage.why = if known.is_empty() { why } else { format!("{known}; {why}") };
    found.coverage.status = Status::Assumed;
    found
}

/// `broken` gets the best entry that fits and has a mistake, with what is wrong in it.
fn look(library: &Library, component: &Component, broken: &mut Option<(String, String)>) -> Identified {
    let not_fitted = !component.fitted || is_dnp(&component.value) || has_dnp_field(component);
    if not_fitted {
        return without_part(component, Status::NotFitted, Kind::Chip, "marked do not populate");
    }
    let mut near_miss = None;
    let texts = names::texts(component);
    let all = fitting(library, component, &texts);
    for Fit { way, captures, at } in &all {
        let entry = &library.head_of(way).id;
        let rule = match library.rule(way) {
            Ok(rule) => rule,
            Err(problem) => {
                broken.get_or_insert_with(|| (entry.clone(), problem.to_string()));
                continue;
            }
        };
        // a rule for connectors in general says less than the pins do
        if library.head_of(way).rank > 0
            && matches!(rule.model.as_str(), "Connector" | "Unmodelled" | "TestPoint")
            && let Some(identified) = by_shape(component)
        {
            return identified;
        }
        if component.pins.is_empty() {
            let kind = rule.kind;
            return without_part(component, Status::Mechanical, kind, "has no pads");
        }
        // a part with a number that the library does not know, drawn as another one
        let stand_in = match texts.get(*at) {
            Some((Says::Symbol, symbol))
                if library.head_of(way).rank == 0
                    && names::is_another(&component.value, &[symbol, entry, &library.head_of(way).name]) =>
            {
                if !works_alike(library.head_of(way), &library.params(rule, captures), &component.value) {
                    let why = format!("no model for {}, and its symbol {symbol} is another part", component.value);
                    near_miss = near_miss.or(Some(why));
                    continue;
                }
                Some(format!("the library does not know {}: simulated as {symbol}, its symbol", component.value))
            }
            _ => None,
        };
        if let Err(why) = models::need(&rule.model) {
            return Identified { useless: Some(rule.model.clone()), ..useless(component, entry, &why) };
        }
        let captures = &logic::in_family_of(&component.value, captures);
        match apply(library, rule, captures, component) {
            // a rule for whatever else looks like this must not hide why the right one does not fit
            Ok(identified) if near_miss.is_some() && identified.coverage.status == Status::Unmodelled => break,
            Ok(mut identified) => {
                identified.coverage.entry.clone_from(entry);
                // what another part needs to work says nothing about this one
                if let (Some(part), true) = (&mut identified.part, stand_in.is_some()) {
                    part.params.remove(board::needs::PARAM);
                }
                // a model may want to know more than its entry says, like the version in the last letters
                if let (Some(part), Some((_, text))) = (&mut identified.part, texts.get(*at))
                    && *text != component.value
                    && library.head_of(way).rank == 0
                {
                    part.params.entry("part_number").or_insert_with(|| (*text).into());
                }
                if library.head_of(way).rank == 0 {
                    identified.findings.extend(disagreement(library, component, &texts, &all, (entry, captures, *at)));
                }
                if let Some(why) = stand_in {
                    let known = std::mem::take(&mut identified.coverage.why);
                    identified.coverage.why = if known.is_empty() { why } else { format!("{why}; {known}") };
                    if identified.coverage.status == Status::Modelled {
                        identified.coverage.status = Status::Assumed;
                    }
                }
                return identified;
            }
            Err(why) => near_miss = near_miss.or(Some(why)),
        }
    }
    if component.pins.is_empty() {
        return without_part(component, Status::Mechanical, Kind::Mechanical, "has no pads");
    }
    if let Some(identified) = by_shape(component) {
        return identified;
    }
    let what = if component.value.is_empty() { &component.symbol } else { &component.value };
    let why = near_miss.unwrap_or_else(|| format!("no model for {what} ({})", component.symbol));
    unmodelled(component, why)
}

/// Whether a value or the name of a field says that the part is not put on: "10k DNP", "do not populate".
pub fn is_dnp(text: &str) -> bool {
    let words = || text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty());
    let has = |mark: &str| words().any(|word| word.eq_ignore_ascii_case(mark));
    let is_told = ["DO NOT INSTALL", "DO NOT POPULATE", "DO NOT FIT", "NOT FITTED"].iter().any(|told| {
        let told: Vec<&str> = told.split(' ').collect();
        words().collect::<Vec<_>>().windows(told.len()).any(|own| own.iter().zip(&told).all(|(a, b)| a.eq_ignore_ascii_case(b)))
    });
    is_told || ["DNP", "DNF", "DNI", "DNM", "NOFIT"].iter().any(|mark| has(mark))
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
    Identified { part: None, from_value: Vec::new(), unread: None, coverage, findings: Vec::new(), useless: None }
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
        let takes = |pin: &&Pin| pin.kind == "power_in" && !pinout::is_ground(&pin.function);
        part.takes = component.pins.iter().filter(takes).map(|pin| pin.number.clone()).collect();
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
    Identified { part: Some(part), from_value: Vec::new(), unread: None, coverage, findings: Vec::new(), useless: None }
}

/// The strings that may hold a part number, best first.
pub(crate) fn ids(component: &Component) -> impl Iterator<Item = &str> {
    names::texts(component).into_iter().map(|(_, text)| text)
}

type Texts<'a> = [(Says, &'a str)];

/// A way that fits, with what it reads in the part number, and which of the texts that was.
struct Fit<'a> {
    way: &'a Way,
    captures: Captures,
    at: usize,
}

/// A USB socket or a button that the library does not know by any name, by what is drawn.
fn by_shape(component: &Component) -> Option<Identified> {
    let made = |model: &str, kind, why: &str, params: Map<String, Value>, roles: shape::Roles| {
        let name = |pin: &Pin| roles.get(&pin.number).cloned().unwrap_or_else(|| pin.number.clone());
        let pins = component.pins.iter();
        let pins = pins.map(|pin| PinSpec { number: pin.number.clone(), name: name(pin), net: pin.net.clone() }).collect();
        finish(component, model, kind, Status::Assumed, why.to_owned(), params, pins)
    };
    if let Some(roles) = shape::usb(component) {
        return Some(made(
            "UsbConnector",
            Kind::Connector,
            "a USB socket by its pins; the library does not know its number",
            Map::new(),
            roles,
        ));
    }
    let (roles, basis) = shape::is_button(component).then(|| shape::contacts(component)).flatten()?;
    let why = format!("a push button by its name; the library does not know its number, and {}", basis.says());
    let params = Map::from_iter([("closed".to_owned(), Value::Bool(false))]);
    Some(made("Switch", Kind::Passive, &why, params, roles))
}

/// Best first: real parts before whatever looks like one, and among those by the text that says it.
fn fitting<'a>(library: &'a Library, component: &Component, texts: &Texts) -> Vec<Fit<'a>> {
    let fit = |way: &'a Way| {
        let found = library.when(way).iter().filter_map(|condition| fits(condition, component, texts));
        let (captures, at) = found.min_by_key(|(_, at)| *at)?;
        Some(Fit { way, captures, at })
    };
    let mut all: Vec<Fit> = library.ways(texts.iter().map(|(_, text)| *text)).filter_map(fit).collect();
    all.sort_by_key(|fit| {
        let rank = library.head_of(fit.way).rank;
        (rank, if rank == 0 { fit.at } else { 0 })
    });
    all
}

/// Says so when the texts of a part name different parts. `chosen` is the entry it got, what was read, and in which text.
fn disagreement(
    library: &Library,
    component: &Component,
    texts: &Texts,
    all: &[Fit],
    (entry, captures, at): (&str, &Captures, usize),
) -> Option<Finding> {
    let (says, chosen) = *texts.get(at)?;
    let name = &component.reference;
    let called = |says: Says| match says {
        Says::Value => "its value",
        Says::Order => "its order number",
        Says::Symbol | Says::Other => "its symbol",
    };
    let is_another = |says: Says, text: &str| {
        let mut real = all.iter().filter(|fit| library.head_of(fit.way).rank == 0);
        let alone = |fit: &Fit| library.when(fit.way).iter().find_map(|when| fits(when, component, &[(says, text)]));
        let by_text = real.find_map(|fit| Some((library.head_of(fit.way), alone(fit)?.0)));
        let by_shop = || library.heads().find(|head| head.lcsc.iter().any(|number| number == text));
        match by_text {
            // the family of a logic chip is often another one in the symbol, with the same pins
            Some((head, read)) => {
                let counts = |key: &str| says != Says::Symbol || !matches!(key, "family" | "chip");
                let other = |(key, value): &(String, Value)| counts(key) && captures.iter().any(|(k, v)| k == key && v != value);
                head.id != entry || read.iter().any(other)
            }
            None => says == Says::Order && by_shop().is_some_and(|head| head.id != entry),
        }
    };
    let counts = |(at, (says, text)): &(usize, (Says, &str))| {
        *at != chosen_at(texts, chosen) && !text.is_empty() && *says != Says::Other && is_another(*says, text)
    };
    let (_, (other, text)) = texts.iter().copied().enumerate().find(counts)?;
    // a wrong symbol shows in its pins, a wrong order number only when the parts are on the board
    let severity = if other == Says::Order || says == Says::Order { Severity::Warning } else { Severity::Info };
    let sentence = format!(
        "two different parts are named for {name}: {} is {chosen}, {} {text}. It is simulated as the first",
        called(says),
        called(other)
    );
    Some(finding(severity, board::Kind::Library, &[name], &[], sentence))
}

/// Whether a part that is drawn as this one can stand in for it: a diode, a gate or a regulator does the same whoever makes it. A
/// memory, a sensor or a processor of another name answers in another way, and a regulator can be made for another voltage.
fn works_alike(drawn_as: &Head, figures: &Map<String, Value>, value: &str) -> bool {
    const ALIKE: &[&str] = &["analog", "connectors", "diodes", "leds", "logic", "passives", "power", "regulators", "transistors"];
    let same_volts = || match (figures.get("volts").and_then(Value::as_f64), values::volts_of(value)) {
        (Some(drawn), Some(own)) => (drawn - own).abs() < 0.05,
        _ => true,
    };
    ALIKE.contains(&drawn_as.category.split('/').next().unwrap_or_default()) && same_volts()
}

fn chosen_at(texts: &Texts, chosen: &str) -> usize {
    texts.iter().position(|(_, text)| *text == chosen).unwrap_or(usize::MAX)
}

/// With the place in `texts` of the one that it was. A condition that asks for no part number goes by the symbol.
fn fits(condition: &Condition, component: &Component, texts: &Texts) -> Option<(Captures, usize)> {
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
    if condition.id.is_empty() && condition.logic.is_empty() {
        let symbol = texts.iter().position(|(says, _)| *says == Says::Symbol);
        return Some((Captures::new(), symbol.unwrap_or(texts.len())));
    }
    let named = |text: &str| condition.id.iter().find_map(|p| pattern::matches(p, text));
    texts.iter().enumerate().find_map(|(at, (_, text))| {
        let captures = if condition.logic.is_empty() { named(text)? } else { logic::matches(&condition.logic, text)? };
        (condition.id.is_empty() || named(text).is_some()).then_some((captures, at))
    })
}

/// Builds the part, or says why this rule cannot be used after all.
fn apply(library: &Library, rule: &Rule, captures: &Captures, component: &Component) -> Result<Identified, String> {
    let model = models::need(&rule.model)?;
    if model.name == "Unmodelled" {
        return Ok(unmodelled(component, rule.note.clone().unwrap_or_default()));
    }
    let ends = match (model.name == "ResistorPack").then(|| pairs::of(component)) {
        Some(None) => return Err("looks like an array of resistors, but which pads belong together is not known".to_owned()),
        Some(Some(ends)) => Some(ends),
        None => None,
    };
    // which legs of a button are one piece of metal shows in the drawing; an entry for one part knows it from its data sheet
    let legs = (model.name == "Switch" && rule.assumed.is_some()).then(|| shape::contacts(component)).flatten();
    let sides = ends.as_ref().map(|(ends, _)| ends).or(legs.as_ref().map(|(legs, _)| legs));
    let named = |package| name_pins(rule, model, component, package, sides);
    let by_footprint = package_of(rule, component);
    // everybody names footprints as he likes: then it is the package with the pins of the symbol
    let by_symbol = || rule.package.iter().map(|package| named(Some(package))).find(|named| named.fits(component));
    let found = if by_footprint.is_some() { Some(named(by_footprint)) } else { by_symbol() };
    // or else, if nothing speaks against it, the only one with as many pads
    let by_count = || {
        let mut same = rule.package.iter().filter(|package| has_pads(package, component) == (0, 0));
        let only = same.next().filter(|first| same.all(|other| other.pads == first.pads));
        only.map(|package| named(Some(package))).filter(|named| named.wrong.is_empty())
    };
    // a drawing that names every pin leaves no question open, whatever its footprint is called
    let mut is_open = false;
    let NamedPins { pins, nameless, wrong, is_guess: turned } = found.unwrap_or_else(|| {
        let drawn = named(None);
        is_open = !rule.package.is_empty() && !drawn.nameless.is_empty();
        if is_open { by_count().unwrap_or(drawn) } else { drawn }
    });
    let missing: Vec<_> = model.required.iter().copied().filter(|role| !pins.iter().any(|pin| pin.name == *role)).collect();
    if !missing.is_empty() {
        return Err(format!("looks like {}, but no pad could be matched to {}", model.name, missing.join(", ")));
    }
    if is_open && !model.roles.is_empty() && !pins.iter().any(|pin| model.roles.contains(&pin.name.as_str())) {
        let footprint = component.footprint.rsplit(':').next().unwrap_or_default();
        return Err(format!("looks like {}, but the library has no pinout for the footprint '{footprint}'", model.name));
    }

    let (mut params, from_value, unread) = params(library, rule, captures, component)?;
    if model.name == "Led"
        && !params.contains_key("color")
        && let Some(color) = color_of(component)
    {
        params.insert("color".to_owned(), color.into());
    }
    let missed = unread.as_ref().map(|(_, text)| text);
    let mut why: Vec<String> = [rule.note.as_ref(), rule.assumed.as_ref(), missed].into_iter().flatten().cloned().collect();
    if is_open {
        why.push(
            "the library has no pinout for a footprint of this name: the pins are taken from the symbol or the number of pads"
                .to_owned(),
        );
    }
    if turned {
        why.push(format!("{WHICH_WAY}: pad 1 is taken for the cathode"));
    }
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
        _ if rule.assumed.is_some() || unread.is_some() || is_open || turned => Status::Assumed,
        _ => Status::Modelled,
    };
    let mut identified = finish(component, model.name, rule.kind, status, why.join("; "), params, pins);
    (identified.from_value, identified.unread) = (from_value, unread);
    if let Some(part) = identified.part.as_mut().filter(|_| model.processor) {
        let is_supply = |pin: &&PinSpec| model.supplies.iter().any(|(plus, _)| pin.name == *plus);
        part.takes = part.pins.iter().filter(is_supply).map(|pin| pin.number.clone()).collect();
    }
    identified.findings.extend(contradiction(component, &wrong));
    if wrong.is_empty() {
        identified.findings.extend(backwards(component, identified.part.as_ref(), has_direction(rule)));
    }
    if turned {
        let name = &component.reference;
        let sentence = format!(
            "{WHICH_WAY} of {name}: the simulation takes pad 1 for the cathode, as KiCad does, and may have it backwards"
        );
        identified.findings.push(finding(Severity::Info, board::Kind::Library, &[name], &[], sentence));
    }
    Ok(identified)
}

/// The pinout for the footprint. Patterns like "*QFN*" fit several packages; then the number of pads tells which one it is.
fn package_of<'a>(rule: &'a Rule, component: &Component) -> Option<&'a Package> {
    let fits = |package: &&Package| package.footprint.iter().any(|p| pattern::matches(p, &component.footprint).is_some());
    rule.package.iter().filter(fits).min_by_key(|package| has_pads(package, component))
}

/// How many pads of the part the package does not have, and how many of the package the part does not have.
fn has_pads(package: &Package, component: &Component) -> (usize, usize) {
    let missing = component.pins.iter().filter(|pin| !package.pads.contains_key(&pin.number)).count();
    let more = package.pads.keys().filter(|pad| component.pins.iter().all(|pin| pin.number != **pad)).count();
    (missing, more)
}

/// The pads of a part by their roles.
struct NamedPins {
    pins: Vec<PinSpec>,
    /// Pads without a role.
    nameless: Vec<String>,
    /// Where the symbol says something else.
    wrong: Vec<Contradiction>,
    /// A diode for which only custom says which end is the cathode.
    is_guess: bool,
}

impl NamedPins {
    /// The symbol gives most pads the same name, and none another one. A name like "A" for a pad called A1 is neither.
    fn fits(&self, component: &Component) -> bool {
        let named = |(drawn, pin): (&Pin, &PinSpec)| pinout::is_same(&drawn.function, &pin.name);
        let same = component.pins.iter().zip(&self.pins).filter(|pair| named(*pair)).count();
        self.wrong.is_empty() && same > 2 && same * 2 > component.pins.len()
    }
}

fn name_pins(
    rule: &Rule,
    model: &Model,
    component: &Component,
    package: Option<&Package>,
    ends: Option<&BTreeMap<String, String>>,
) -> NamedPins {
    let mut pins = Vec::with_capacity(component.pins.len());
    let mut nameless = Vec::new();
    let mut wrong = Vec::new();
    let turns = component.pins.len() == 2 && has_direction(rule);
    let mut is_guess = false;
    for pin in &component.pins {
        let by_name = || role_of(rule, model.roles, &pin.function);
        // "2" at pad 2 is its number, and not the second contact
        let is_only_number = pin.function == pin.number;
        // many symbols of diodes leave it to the number of the pad, "A" and "K", or to the drawing
        let is_number = pin.number.bytes().all(|byte| byte.is_ascii_digit());
        let by_number = || if turns && !is_number { role_of(rule, model.roles, &pin.number) } else { None };
        let by_drawing = || {
            let [anode, cathode] = component.arrow.as_ref().or(component.marks.as_ref()).filter(|_| turns)?;
            (pin.number == *anode).then_some("A").or((pin.number == *cathode).then_some("K")).map(str::to_owned)
        };
        let named = if rule.by_pad { None } else { by_name().or_else(by_number) };
        let is_drawn = named.is_none();
        let by_symbol = if rule.by_pad { None } else { named.or_else(by_drawing) };
        let by_datasheet = package.and_then(|package| package.pads.get(&pin.number)).cloned();
        // CBUS3 of an FT232R is also its PWREN: the entry knows both names
        let is_same = |datasheet: &String| {
            let names = rule.functions.get(datasheet).into_iter().flatten();
            names.into_iter().any(|name| pattern::matches(name, &clean(&pin.function)).is_some())
        };
        if let (Some(symbol), Some(datasheet)) = (&by_symbol, &by_datasheet)
            && symbol != datasheet
            && !is_only_number
            && !is_same(datasheet)
        {
            let drawn = if is_drawn { format!("{symbol} (as drawn)") } else { pin.function.clone() };
            wrong.push(Contradiction { pad: pin.number.clone(), symbol: drawn, library: datasheet.clone() });
        }
        // A pin with a name we do not know is not what its pad number suggests: pad 1 of a crystal is OSC1, but
        // the "EN" on pad 1 of a powered oscillator is not. Two-pin parts leave no room for that mistake.
        let unnamed = pin.function.is_empty() || pin.function == pin.number || component.pins.len() == 2;
        let by_datasheet = by_datasheet.or_else(|| ends?.get(&pin.number).cloned());
        let role = by_datasheet.or(by_symbol);
        is_guess |= turns && role.is_none();
        let role = role.or_else(|| rule.pads.get(&pin.number).filter(|_| unnamed).cloned());
        let name = role.unwrap_or_else(|| {
            let plain = clean(&pin.function);
            let harmless = model.roles.is_empty() || matches!(plain.as_str(), "EP" | "EH" | "NC" | "PAD");
            if model.numbered_io && !harmless {
                return pin.number.clone();
            }
            if !harmless {
                nameless.push(pin.number.clone());
            }
            if plain.is_empty() || model.roles.is_empty() { pin.number.clone() } else { plain }
        });
        pins.push(PinSpec { number: pin.number.clone(), name, net: pin.net.clone() });
    }
    let drawn: Vec<(&str, &str)> = component.pins.iter().map(|pin| (pin.number.as_str(), pin.function.as_str())).collect();
    for more in pinout::contradictions(&drawn, &pins, &rule.functions) {
        if wrong.iter().all(|known| known.pad != more.pad) {
            wrong.push(more);
        }
    }
    // KiCad's own symbols are drawn as its footprints are
    let is_kicads = ["Device:", "Diode:", "LED:"].iter().any(|library| component.symbol.starts_with(library));
    NamedPins { pins, nameless, wrong, is_guess: is_guess && !is_kicads }
}

/// A diode whose footprint is marked the other way round than its symbol: somebody who goes by the mark puts it in backwards.
fn backwards(component: &Component, part: Option<&PartSpec>, turns: bool) -> Option<Finding> {
    let [anode, cathode] = component.marks.as_ref().filter(|_| turns)?;
    let role = |pad: &str| part?.pins.iter().find(|pin| pin.number == pad).map(|pin| pin.name.as_str());
    (role(anode) == Some("K") && role(cathode) == Some("A")).then(|| {
        let name = &component.reference;
        let sentence = format!(
            "the symbol of {name} and the marks of its footprint do not agree about which end is which: pad {anode} is the cathode in the \
             symbol and the anode on the board. The simulation follows the symbol"
        );
        finding(Severity::Warning, board::Kind::Library, &[name], &[], sentence)
    })
}

/// Whether the two ends of the part are an anode and a cathode.
fn has_direction(rule: &Rule) -> bool {
    let mut roles: Vec<&str> = rule.pads.values().map(String::as_str).collect();
    roles.sort_unstable();
    roles.dedup();
    roles == ["A", "K"]
}

/// One of the two has the pinout of another part or package, and which one it is cannot be known here.
fn contradiction(component: &Component, wrong: &[Contradiction]) -> Option<Finding> {
    let first = wrong.first()?;
    let name = &component.reference;
    let more = match wrong.len() - 1 {
        0 => String::new(),
        1 => ", and one more pad differs".to_owned(),
        count => format!(", and {count} more pads differ"),
    };
    let sentence = format!(
        "the symbol of {name} and the library do not agree about its pins: pad {} is {} in the symbol and {} on the {} in this \
         package{more}. The simulation follows the library",
        first.pad, first.symbol, first.library, component.value
    );
    let shown = wrong.iter().take(MOST_SHOWN);
    let story = shown.fold(Story::new(sentence), |story, w| {
        story.shows(format!("pad {}", w.pad), format!("{} in the symbol, {} in the library", w.symbol, w.library))
    });
    Some(Finding::new(Severity::Error, board::Kind::Library, &[name], &[], story))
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

type Params = (Map<String, Value>, Vec<String>, Option<(&'static str, String)>);

fn params(library: &Library, rule: &Rule, captures: &Captures, component: &Component) -> Result<Params, String> {
    let mut params = library.params(rule, captures);
    let mut from_value: Vec<String> =
        captures.iter().map(|(name, _)| if name.starts_with("mhz") { "hz".to_owned() } else { name.clone() }).collect();
    let mut unread = None;
    let (key, unit) = match rule.value {
        None => return Ok((params, from_value, None)),
        Some(ValueOf::Ohms) => ("ohms", Unit::Ohm),
        Some(ValueOf::Farads) => ("farads", Unit::Farad),
        Some(ValueOf::Hz) => ("hz", Unit::Hertz),
    };
    let anywhere =
        |unit| ids(component).chain([component.description.as_str()]).find_map(|text| values::parse_explicit(text, unit));
    // a crystal is often called by its order number, and more often has one in a field
    let in_number = |text: &str| values::frequency_in(text).filter(|_| unit == Unit::Hertz);
    let in_value = values::parse(&component.value, unit).or_else(|| in_number(&component.value));
    let elsewhere = || {
        let mut texts = ids(component).chain([component.description.as_str()]);
        if unit == Unit::Hertz { texts.find_map(in_number) } else { anywhere(unit) }
    };
    match in_value.or_else(elsewhere) {
        Some(number) => {
            params.insert(key.to_owned(), number.into());
            from_value.push(key.to_owned());
        }
        None => match &rule.value_optional {
            Some(text) => unread = Some((key, format!("cannot read '{}': {text}", component.value))),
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
pub(crate) fn clean(function: &str) -> String {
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
    // an entry that gives the name of one role to another means it: the two ends of a clamp for both directions are A1 and A2 in the symbol
    let given = |name: &str| rule.functions.iter().find(|(role, names)| *role != name && names.iter().any(|own| own == name));
    let exact = names.iter().find(|name| roles.contains(name));
    let exact = exact.map(|name| given(name).map_or_else(|| (*name).to_owned(), |(role, _)| role.clone()));
    exact.or_else(|| {
        names.iter().find_map(|name| {
            let known = |patterns: &Vec<String>| patterns.iter().any(|p| pattern::matches(p, name).is_some());
            rule.functions.iter().find(|(_, patterns)| known(patterns)).map(|(role, _)| role.clone())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "name = \"XT99\"\ndescription = \"\"\nstatus = \"assumed\"\nleaves_out = \"wear\"\nmodel = \"MODEL\"\nkind = \"passive\"\n\
        [[package]]\nfootprint = [\"*XT99*\"]\n[package.pads]\nPADS\n[[match]]\nwhen = [{ id = [\"XT99*\"] }]\n";

    /// A part that somebody has described, with the names of its pins in the symbol.
    fn described(model: &str, pads: &str, pins: &[(&str, &str)]) -> Identified {
        let folder = std::env::temp_dir().join(format!("boardsim-described-{}-{model}", std::process::id()));
        std::fs::create_dir_all(folder.join("xt99")).unwrap();
        std::fs::write(folder.join("xt99/part.toml"), ENTRY.replace("MODEL", model).replace("PADS", pads)).unwrap();
        let library = Library::open(&[library::Shelf { folder: folder.clone(), user: true, index: false }]).unwrap();
        let pin =
            |(number, function): &(&str, &str)| Pin { number: (*number).into(), function: (*function).into(), ..Pin::default() };
        let component = Component {
            reference: "X1".into(),
            value: "XT99".into(),
            symbol: "own:XT99".into(),
            footprint: "own:XT99".into(),
            fitted: true,
            pins: pins.iter().map(pin).collect(),
            ..Component::default()
        };
        let identified = identify(&library, &component);
        std::fs::remove_dir_all(folder).unwrap();
        identified
    }

    #[test]
    fn what_is_not_put_on() {
        for text in ["DNP", "10k dnp", "Do not populate", "100n (not fitted)", "DNI"] {
            assert!(is_dnp(text), "{text}");
        }
        for text in ["", "10k", "DNP2", "not", "FITTED", "do not touch"] {
            assert!(!is_dnp(text), "{text}");
        }
    }

    /// The symbol of a button with four legs calls them by their numbers. That says nothing about which of them are one side of the
    /// contact, so an entry that does has nothing to disagree with.
    #[test]
    fn a_number_at_a_pin_is_no_name() {
        let legs = [("1", "1"), ("2", "2"), ("3", "3"), ("4", "4")];
        let button = described("Switch", "1 = \"1\"\n2 = \"1\"\n3 = \"2\"\n4 = \"2\"", &legs);
        assert_eq!(button.findings, []);
        let sides: Vec<String> = button.part.unwrap().pins.into_iter().map(|pin| pin.name).collect();
        assert_eq!(sides, ["1", "1", "2", "2"]);
        // names that do say something are still compared
        let turned = described("Diode", "1 = \"K\"\n2 = \"A\"", &[("1", "A"), ("2", "K")]);
        assert_eq!(turned.findings.len(), 1, "{:?}", turned.findings);
        assert!(turned.findings[0].message.contains("do not agree about its pins"));
    }
}

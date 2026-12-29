//! Judges the layout of a board by numbers: can it be made, does it work as drawn, and which of the usual advice matters here.
//!
//! A review is a list of `Remark`s. Each has the number that was found and the number that counts, or it is not made. What is
//! often advised and does not matter on this board is said as plainly as what does. See "Review" in DESIGN.md.
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod advice;
mod board;
mod buses;
mod circuit;
mod coils;
mod converters;
mod coupling;
mod crystals;
mod currents;
mod decoupling;
mod evidence;
mod folklore;
mod heat;
pub mod maker;
mod making;
mod mechanics;
mod needs;
mod numbers;
mod pieces;
mod protection;
mod radio;
mod report;
mod returns;
mod run;
mod signals;
mod supplies;
#[cfg(test)]
mod tests;
mod ties;

pub use board::Board;
pub use buses::PULL_UPS;
pub use currents::{Counted, Open};
pub use maker::Maker;
pub use report::{html, markdown, text};
pub use run::{Disturbed, Fault, Field, Run, Sag, Seen};

use kicad::layout::Point;
use serde::Serialize;
use std::collections::BTreeMap;

/// What a remark is about. The order is that of the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Supplies,
    Heat,
    Signals,
    Radiation,
    Radio,
    Crystals,
    Analog,
    Protection,
    Voltage,
    Mechanics,
    Test,
    Assembly,
    Making,
}

impl Area {
    pub const ALL: [Self; 13] = [
        Self::Supplies,
        Self::Heat,
        Self::Signals,
        Self::Radiation,
        Self::Radio,
        Self::Crystals,
        Self::Analog,
        Self::Protection,
        Self::Voltage,
        Self::Mechanics,
        Self::Test,
        Self::Assembly,
        Self::Making,
    ];

    /// The word for it in commands and JSON.
    pub fn word(self) -> &'static str {
        match self {
            Self::Supplies => "supplies",
            Self::Heat => "heat",
            Self::Signals => "signals",
            Self::Radiation => "radiation",
            Self::Radio => "radio",
            Self::Crystals => "crystals",
            Self::Analog => "analog",
            Self::Protection => "protection",
            Self::Voltage => "voltage",
            Self::Mechanics => "mechanics",
            Self::Test => "test",
            Self::Assembly => "assembly",
            Self::Making => "making",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Supplies => "Supplies and decoupling",
            Self::Heat => "Currents and heat",
            Self::Signals => "Fast signals and pairs",
            Self::Radiation => "Radiation and return paths",
            Self::Radio => "Radio and antennas",
            Self::Crystals => "Crystals",
            Self::Analog => "Analog and references",
            Self::Protection => "Protection",
            Self::Voltage => "Voltages and distances",
            Self::Mechanics => "Connectors and mechanics",
            Self::Test => "Test and repair",
            Self::Assembly => "Assembly",
            Self::Making => "Making the board",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|area| area.word() == word)
    }
}

/// What a remark comes to. Worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The board cannot be made, or will not work reliably.
    Serious,
    /// It costs money, margin or life; worth another look before ordering.
    Worth,
    Minor,
    /// Often advised, but it does not matter on this board.
    NotHere,
    Fine,
}

impl Verdict {
    pub const ALL: [Self; 5] = [Self::Serious, Self::Worth, Self::Minor, Self::NotHere, Self::Fine];

    pub fn title(self) -> &'static str {
        match self {
            Self::Serious => "Serious",
            Self::Worth => "Worth changing",
            Self::Minor => "Minor",
            Self::NotHere => "Often advised, does not matter here",
            Self::Fine => "Fine",
        }
    }
}

/// How sure the number is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sure {
    /// Measured on the drawing, or during a run.
    Certain,
    /// A formula within its limits, or something assumed that is nearly always so.
    Likely,
    /// The right size, not the right number.
    Rough,
}

/// Where the number comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// The board as it is drawn.
    Drawing,
    /// Figures from datasheets of its parts.
    Datasheet,
    /// What happened while the board ran with its firmware.
    Run,
    /// Computed from the drawing.
    Computed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Number {
    /// What it is: "narrowest track".
    pub what: String,
    pub value: f64,
    /// Empty for a plain number.
    pub unit: &'static str,
}

impl Number {
    /// Rounded to four digits: no number here is known better.
    pub fn new(what: impl Into<String>, value: f64, unit: &'static str) -> Self {
        let digits = if value == 0.0 || !value.is_finite() { 0 } else { 3 - value.abs().log10().floor() as i32 };
        let scale = 10f64.powi(digits.clamp(0, 9));
        Self { what: what.into(), value: (value * scale).round() / scale, unit }
    }
}

/// Where on the board. Coordinates are those of the board file, in millimetres.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    /// Copper layer or side, as the board file calls it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub layer: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<String>,
    /// The number at this place, in the unit of the remark.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
}

impl Place {
    pub fn at(point: Point) -> Self {
        let round = |value: f64| (value * 1000.0).round() / 1000.0;
        Self { x: round(point.x), y: round(point.y), ..Self::default() }
    }
}

/// "R12 and C3 at 103.2, 87.5 on F.Cu". Empty for a place that is nowhere.
impl std::fmt::Display for Place {
    fn fmt(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        let names = if self.parts.is_empty() { &self.nets } else { &self.parts };
        let mut words = vec![names.join(" and ")];
        // between two nets it matters which ones
        if !self.parts.is_empty() && self.nets.len() == 2 {
            words.push(format!("({})", self.nets.join(", ")));
        }
        if (self.x, self.y) != (0.0, 0.0) {
            words.push(format!("at {:.1}, {:.1}", self.x, self.y));
            if !self.layer.is_empty() {
                words.push("on".into());
            }
        }
        words.push(self.layer.clone());
        words.retain(|word| !word.is_empty());
        out.write_str(&words.join(" "))
    }
}

/// One point of the review.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Remark {
    /// Name of the rule, the same for every board.
    pub rule: &'static str,
    pub area: Area,
    pub verdict: Verdict,
    /// What it is about, in a few words.
    pub title: String,
    /// One plain sentence: why it matters here, or why it does not.
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<Number>,
    /// The number that decides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<Number>,
    /// What would improve it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub improve: Option<String>,
    pub sure: Sure,
    pub basis: Basis,
    /// Who says that the number counts.
    pub source: String,
    /// The worst places, worst first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<Place>,
    /// How many places there are in all.
    pub count: usize,
    /// How it stands to the limits of the maker, for remarks about making the board.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standing: Option<maker::Standing>,
}

/// More places than this are only counted.
pub const PLACES: usize = 12;

impl Remark {
    pub fn new(rule: &'static str, area: Area, verdict: Verdict, title: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            rule,
            area,
            verdict,
            title: title.into(),
            reason: reason.into(),
            found: None,
            counts: None,
            improve: None,
            sure: Sure::Certain,
            basis: Basis::Drawing,
            source: String::new(),
            places: Vec::new(),
            count: 0,
            standing: None,
        }
    }

    #[must_use]
    pub fn found(mut self, what: impl Into<String>, value: f64, unit: &'static str) -> Self {
        self.found = Some(Number::new(what, value, unit));
        self
    }

    #[must_use]
    pub fn counts(mut self, what: impl Into<String>, value: f64, unit: &'static str) -> Self {
        self.counts = Some(Number::new(what, value, unit));
        self
    }

    #[must_use]
    pub fn improve(mut self, how: impl Into<String>) -> Self {
        self.improve = Some(how.into());
        self
    }

    #[must_use]
    pub fn sure(mut self, sure: Sure, basis: Basis) -> Self {
        (self.sure, self.basis) = (sure, basis);
        self
    }

    #[must_use]
    pub fn source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    /// The point in a few words, with where it is worst: "narrowest gap between nets: 0.01 mm at U11.1 (SCL, SDA)".
    fn short(&self) -> String {
        // "Pads under the head of a screw: 2" needs no number here
        let is_count = |tail: &str| tail.chars().all(|c| c.is_ascii_digit());
        let title = self.title.rsplit_once(": ").filter(|(_, tail)| is_count(tail)).map_or(self.title.as_str(), |(head, _)| head);
        let mut letters = title.chars();
        // names of layers and parts keep their capitals
        let is_name = title.chars().nth(1).is_some_and(|c| c.is_uppercase() || c.is_ascii_digit());
        let small = letters.next().map_or_else(String::new, |first| first.to_lowercase().chain(letters).collect());
        let title = if is_name { title.to_owned() } else { small };
        let names = self.places.first().map(|place| if place.parts.is_empty() { &place.nets } else { &place.parts });
        let Some(names) = names.filter(|names| !names.is_empty() && !names.iter().any(|name| self.title.contains(name.as_str())))
        else {
            return title;
        };
        let nets = self
            .places
            .first()
            .filter(|place| !place.parts.is_empty() && place.nets.len() == 2)
            .map(|place| place.nets.join(", "));
        let nets = nets.map_or_else(String::new, |nets| format!(" ({nets})"));
        format!("{title} at {}{nets}", names.join(" and "))
    }

    /// `places` with the worst first.
    #[must_use]
    pub fn places(mut self, mut places: Vec<Place>) -> Self {
        self.count = places.len();
        places.truncate(PLACES);
        self.places = places;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Ready,
    /// Nothing speaks against it, but parts take currents that nobody knows.
    Unsure,
    WithRisks,
    DoNotOrder,
    /// Only some areas were looked at, and nothing there stops an order: no verdict on the board.
    Partial,
}

impl Decision {
    pub fn title(self) -> &'static str {
        match self {
            Self::Ready => "Ready to order",
            Self::Unsure => "No fault found, but not all could be judged",
            Self::WithRisks => "Can be ordered, with these risks",
            Self::DoNotOrder => "Do not order it like this",
            Self::Partial => "Only a part was looked at",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Review {
    pub board: String,
    pub maker: String,
    pub decision: Decision,
    /// The decision with what it rests on, in one line.
    pub headline: String,
    pub facts: Facts,
    /// Worst first, then in the order of the areas.
    pub remarks: Vec<Remark>,
    /// What the files do not say, and what was taken instead.
    pub assumed: Vec<String>,
    /// What this review does not judge.
    pub not_judged: Vec<String>,
    /// Currents that nobody knows, with what the copper to them can carry.
    pub open: Vec<Open>,
    /// The currents that were counted at each supply.
    pub counted: Vec<Counted>,
    /// Those that somebody has stated.
    pub stated: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Facts {
    pub width_mm: f64,
    pub height_mm: f64,
    pub layers: usize,
    pub thickness_mm: f64,
    pub parts: usize,
    pub nets: usize,
    pub vias: usize,
}

/// A set of rules with the areas that it is about.
type Rules<'r> = (&'r [Area], &'r (dyn Fn(&numbers::Numbers, &mut Vec<Remark>) + Sync));

/// What to look at.
#[derive(Debug, Clone, Default)]
pub struct Wish {
    /// Only these areas; all if empty.
    pub areas: Vec<Area>,
}

/// Looks at everything and judges the board as a whole.
pub fn review(board: &Board, maker: &Maker, wish: &Wish) -> Review {
    let wants = |area: Area| wish.areas.is_empty() || wish.areas.contains(&area);
    let any = |areas: &[Area]| areas.iter().any(|area| wants(*area));
    let copper = physics::Copper::new(&board.layout);
    let lines = physics::line::Lines::new(&copper);
    let shared = numbers::Shared::default();
    let numbers = || numbers::Numbers::new(board, &lines, &copper, &shared);
    let made = |_: &numbers::Numbers, out: &mut Vec<Remark>| making::look(board, maker, out);
    let drawn = |_: &numbers::Numbers, out: &mut Vec<Remark>| {
        folklore::look(board, out);
        mechanics::look(board, out);
        protection::look(board, out);
        supplies::look(board, out);
        radio::look(board, out);
    };
    // the longest piece of all, and others wait for it: begun before anything else
    let ground = |numbers: &numbers::Numbers, _: &mut Vec<Remark>| _ = numbers.supplies();
    // Most of these solve the copper for their question, which takes a while on large boards, so they do it at the same time. Within a group one
    // may ask what those before it have said.
    let groups: [&[Rules]; 10] = [
        &[(&[Area::Supplies], &ground)],
        &[(&[Area::Making, Area::Assembly], &made)],
        &[(&Area::ALL, &drawn)],
        &[(&[Area::Heat], &heat::look)],
        &[
            (&[Area::Supplies], &needs::look),
            (&[Area::Supplies], &decoupling::look),
            (&[Area::Supplies], &advice::supplies),
            (&[Area::Supplies], &converters::look),
        ],
        &[(&[Area::Signals], &signals::look), (&[Area::Signals], &buses::look), (&[Area::Signals], &advice::signals)],
        &[(&[Area::Signals, Area::Analog], &coupling::look)],
        &[(&[Area::Radiation], &returns::look), (&[Area::Radiation, Area::Crystals], &advice::radiation)],
        &[(&[Area::Crystals], &crystals::look)],
        &[(&[Area::Radio], &coils::look)],
    ];
    let found = host::thread::each(&groups, |rules| {
        let (numbers, mut remarks) = (numbers(), Vec::new());
        for (_, look) in rules.iter().filter(|(areas, _)| any(areas)) {
            look(&numbers, &mut remarks);
        }
        (remarks, numbers.left_open())
    });
    let (remarks, silent): (Vec<_>, Vec<_>) = found.into_iter().unzip();
    let mut remarks: Vec<Remark> = remarks.into_iter().flatten().collect();
    let numbers = numbers();
    let open = if any(&[Area::Heat, Area::Supplies]) { numbers.open() } else { Vec::new() };
    evidence::apply(&numbers, &open, &mut remarks);
    evidence::faults(board, &mut remarks);
    remarks.retain(|remark| wants(remark.area));
    remarks.sort_by_key(|remark| (remark.verdict, remark.area));
    Review {
        board: board.name.clone(),
        maker: maker.name.clone(),
        decision: decide(board, &remarks, &open, wish),
        headline: headline(board, &remarks, &open, wish),
        facts: board.facts(),
        remarks,
        assumed: board
            .assumed
            .iter()
            .cloned()
            .chain(copper.assumed().iter().map(|own| format!("{}: {} ({})", own.what, own.taken, own.why)))
            .collect(),
        not_judged: open_currents(&open).into_iter().chain(silent.into_iter().flatten()).chain(not_judged(board, wish)).collect(),
        open,
        counted: if any(&[Area::Heat, Area::Supplies]) { numbers.counted() } else { Vec::new() },
        stated: board.stated.clone(),
    }
}

/// What one maker says to a board, for a table of all of them.
#[derive(Debug, Clone, Serialize)]
pub struct Offer {
    pub maker: String,
    pub says: &'static str,
    pub cannot: Vec<String>,
    /// He looks at it or asks first.
    pub asks_first: Vec<String>,
    pub at_your_risk: Vec<String>,
    pub costs_extra: Vec<String>,
}

/// Who can make this board, those with the fewest obstacles first.
pub fn offers(board: &Board, makers: &[Maker]) -> Vec<Offer> {
    let of = |maker: &Maker| {
        let mut remarks = Vec::new();
        making::look(board, maker, &mut remarks);
        let titles = |standing: maker::Standing| -> Vec<String> {
            remarks.iter().filter(|remark| remark.standing == Some(standing)).map(Remark::short).collect()
        };
        let [cannot, asks_first, at_your_risk, costs_extra] =
            [maker::Standing::Refused, maker::Standing::Asks, maker::Standing::Risky, maker::Standing::Extra].map(titles);
        let says = if !cannot.is_empty() {
            "does not make it like this"
        } else if !at_your_risk.is_empty() {
            "makes it at your risk"
        } else if !asks_first.is_empty() {
            "asks first"
        } else if !costs_extra.is_empty() {
            "makes it, with extra cost"
        } else {
            "makes it"
        };
        Offer { maker: maker.name.clone(), says, cannot, asks_first, at_your_risk, costs_extra }
    };
    let mut offers: Vec<Offer> = makers.iter().map(of).collect();
    offers.sort_by_key(|offer| (offer.cannot.len(), offer.at_your_risk.len(), offer.asks_first.len(), offer.costs_extra.len()));
    offers
}

/// "Do not order it like this: narrowest gap between nets: 0.01 mm at U11.1 (SCL, SDA)".
fn headline(board: &Board, remarks: &[Remark], open: &[Open], wish: &Wish) -> String {
    /// More are read below.
    const NAMED: usize = 3;
    let decision = decide(board, remarks, open, wish);
    let wanted = if decision == Decision::DoNotOrder { Verdict::Serious } else { Verdict::Worth };
    let own: Vec<&Remark> = remarks.iter().filter(|remark| remark.verdict == wanted).collect();
    let mut points: Vec<String> = own.iter().take(NAMED).map(|remark| remark.short()).collect();
    if own.len() > NAMED {
        points.push(format!("{} more", own.len() - NAMED));
    }
    if decision == Decision::Partial {
        let areas: Vec<String> = wish.areas.iter().map(|area| area.title().to_lowercase()).collect();
        let found = if points.is_empty() { "nothing there needs a change".to_owned() } else { points.join("; ") };
        return format!("Only looked at {}: {found}", areas.join(", "));
    }
    if decision == Decision::Unsure {
        if !open.iter().any(|own| !own.is_plug) {
            return format!("{}: nothing supplied the board when it was tried", decision.title());
        }
        let parts = few(open.iter().filter(|own| !own.is_plug && !own.passes_on).map(|own| own.part.clone()).collect());
        return format!("{}: nobody knows the current of {parts}", decision.title());
    }
    if points.is_empty() { decision.title().to_owned() } else { format!("{}: {}", decision.title(), points.join("; ")) }
}

/// Whether the board has been switched on. One without a chip need not be.
fn was_tried(board: &Board) -> bool {
    let has_chips = || board.fitted().any(|(index, _)| board.circuit.classes[index].is_chip());
    board.run.as_ref().is_some_and(|run| run.has_supply) || !has_chips()
}

fn decide(board: &Board, remarks: &[Remark], open: &[Open], wish: &Wish) -> Decision {
    // a rough number alone does not stop an order
    if remarks.iter().any(|remark| remark.verdict == Verdict::Serious && remark.sure < Sure::Rough) {
        Decision::DoNotOrder
    } else if !wish.areas.is_empty() {
        Decision::Partial
    } else if remarks.iter().any(|remark| remark.verdict <= Verdict::Worth) {
        Decision::WithRisks
    } else if open.iter().any(|own| !own.is_plug) || !was_tried(board) {
        Decision::Unsure
    } else {
        Decision::Ready
    }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// The first few of them, and how many more.
fn few(mut names: Vec<String>) -> String {
    const NAMED: usize = 5;
    names.sort_unstable();
    names.dedup();
    let rest = names.len().saturating_sub(NAMED);
    names.truncate(NAMED);
    if rest > 0 { format!("{} and {rest} more", names.join(", ")) } else { names.join(", ") }
}

/// What cannot be said because nobody knows what some parts take, and what would settle it.
fn open_currents(open: &[Open]) -> Vec<String> {
    let nets = |own: &[&Open]| few(own.iter().map(|one| one.net.clone()).collect());
    let (plugs, chips): (Vec<&Open>, Vec<&Open>) = open.iter().partition(|own| own.is_plug);
    // what a regulator passes on is known as soon as they are
    let roots: Vec<&Open> = chips.iter().copied().filter(|own| !own.passes_on).collect();
    let mut lines = Vec::new();
    if !chips.is_empty() {
        let name = |one: &&Open| if one.value.is_empty() { one.part.clone() } else { format!("{} ({})", one.part, one.value) };
        lines.push(format!(
            "whether the copper of {} stays cool and keeps the voltage, and which capacitors there are needed, because nobody knows what these parts take: {}. State \
             it (--amps \"{}=1.5\"), or add the parts to the library",
            nets(&chips),
            few(roots.iter().map(name).collect()),
            roots.first().or(chips.first()).map_or_else(String::new, |own| format!("{}:{}", own.part, own.net))
        ));
    }
    if !plugs.is_empty() {
        let parts = few(plugs.iter().map(|one| one.part.clone()).collect());
        lines.push(format!("what is plugged into {parts} and takes its current from {}", nets(&plugs)));
    }
    lines
}

/// What the rules leave out is named, so that silence is not taken for praise.
fn not_judged(board: &Board, wish: &Wish) -> Vec<String> {
    let mut open = Vec::new();
    let has_field = board.run.as_ref().is_some_and(|run| run.with_programs && run.seen.is_some());
    if !has_field && (wish.areas.is_empty() || wish.areas.contains(&Area::Radiation)) {
        open.push(
            "how much the board and its cables radiate: that depends on what it does; the running simulation shows it".to_owned(),
        );
    }
    if !wish.areas.is_empty() {
        let areas: Vec<String> =
            Area::ALL.into_iter().filter(|area| !wish.areas.contains(area)).map(|area| area.title().to_lowercase()).collect();
        open.push(format!("whether the board can be ordered: this review left out {}", areas.join(", ")));
    }
    if wish.areas.is_empty() {
        open.push(
            "what the board is for: loads and cables that are not plugged in, the case around it, laws it has to meet".to_owned(),
        );
    }
    let wants = |area: Area| wish.areas.is_empty() || wish.areas.contains(&area);
    let radios = radio::unknown(board);
    if wants(Area::Radio) && !radios.is_empty() {
        open.push(format!(
            "whether these antennas have the room that they need, because their footprints do not mark it: {}",
            few(radios)
        ));
    }
    let volts = protection::unknown_volts(board);
    if wants(Area::Voltage) && !volts.is_empty() {
        open.push(format!("the distance to copper whose voltage nobody knows: {}", few(volts)));
    }
    if !was_tried(board) {
        open.push("whether the board starts: nothing supplied it when it was tried".to_owned());
    }
    if board.run.as_ref().is_none_or(|run| !run.with_programs) {
        open.push(
            "what its programs do: without them the currents are figures and guesses, and the clocks are taken from names"
                .to_owned(),
        );
    }
    open
}

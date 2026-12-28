//! What `BoardSim` knows about parts.
//!
//! The top-level `library/` folder has a folder per part or family with a `part.toml`: how to recognise it, its pads, its
//! datasheet and the figures taken from it, how far to trust it, and which model simulates it. Nothing of that is in the
//! program: the files are read when a board is loaded, and only the entries that the board needs are read in full.
//! A user's own folder and a `library/` beside a board add entries or replace those of the same name.
//! DESIGN.md, "Parts library", describes the format.
mod check;
mod crates;
mod draft;
mod entry;
mod figures;
mod finder;
mod head;
pub mod logic;
pub mod models;
mod new;
pub mod pattern;
mod quote;
mod sha256;
mod sheets;
mod store;
mod verify;
mod words;

pub use board::Model;
pub use crates::{Example, write as new_crate};
pub use draft::Draft;
pub use entry::{Cell, Cite, Condition, Datasheet, Entry, Figure, Inside, Kind, Match, Package, Rule, Trust, ValueOf};
pub use figures::Figures;
pub use head::{Head, Problem};
pub use new::{Fit, Pad, Unknown, Wanted, file_of as entry_file, fit, roles, write as new_entry};
pub use sheets::State;
pub use store::{PART, Shelf};
pub use verify::{Fact, Verdict, Verified, Verifier};

use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug)]
pub struct Library {
    /// Sorted by category and id.
    items: Vec<Item>,
    /// Every `[[match]]` of every entry. The first one that fits wins, so real parts come before generic symbols.
    ways: Vec<Way>,
    finder: finder::Finder,
}

#[derive(Debug)]
struct Item {
    head: Head,
    entry: OnceLock<Result<Entry, Problem>>,
}

/// One way to recognise a part. `Library::rule` tells what the part is then.
#[derive(Debug)]
pub struct Way {
    item: usize,
    number: usize,
    rule: OnceLock<Result<Rule, Problem>>,
}

impl Library {
    /// The library that comes with the program, as it was when somebody asked first.
    pub fn built_in() -> Result<&'static Self, String> {
        static BUILT_IN: OnceLock<Result<Library, String>> = OnceLock::new();
        BUILT_IN.get_or_init(|| Self::open(&[])).as_ref().map_err(Clone::clone)
    }

    /// The library that comes with the program and these folders. An entry replaces one with the same id in a folder before
    /// it. An entry with a mistake is no reason to give up: see `problems`.
    ///
    /// A library that is not there is an error, however: without it every part would only look like an unknown one.
    pub fn open(more: &[Shelf]) -> Result<Self, String> {
        Self::open_from(loader::library_folder(), more)
    }

    fn open_from(own: Option<PathBuf>, more: &[Shelf]) -> Result<Self, String> {
        let hint = "It is the folder `library` beside the program; BOARDSIM_HOME can name another folder that has it";
        let own = own.ok_or_else(|| format!("the parts library of BoardSim is not there. {hint}"))?;
        let mut all: BTreeMap<String, Head> = BTreeMap::new();
        for shelf in [Shelf { folder: own, user: false, index: true }].iter().chain(more) {
            let mut here: BTreeMap<String, Head> = BTreeMap::new();
            for head in store::heads(shelf)? {
                if let Some(first) = here.get_mut(&head.id) {
                    let message = format!("has the same name as {}", head.file);
                    first.problem.get_or_insert(Problem { file: first.file.clone(), message, ..Problem::default() });
                } else {
                    here.insert(head.id.clone(), head);
                }
            }
            if !shelf.user && here.values().all(|head| head.problem.is_some()) {
                let first = here.values().find_map(|head| head.problem.as_ref()).map(|problem| format!(", {problem}"));
                let first = first.unwrap_or_default();
                return Err(format!("the parts library {} has no entry that can be used{first}. {hint}", shelf.folder.display()));
            }
            all.extend(here);
        }
        Ok(Self::new(all.into_values().collect()))
    }

    /// Where a user's own entries are: `~/.config/boardsim/library`, then the folders in `$BOARDSIM_LIBRARY`, separated like
    /// those in a PATH, then `library/` in the folder of a board.
    pub fn users(board: Option<&Path>) -> Vec<Shelf> {
        let shelf = |folder, index| Shelf { folder, user: true, index };
        let own = loader::user_folders().into_iter().map(|folder| shelf(folder, true));
        let beside = board.map(|board| shelf(board.join("library"), false));
        own.chain(beside).filter(|shelf| host::fs::is_dir(&shelf.folder)).collect()
    }

    fn new(mut heads: Vec<Head>) -> Self {
        heads.sort_by(|a, b| (&a.category, &a.id).cmp(&(&b.category, &b.id)));
        let mut order: Vec<usize> = (0..heads.len()).collect();
        order.sort_by_key(|index| (heads[*index].rank, !heads[*index].user, *index));
        let ways = |item: usize| (0..heads[item].when.len()).map(move |number| Way { item, number, rule: OnceLock::new() });
        let ways: Vec<Way> = order.into_iter().flat_map(ways).collect();
        let mut finder = finder::Finder::default();
        for (number, way) in ways.iter().enumerate() {
            finder.add(number, &heads[way.item].when[way.number]);
        }
        Self { ways, finder, items: heads.into_iter().map(|head| Item { head, entry: OnceLock::new() }).collect() }
    }

    /// Everything there is, sorted by category and id.
    pub fn heads(&self) -> impl Iterator<Item = &Head> {
        self.items.iter().map(|item| &item.head)
    }
    pub fn head(&self, id: &str) -> Option<&Head> {
        self.heads().find(|head| head.id == id)
    }
    /// The entries that cannot be used, and why.
    pub fn problems(&self) -> impl Iterator<Item = &Problem> {
        self.heads().filter_map(|head| head.problem.as_ref())
    }
    /// All of an entry, `None` if there is no such entry or it has a mistake.
    pub fn entry(&self, id: &str) -> Option<&Entry> {
        let index = self.items.iter().position(|item| item.head.id == id)?;
        self.full(index).ok()
    }
    /// All entries in full, which takes time.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        (0..self.items.len()).filter_map(|index| self.full(index).ok())
    }
    /// The entry with the figures of a plug or chip that is only known by its model.
    pub fn of_model(&self, model: &str) -> Option<&Entry> {
        let index = self.items.iter().position(|item| item.head.model == model && !item.head.generic)?;
        self.full(index).ok()
    }
    /// The entry with the figures of a logic family, e.g. "HC".
    pub fn family(&self, name: &str) -> Option<&Entry> {
        let index = self.items.iter().position(|item| !item.head.family.is_empty() && item.head.family == name)?;
        self.full(index).ok()
    }

    /// What to try on a component, in this order. `texts` are those that may hold its part number.
    pub fn ways<'a>(&self, texts: impl Iterator<Item = &'a str>) -> impl Iterator<Item = &Way> {
        self.finder.candidates(texts).into_iter().map(|number| &self.ways[number])
    }
    /// Any one of these must fit.
    pub fn when(&self, way: &Way) -> &[Condition] {
        &self.items[way.item].head.when[way.number]
    }
    /// The entry that a way leads to.
    pub fn head_of(&self, way: &Way) -> &Head {
        &self.items[way.item].head
    }
    /// What a part is that is recognised in this way. Now its model is needed, and the entry is held against it.
    pub fn rule<'a>(&self, way: &'a Way) -> Result<&'a Rule, &'a Problem> {
        let resolve = || {
            let entry = self.full(way.item).map_err(Clone::clone)?;
            let own = entry.matches.get(way.number).ok_or_else(|| self.changed(way.item))?;
            let rule = entry.resolve(own);
            if loader::loaded(&rule.model).is_none() && models::need(&rule.model).is_ok() {
                // it was not at hand when the entry was read
                self.items[way.item].head.read()?;
            }
            Ok(rule)
        };
        way.rule.get_or_init(resolve).as_ref()
    }
    /// Every rule in full with its entry, which takes time.
    pub fn rules(&self) -> impl Iterator<Item = (&Entry, &Rule)> {
        self.ways.iter().filter_map(|way| Some((self.full(way.item).ok()?, self.rule(way).ok()?)))
    }

    fn full(&self, index: usize) -> Result<&Entry, &Problem> {
        let item = &self.items[index];
        item.entry.get_or_init(|| item.head.read()).as_ref()
    }
    fn changed(&self, index: usize) -> Problem {
        Problem { file: self.items[index].head.file.clone(), message: "was changed just now".to_owned(), ..Problem::default() }
    }

    /// A part by the name of its entry, or by a part number whatever its package and pins are.
    pub fn part(&self, name: &str) -> Option<(&Entry, Rule, pattern::Captures)> {
        if let Some(index) = self.items.iter().position(|item| item.head.id.eq_ignore_ascii_case(name)) {
            // as the entry describes it, without what is different in some version
            let entry = self.full(index).ok()?;
            return Some((entry, entry.resolve(&Match::default()), Vec::new()));
        }
        let read = |condition: &Condition| condition.id.iter().find_map(|id| pattern::matches(id, name));
        let mut numbered = self.ways.iter().filter(|way| !self.head_of(way).generic);
        let (way, captures) = numbered.find_map(|way| Some((way, self.when(way).iter().find_map(read)?)))?;
        Some((self.full(way.item).ok()?, self.rule(way).ok()?.clone(), captures))
    }

    /// All params of a part recognised by this rule: the figures of its entry, those of its logic family, and what the
    /// part number says.
    pub fn params(&self, rule: &Rule, captures: &pattern::Captures) -> Map<String, Value> {
        let mut params = rule.params.clone();
        let family = captures.iter().find(|(name, _)| name == "family").and_then(|(_, value)| value.as_str());
        let family = family.and_then(|name| self.family(name));
        for (name, value) in family.map(Entry::defaults).into_iter().flatten() {
            params.entry(name).or_insert(value);
        }
        for (name, value) in captures {
            match value.as_f64() {
                Some(mhz) if name == "mhz" => params.insert("hz".to_owned(), (mhz * 1e6).into()),
                // "ECS-250-20": 25.0 MHz
                Some(tenths) if name == "mhz_tenths" => params.insert("hz".to_owned(), (tenths * 1e5).into()),
                _ => params.insert(name.clone(), value.clone()),
            };
        }
        params
    }

    /// The params of a logic chip by its part number, for whoever has no netlist.
    pub fn logic(&self, part: &str) -> Option<Map<String, Value>> {
        let fits = |way: &Way| self.when(way).iter().find_map(|condition| logic::matches(&condition.logic, part));
        self.ways.iter().find_map(|way| {
            let captures = fits(way)?;
            Some(self.params(self.rule(way).ok()?, &captures))
        })
    }

    /// By id, name or part number ("bmp280", "SN74HC595PW"), else whatever mentions the text.
    pub fn search(&self, text: &str) -> Vec<&Head> {
        let text = text.trim();
        let same = |other: &str| other.eq_ignore_ascii_case(text);
        let exact = |entry: &&Head| {
            same(&entry.id)
                || same(&entry.name)
                || same(&entry.family)
                || entry.parts.iter().chain(&entry.lcsc).any(|part| same(part))
        };
        let covers = |entry: &&Head| {
            !entry.generic
                && entry.when.iter().flatten().any(|condition| {
                    condition.id.iter().any(|p| pattern::matches(p, text).is_some())
                        || logic::matches(&condition.logic, text).is_some()
                })
        };
        let asked = words::asked(text);
        let mentions = |entry: &&Head| {
            let texts = [&entry.id, &entry.name, &entry.description, &entry.manufacturer, &entry.category, &entry.model];
            words::fit(&asked, &texts.map(|text| text.to_lowercase()).join(" "))
        };
        for found in [&exact as &dyn Fn(&&Head) -> bool, &covers, &mentions] {
            let entries: Vec<&Head> = self.heads().filter(|entry| found(entry)).collect();
            if !entries.is_empty() && !text.is_empty() {
                return entries;
            }
        }
        Vec::new()
    }
}

impl Head {
    /// The whole entry, checked against its model if that is at hand.
    fn read(&self) -> Result<Entry, Problem> {
        if let Some(problem) = &self.problem {
            return Err(problem.clone());
        }
        let text = host::fs::read_to_string(&self.path).map_err(|error| Problem {
            file: self.file.clone(),
            message: format!("cannot be read: {error}"),
            ..Problem::default()
        })?;
        let inside = format!("{}/{}", self.category, self.id);
        read(&inside, &self.file, &text, self.user).map_err(|head| head.problem.unwrap_or_default())
    }
}

/// `inside` is the path in the library, "sensors/bmp280", `file` the one to show. An entry with a mistake gives at least the
/// head, so that its part is recognised.
fn read(inside: &str, file: &str, text: &str, user: bool) -> Result<Entry, Box<Head>> {
    let mut entry = Entry::parse(text, file).map_err(|problem| Box::new(Head { user, ..Head::broken(inside, problem) }))?;
    let (category, id) = head::split(inside);
    (entry.category, entry.id, entry.file, entry.user) = (category.to_owned(), id.to_owned(), file.to_owned(), user);
    match problems(&entry, text).into_iter().next() {
        Some(problem) => Err(Box::new(Head { problem: Some(problem), ..Head::of(&entry) })),
        None => Ok(entry),
    }
}

impl Entry {
    /// Only as it is written; `file` is the one to show.
    fn parse(text: &str, file: &str) -> Result<Self, Problem> {
        toml::from_str(text).map_err(|error| {
            let line = error.span().map_or(0, |span| line_at(text, span.start));
            Problem { file: file.to_owned(), line, field: String::new(), message: error.message().to_owned() }
        })
    }
}

/// Every mistake in an entry, for whoever writes one.
fn problems(entry: &Entry, text: &str) -> Vec<Problem> {
    let place = |found: check::Problem| Problem {
        file: entry.file.clone(),
        line: found.line_in(text),
        field: found.field(),
        message: found.message,
    };
    check::problems(entry, text).into_iter().map(place).collect()
}

pub(crate) fn line_at(text: &str, offset: usize) -> usize {
    1 + text.as_bytes().iter().take(offset).filter(|byte| **byte == b'\n').count()
}

#[cfg(test)]
mod tests;

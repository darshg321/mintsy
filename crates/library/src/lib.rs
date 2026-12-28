//! What `BoardSim` knows about parts.
//!
//! The top-level `library/` folder has one TOML file per part or family: how to recognise it, its pads, its datasheet
//! and the figures taken from it, how far to trust it, and which model simulates it. The files are built into the
//! binary; a user's own folder adds entries or replaces built-in ones when the program starts.
//! DESIGN.md, "Parts library", describes the format.
mod bus_chips;
mod check;
mod entry;
mod figures;
pub mod logic;
pub mod models;
pub mod pattern;

pub use entry::{Cell, Condition, Datasheet, Entry, Figure, Kind, Match, Package, Rule, Trust, ValueOf};
pub use figures::Figures;

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/files.rs"));

#[derive(Debug, Clone, Default)]
pub struct Library {
    entries: Vec<Entry>,
    /// Every `[[match]]` of every entry. The first one that fits wins, so real parts come before generic symbols.
    rules: Vec<Rule>,
}

impl Library {
    /// The entries in the binary. A test makes sure that they load.
    pub fn built_in() -> Result<&'static Self, String> {
        static BUILT_IN: OnceLock<Result<Library, String>> = OnceLock::new();
        let load = || {
            let mut entries = Vec::with_capacity(FILES.len());
            for (path, text) in FILES {
                entries.push(read(path, &format!("library/{path}"), text, false)?);
            }
            Self::new(entries)
        };
        BUILT_IN.get_or_init(load).as_ref().map_err(Clone::clone)
    }

    /// The built-in entries and those in these folders. An entry with the id of a built-in one replaces it, and a later
    /// folder beats an earlier one. The error names file, line and field.
    pub fn open(folders: &[PathBuf]) -> Result<Self, String> {
        let mut library = Self::built_in()?.clone();
        if folders.is_empty() {
            return Ok(library);
        }
        for folder in folders {
            for file in files_in(folder)? {
                let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
                let inside = file.strip_prefix(folder).unwrap_or(&file).to_string_lossy().replace('\\', "/");
                let entry = read(&inside, &file.display().to_string(), &text, true)?;
                library.entries.retain(|old| old.id != entry.id);
                library.entries.push(entry);
            }
        }
        Self::new(library.entries)
    }

    /// Where a user's own entries are: `$BOARDSIM_LIBRARY` (several folders, separated like a PATH), else
    /// `~/.config/boardsim/library` if there is one.
    pub fn user_folders() -> Vec<PathBuf> {
        if let Some(folders) = std::env::var_os("BOARDSIM_LIBRARY") {
            return std::env::split_paths(&folders).filter(|folder| !folder.as_os_str().is_empty()).collect();
        }
        let standard = std::env::home_dir().map(|home| home.join(".config/boardsim/library"));
        standard.into_iter().filter(|folder| folder.is_dir()).collect()
    }

    fn new(mut entries: Vec<Entry>) -> Result<Self, String> {
        entries.sort_by(|a, b| (&a.category, &a.id).cmp(&(&b.category, &b.id)));
        if let Some(pair) = entries.windows(2).find(|pair| pair[0].id == pair[1].id) {
            return Err(format!("{} and {} have the same name", pair[0].file, pair[1].file));
        }
        let mut order: Vec<usize> = (0..entries.len()).collect();
        order.sort_by_key(|index| (entries[*index].rank, !entries[*index].user, *index));
        let rules = order.iter().flat_map(|index| {
            let entry = &entries[*index];
            entry.matches.iter().map(|own| entry.resolve(own, *index)).collect::<Vec<_>>()
        });
        let rules = rules.collect();
        Ok(Self { entries, rules })
    }

    /// Sorted by category and id.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    /// What to try on a component, in this order.
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }
    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }
    /// The entry with the figures of a logic family, e.g. "HC".
    pub fn family(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| !entry.family.is_empty() && entry.family == name)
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
                _ => params.insert(name.clone(), value.clone()),
            };
        }
        params
    }

    /// The params of a logic chip by its part number, for whoever has no netlist.
    pub fn logic(&self, part: &str) -> Option<Map<String, Value>> {
        let fits = |rule: &Rule| rule.when.iter().find_map(|condition| logic::matches(&condition.logic, part));
        self.rules.iter().find_map(|rule| fits(rule).map(|captures| self.params(rule, &captures)))
    }

    /// By id, name or part number ("bmp280", "SN74HC595PW"), else whatever mentions the text.
    pub fn search(&self, text: &str) -> Vec<&Entry> {
        let text = text.trim();
        let same = |other: &str| other.eq_ignore_ascii_case(text);
        let exact = |entry: &&Entry| {
            same(&entry.id)
                || same(&entry.name)
                || same(&entry.family)
                || entry.parts.iter().chain(&entry.lcsc).any(|part| same(part))
        };
        let covers = |entry: &&Entry| {
            let conditions = entry.matches.iter().flat_map(|own| &own.when);
            !entry.generic
                && conditions.into_iter().any(|condition| {
                    condition.id.iter().any(|p| pattern::matches(p, text).is_some())
                        || logic::matches(&condition.logic, text).is_some()
                })
        };
        let lower = text.to_ascii_lowercase();
        let mentions = |entry: &&Entry| {
            [&entry.id, &entry.name, &entry.description, &entry.manufacturer]
                .iter()
                .any(|t| t.to_ascii_lowercase().contains(&lower))
        };
        for found in [&exact as &dyn Fn(&&Entry) -> bool, &covers, &mentions] {
            let entries: Vec<&Entry> = self.entries.iter().filter(|entry| found(entry)).collect();
            if !entries.is_empty() && !text.is_empty() {
                return entries;
            }
        }
        Vec::new()
    }
}

/// `inside` is the path below the library folder, `file` the one to show.
fn read(inside: &str, file: &str, text: &str, user: bool) -> Result<Entry, String> {
    // toml's own message has the line, the column and a picture of the spot
    let mut entry: Entry = toml::from_str(text).map_err(|error| format!("{file}: {error}"))?;
    let (category, name) = inside.rsplit_once('/').unwrap_or(("user", inside));
    name.trim_end_matches(".toml").clone_into(&mut entry.id);
    (entry.category, entry.file, entry.user) = (category.to_owned(), file.to_owned(), user);
    match check::problem(&entry) {
        Some(problem) => Err(format!("{file}:{}: {}: {}", problem.line_in(text), problem.field(), problem.message)),
        None => Ok(entry),
    }
}

/// Every `.toml` below a folder, sorted.
fn files_in(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    let mut waiting = vec![folder.to_owned()];
    while let Some(folder) = waiting.pop() {
        let items =
            std::fs::read_dir(&folder).map_err(|e| format!("cannot read the library folder {}: {e}", folder.display()))?;
        for item in items.flatten() {
            let path = item.path();
            if item.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if path.is_dir() {
                waiting.push(path);
            } else if path.extension().is_some_and(|extension| extension == "toml") {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
mod tests;

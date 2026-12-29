//! Compares an entry with its datasheet as far as a program can: the document is there and is the right one, what the entry
//! quotes stands on the page it names, and the value is the one in the quote. It never says that something is right which it
//! could not read: that is "to be checked by eye".
use crate::entry::{Cite, Datasheet, Entry, Figure, Package};
use crate::pattern;
use crate::quote::{Says, compare, compare_pads, is_on, plain};
use crate::sheets::{State, text_of};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Document, page, quote and value agree.
    Agrees,
    /// Somebody has to look: `why` says at what.
    ByEye,
    /// The entry does not say where it is from.
    NotCited,
    Wrong,
}

/// A figure, pinout or table of an entry.
#[derive(Debug, Clone, Serialize)]
pub struct Fact {
    /// "`rules.supply_vdd`"
    pub what: String,
    pub verdict: Verdict,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Verified {
    pub entry: String,
    /// Who has compared the entry with its documents, and when.
    pub checked: String,
    /// Documents that are missing or not the right ones.
    pub documents: Vec<String>,
    pub facts: Vec<Fact>,
}

impl Verified {
    pub fn count(&self, verdict: Verdict) -> usize {
        self.facts.iter().filter(|fact| fact.verdict == verdict).count()
    }
    /// Nothing is wrong and everything is cited. What is to be checked by eye is still to be checked.
    pub fn passed(&self) -> bool {
        self.documents.is_empty() && self.facts.iter().all(|fact| fact.verdict <= Verdict::ByEye)
    }
}

/// "~CS" for CS. Signs count: V+ is not V-.
fn is_name(role: &str, word: &str) -> bool {
    let letters = |text: &str| {
        let kept = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-');
        text.chars().map(|c| if matches!(c, '\u{2013}' | '\u{2212}') { '-' } else { c }).filter(kept).collect::<String>()
    };
    letters(role).eq_ignore_ascii_case(&letters(word)) || (role == "GND" && word.eq_ignore_ascii_case("ground"))
}

/// Reads each page of each document once.
#[derive(Default)]
pub struct Verifier {
    states: HashMap<(PathBuf, String), State>,
    pages: HashMap<(PathBuf, u32), Result<[String; 2], String>>,
}

impl Verifier {
    /// `roots`: the library folders to look for documents in.
    pub fn verify(&mut self, entry: &Entry, roots: &[PathBuf]) -> Verified {
        let mut documents = Vec::new();
        for sheet in entry.datasheet.iter().filter(|sheet| sheet.title != crate::check::OPEN) {
            let path = sheet.path_in(roots);
            match self.state(sheet, &path) {
                State::Right => {}
                State::Missing => documents.push(format!("{} is not on this computer: `parts fetch {}`", sheet.title, entry.id)),
                State::Other(_) if sheet.sha256.is_empty() => {
                    documents.push(format!("{} has no sha256 in the entry", sheet.title));
                }
                State::Other(hash) => {
                    documents
                        .push(format!("{} is not the file the entry was written from: it has the sha256 {hash}", path.display()));
                }
            }
        }
        let mut facts = Vec::new();
        let mut part =
            |at: &str, rules: &BTreeMap<String, Figure>, packages: &[Package], functions: &BTreeMap<String, Vec<String>>| {
                for (name, figure) in rules {
                    let judge = |quotes: &[String]| compare(name, &figure.value, quotes);
                    facts.push(self.fact(entry, roots, format!("{at}rules.{name}"), &figure.cite(), &judge));
                }
                for (number, package) in packages.iter().enumerate() {
                    // a chip with one gate calls its pins A, B and Y, and the model calls them 1A, 1B and 1Y
                    let one_gate = !package.pads.values().any(|role| role.starts_with('2'));
                    let names = |role: &str, word: &str| {
                        is_name(role, word)
                            || (one_gate && role.strip_prefix('1').is_some_and(|gate| is_name(gate, word)))
                            || functions.get(role).into_iter().flatten().any(|name| pattern::matches(name, word).is_some())
                    };
                    let judge = |quotes: &[String]| compare_pads(&package.pads, &names, quotes);
                    facts.push(self.fact(entry, roots, format!("{at}package[{number}]"), &package.cite(), &judge));
                }
            };
        part("", &entry.rules, &entry.package, &entry.functions);
        for (number, own) in entry.matches.iter().enumerate() {
            let mut functions = entry.functions.clone();
            functions.extend(own.functions.clone());
            part(&format!("match[{number}]."), &own.rules, &own.package, &functions);
        }
        let own = |(number, own): (usize, &'_ crate::entry::Match)| (format!("match[{number}]."), own.capacitor.clone());
        let lists = std::iter::once((String::new(), entry.capacitor.clone())).chain(entry.matches.iter().enumerate().map(own));
        for (at, capacitors) in lists {
            for (number, one) in capacitors.iter().enumerate() {
                // the same range of resistance and distance would need units of their own: those are for the eye
                let sizes: Vec<f64> =
                    [Some(one.uf).filter(|uf| *uf > 0.0), one.left_uf, one.uf_max].into_iter().flatten().collect();
                let judge = |quotes: &[String]| match compare("size_uf", &serde_json::json!(sizes), quotes) {
                    Says::TheSame if one.ohms.is_some() || one.mm.is_some() => {
                        Says::Unclear("the range of the series resistance or the distance".to_owned())
                    }
                    says => says,
                };
                facts.push(self.fact(entry, roots, format!("{at}capacitor[{number}]"), &one.cite(), &judge));
                if let Some(page) = one.close {
                    let mut says = |word: &str| {
                        let quote = [word.to_owned()];
                        let cite = Cite { page: Some(page), quote: &quote, ..one.cite() };
                        let cite = Cite { derived: "", ..cite };
                        self.fact(entry, roots, format!("{at}capacitor[{number}].close"), &cite, &|_| Says::TheSame)
                    };
                    let found = ["close", "near", "short"].map(&mut says);
                    facts.extend(found.into_iter().min_by_key(|fact| fact.verdict));
                }
            }
        }
        let own = |(number, own): (usize, &'_ crate::entry::Match)| (format!("match[{number}]."), own.cell.clone());
        for (at, cells) in std::iter::once((String::new(), entry.cell.clone())).chain(entry.matches.iter().enumerate().map(own)) {
            for (number, cell) in cells.iter().enumerate() {
                let judge = |_: &[String]| Says::Unclear("a function table".to_owned());
                facts.push(self.fact(entry, roots, format!("{at}cell[{number}]"), &cell.cite(), &judge));
            }
        }
        Verified { entry: entry.id.clone(), checked: entry.checked.clone(), documents, facts }
    }

    fn state(&mut self, sheet: &Datasheet, path: &Path) -> State {
        self.states.entry((path.to_owned(), sheet.sha256.clone())).or_insert_with(|| sheet.state(path)).clone()
    }

    fn fact(&mut self, entry: &Entry, roots: &[PathBuf], what: String, cite: &Cite, judge: &dyn Fn(&[String]) -> Says) -> Fact {
        let page = cite.page;
        let fact = |verdict, why: String| Fact { what: what.clone(), verdict, why, page };
        let sheet = match cite.datasheet {
            "" => entry.datasheet.first(),
            title => entry.datasheet.iter().find(|sheet| sheet.title == title),
        };
        let Some(sheet) = sheet else {
            // `check` has refused an unknown title
            return fact(Verdict::NotCited, "the entry has no document".to_owned());
        };
        let is_open = cite.quote.is_empty() || cite.quote.iter().any(|quote| quote == crate::check::OPEN);
        let Some(number) = page.filter(|page| *page > 0 && !is_open) else {
            return fact(Verdict::NotCited, "page and quote are missing".to_owned());
        };
        let path = sheet.path_in(roots);
        if self.state(sheet, &path) != State::Right {
            return fact(Verdict::ByEye, format!("{} is not here to look at", sheet.title));
        }
        let pages = self
            .pages
            .entry((path.clone(), number))
            .or_insert_with(|| text_of(&path, number).map(|text| text.map(|text| plain(&text))));
        let text = match pages {
            Ok(text) => text,
            Err(why) if why.contains("no page") => return fact(Verdict::Wrong, why.clone()),
            Err(why) => return fact(Verdict::ByEye, why.clone()),
        };
        if let Some(quote) = cite.quote.iter().find(|quote| !text.iter().any(|text| is_on(text, quote))) {
            return fact(Verdict::Wrong, format!("page {number} of {} does not have the words {quote:?}", sheet.title));
        }
        match judge(cite.quote) {
            _ if !cite.derived.is_empty() => fact(Verdict::ByEye, format!("follows from the quote: {}", cite.derived)),
            Says::TheSame => fact(Verdict::Agrees, String::new()),
            Says::Unclear(why) => fact(Verdict::ByEye, why),
            Says::SomethingElse(why) => fact(Verdict::Wrong, format!("{why}. If it follows from it, say how in `derived`")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_name;

    #[test]
    fn names_of_pins() {
        for (role, word) in [("CS", "~CS"), ("V+", "V+"), ("V-", "V\u{2013}"), ("GND", "Ground"), ("SDA", "sda")] {
            assert!(is_name(role, word), "{role} {word}");
        }
        for (role, word) in [("V+", "V-"), ("V+", "V"), ("1IN+", "1IN-"), ("SDA", "SDAT"), ("GND", "Grounded")] {
            assert!(!is_name(role, word), "{role} {word}");
        }
    }
}

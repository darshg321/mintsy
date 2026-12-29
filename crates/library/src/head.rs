//! What is known about an entry without reading all of it: enough to list it, to search for it, and to recognise its part.
use crate::entry::{Condition, Entry, Trust};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Head {
    /// Name of the entry's folder.
    pub id: String,
    /// The folders between that one and the library, e.g. "sensors".
    pub category: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub manufacturer: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lcsc: Vec<String>,
    pub status: Trust,
    #[serde(default)]
    pub generic: bool,
    #[serde(default)]
    pub rank: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub family: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// The conditions of every `[[match]]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<Vec<Condition>>,

    /// Path for people: "library/sensors/bmp280/part.toml".
    #[serde(skip)]
    pub file: String,
    #[serde(skip)]
    pub path: PathBuf,
    /// The library folder that it is in.
    #[serde(skip)]
    pub root: PathBuf,
    /// From a folder of the user or of a board rather than from the library of the program.
    #[serde(skip)]
    pub user: bool,
    /// Why the entry cannot be used. Entries with a mistake are read again every time, never from the index.
    #[serde(skip)]
    pub problem: Option<Problem>,
}

/// A mistake in an entry, and where it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub file: String,
    /// 0 if it is about the file as a whole.
    pub line: usize,
    /// "package[0].pads.3", or nothing.
    pub field: String,
    pub message: String,
}

impl Problem {
    pub(crate) fn in_file(file: &str) -> Self {
        Self { file: file.to_owned(), ..Self::default() }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.file)?;
        if self.line > 0 {
            write!(f, ":{}", self.line)?;
        }
        if !self.field.is_empty() {
            write!(f, ": {}", self.field)?;
        }
        write!(f, ": {}", self.message)
    }
}

impl Head {
    pub(crate) fn of(entry: &Entry) -> Self {
        Self {
            id: entry.id.clone(),
            category: entry.category.clone(),
            name: entry.name.clone(),
            description: entry.description.clone(),
            manufacturer: entry.manufacturer.clone(),
            parts: entry.parts.clone(),
            lcsc: entry.lcsc.clone(),
            status: entry.status,
            generic: entry.generic,
            rank: entry.rank,
            family: entry.family.clone(),
            model: entry.model.clone(),
            when: entry.matches.iter().map(|own| own.when.clone()).collect(),
            file: entry.file.clone(),
            path: PathBuf::new(),
            root: PathBuf::new(),
            user: entry.user,
            problem: None,
        }
    }
    /// An entry that cannot even be read. `inside` is its path in the library, "sensors/bmp280".
    pub(crate) fn broken(inside: &str, problem: Problem) -> Self {
        let (category, id) = split(inside);
        let (id, category, name) = (id.to_owned(), category.to_owned(), id.to_owned());
        Self {
            id,
            category,
            name,
            description: String::new(),
            manufacturer: String::new(),
            parts: Vec::new(),
            lcsc: Vec::new(),
            status: Trust::Assumed,
            generic: false,
            rank: 0,
            family: String::new(),
            model: String::new(),
            when: Vec::new(),
            file: problem.file.clone(),
            path: PathBuf::new(),
            root: PathBuf::new(),
            user: false,
            problem: Some(problem),
        }
    }
}

/// Category and id of "sensors/bmp280". Entries of a user that lie in no category have the category "user".
pub(crate) fn split(inside: &str) -> (&str, &str) {
    inside.rsplit_once('/').unwrap_or(("user", inside))
}

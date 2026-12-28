//! Parts of the user's own travel with the project. His library is the place where every board finds them; what a board uses of it is copied into
//! `library/` of its project, so that the folder is complete.
//!
//! On his computer the copies follow: when he changes a part in his library, the copy is made anew the next time the board is built. A copy that somebody
//! has edited in the project belongs to the project from then on, and so does every part that was put there in another way.
use crate::disk::{self, Result};
use crate::{LIBRARY, Project};
use host::fs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const COPIES: &str = "copies.toml";
const HEAD: &str =
    "# Parts that this board uses from the library of its user, copied so that the folder is complete, and where from.\n\n";

/// Where a copy comes from, and what it was then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Copy {
    /// Written out: "~" would be the library of somebody else on his computer.
    from: PathBuf,
    sum: String,
}

/// By folder in the library: "ncp114" or "models/emc2101".
type Copies = BTreeMap<String, Copy>;

impl Project {
    pub fn library(&self) -> PathBuf {
        self.folder().join(LIBRARY)
    }
    fn copies(&self) -> Copies {
        disk::read_text(&self.library().join(COPIES)).and_then(|text| toml::from_str(&text).ok()).unwrap_or_default()
    }
    fn write_copies(&self, copies: &Copies) -> Result {
        let text = toml::to_string(copies).map_err(|error| error.to_string())?;
        disk::write(&self.library().join(COPIES), format!("{HEAD}{text}").as_bytes())
    }

    /// Copies whose original has changed are made anew. Returns all that there are, with their originals.
    pub fn refresh_parts(&self) -> Result<Vec<(PathBuf, PathBuf)>> {
        let before = self.copies();
        let mut copies = before.clone();
        for (inside, copy) in &mut copies {
            let own = self.library().join(inside);
            if fs::is_dir(&copy.from) && sum(&copy.from) != copy.sum && sum(&own) == copy.sum {
                copy.sum = put(&copy.from, &own)?;
            }
        }
        if copies != before {
            self.write_copies(&copies)?;
        }
        Ok(copies.into_iter().map(|(inside, copy)| (copy.from, self.library().join(inside))).collect())
    }

    /// Takes in what a board uses. `parts`: a library folder, and the folder of the part in it. What the project has stays.
    pub fn keep_parts(&self, parts: &[(PathBuf, PathBuf)]) -> Result {
        let mut copies = self.copies();
        let mut is_new = false;
        for (library, inside) in parts {
            let own = self.library().join(inside);
            if !fs::exists(&own) {
                let from = library.join(inside);
                let copy = Copy { sum: put(&from, &own)?, from };
                copies.insert(inside.to_string_lossy().into_owned(), copy);
                is_new = true;
            }
        }
        if is_new { self.write_copies(&copies) } else { Ok(()) }
    }
}

/// What a part in this library of a project is a copy of, if it still is one.
pub fn original(library: &Path, folder: &Path) -> Option<PathBuf> {
    let copies: Copies = toml::from_str(&disk::read_text(&library.join(COPIES))?).ok()?;
    let copy = copies.get(folder.strip_prefix(library).ok()?.to_str()?)?;
    (fs::is_dir(&copy.from) && sum(folder) == copy.sum).then(|| copy.from.clone())
}

/// Makes `to` the same as `from`, and returns what that is.
fn put(from: &Path, to: &Path) -> Result<String> {
    let files = files(from);
    for old in self::files(to).into_iter().filter(|old| !files.contains(old)) {
        disk::remove(&to.join(old))?;
    }
    for file in &files {
        disk::copy_file(&from.join(file), &to.join(file))?;
    }
    Ok(sum(from))
}

/// Everything that belongs to a part, without what a compiler or an editor has left there.
fn files(folder: &Path) -> Vec<PathBuf> {
    fn walk(folder: &Path, inside: &Path, found: &mut Vec<PathBuf>) {
        for path in disk::list(&folder.join(inside)) {
            let name = path.file_name().unwrap_or_default();
            if name == "target" || name.to_string_lossy().starts_with('.') {
                continue;
            }
            let inside = inside.join(name);
            if fs::is_dir(&path) { walk(folder, &inside, found) } else { found.push(inside) }
        }
    }
    let mut found = Vec::new();
    walk(folder, Path::new(""), &mut found);
    found
}

/// FNV-1a over names and contents: the same on every computer, and in every version.
fn sum(folder: &Path) -> String {
    let mut sum = 0xCBF2_9CE4_8422_2325_u64;
    let mut add = |bytes: &[u8]| {
        let length = (bytes.len() as u64).to_le_bytes();
        sum = length.iter().chain(bytes).fold(sum, |sum, byte| (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01B3));
    };
    for file in files(folder) {
        add(file.to_string_lossy().as_bytes());
        add(&disk::read(&folder.join(file)).unwrap_or_default());
    }
    format!("{sum:016x}")
}

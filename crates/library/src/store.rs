//! Finds the entries of a library folder. Reading and checking all of them for every board would take most of the time that
//! loading takes, so what `Head` holds is kept in an index, `.index.json` in that folder. It holds as long as size and time of
//! a `part.toml` are those written down; when only the time is another one, the content decides. A library that belongs to the
//! system cannot be written to: then the index is kept in the user's cache. Without any, everything works, only slower.
use crate::head::{Head, Problem};
use crate::read;
use host::time::{SystemTime, UNIX_EPOCH};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};

/// The file that makes a folder an entry.
pub const PART: &str = "part.toml";
const INDEX: &str = ".index.json";
/// Folders of a library that hold no entries.
const OTHERS: &[&str] = &["models", "cores", "datasheets", "makers"];
/// Two versions of a file that were written within this time can bear the same time.
const SAME_TIME_NS: u64 = 2_000_000_000;

/// A folder with entries.
#[derive(Debug, Clone)]
pub struct Shelf {
    pub folder: PathBuf,
    /// Not from the library of the program.
    pub user: bool,
    /// Whether an index may be written there. Folders beside a board are left as they are.
    pub index: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    /// Another program may read or check entries in another way.
    made_by: String,
    written: u64,
    /// By path in the library, "sensors/bmp280". Only entries without mistakes: whether a mistake is one can depend on other files.
    entries: BTreeMap<String, Known>,
}
#[derive(Serialize, Deserialize)]
struct Known {
    size: u64,
    changed: u64,
    sum: u64,
    head: Head,
}

struct Found {
    inside: String,
    path: PathBuf,
    size: u64,
    changed: u64,
}

/// All entries of a library folder, those with mistakes too.
pub(crate) fn heads(shelf: &Shelf) -> Result<Vec<Head>, String> {
    let root = &shelf.folder;
    let shown = if shelf.user { root.display().to_string() } else { "library".to_owned() };
    let mut found = Vec::new();
    let mut heads = Vec::new();
    walk(root, "", &mut found, &mut |loose| {
        let name = loose.trim_end_matches(".toml");
        let message = format!("is not read: an entry is a folder. Move the file to {name}/{PART}");
        let problem = Problem { file: format!("{shown}/{loose}"), message, ..Problem::default() };
        heads.push(Head::broken(name, problem));
    })
    .map_err(|error| format!("cannot read the library folder {}: {error}", root.display()))?;

    let made_by = format!("{} {}", board::FINGERPRINT, env!("LIBRARY_SOURCES"));
    let places = if shelf.index { places(root) } else { Vec::new() };
    let read = |place: &PathBuf| serde_json::from_slice::<Index>(&host::fs::read(place).ok()?).ok();
    let old = places.iter().filter_map(read).filter(|index| index.made_by == made_by).max_by_key(|index| index.written);
    let mut old = old.unwrap_or_default();
    let mut index = Index { made_by, written: nanoseconds(SystemTime::now()), entries: BTreeMap::new() };
    let mut outdated = false;
    for file in found {
        let known = old.entries.remove(&file.inside).filter(|known| known.size == file.size);
        let same = |known: &Known| known.changed == file.changed && file.changed + SAME_TIME_NS < old.written;
        let known = match known {
            Some(known) if same(&known) => known,
            known => match again(&file, known, &shown, shelf.user) {
                Ok(known) => {
                    outdated = true;
                    known
                }
                Err(head) => {
                    heads.push(Head { root: root.clone(), ..*head });
                    continue;
                }
            },
        };
        index.entries.insert(file.inside, known);
    }
    if outdated || !old.entries.is_empty() {
        // the first place that can be written to
        let _ = places.iter().any(|place| write(place, &index));
    }
    heads.extend(index.entries.into_iter().map(|(inside, known)| {
        let file = format!("{shown}/{inside}/{PART}");
        Head { file, path: root.join(inside).join(PART), root: root.clone(), user: shelf.user, ..known.head }
    }));
    Ok(heads)
}

/// An entry that is new or has another time than the index says.
fn again(file: &Found, known: Option<Known>, shown: &str, user: bool) -> Result<Known, Box<Head>> {
    let shown = format!("{shown}/{}/{PART}", file.inside);
    let text = match host::fs::read_to_string(&file.path) {
        Ok(text) => text,
        Err(error) => {
            let problem = Problem { file: shown, message: format!("cannot be read: {error}"), ..Problem::default() };
            return Err(Box::new(Head::broken(&file.inside, problem)));
        }
    };
    let mut hasher = DefaultHasher::new();
    hasher.write(text.as_bytes());
    let sum = hasher.finish();
    let head = match known.filter(|known| known.sum == sum) {
        Some(known) => known.head,
        None => read(&file.inside, &shown, &text, user).map(|entry| Head::of(&entry)).map_err(|mut head| {
            head.path.clone_from(&file.path);
            head
        })?,
    };
    Ok(Known { size: file.size, changed: file.changed, sum, head })
}

/// Entries can lie in folders within folders. `loose` gets files that look like entries and are none.
fn walk(folder: &Path, inside: &str, found: &mut Vec<Found>, loose: &mut dyn FnMut(&str)) -> std::io::Result<()> {
    for item in host::fs::read_dir(folder)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || (inside.is_empty() && OTHERS.contains(&name.as_str())) {
            continue;
        }
        let inside = if inside.is_empty() { name } else { format!("{inside}/{name}") };
        let path = item.path();
        let part = path.join(PART);
        if let Ok(meta) = host::fs::metadata(&part) {
            let changed = meta.modified().map_or(0, nanoseconds);
            found.push(Found { inside, path: part, size: meta.len(), changed });
        } else if item.file_type()?.is_dir() {
            walk(&path, &inside, found, loose)?;
        } else if inside.ends_with(".toml") {
            loose(&inside);
        }
    }
    Ok(())
}

/// Where the index of a library folder can be: in it, or in the user's cache.
fn places(root: &Path) -> Vec<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|folder| folder.is_absolute());
    let cache = cache.or_else(|| host::home_dir().map(|home| home.join(".cache")));
    let mut hasher = DefaultHasher::new();
    hasher.write(root.as_os_str().as_encoded_bytes());
    let own = cache.map(|cache| cache.join(format!("boardsim/library-{:016x}.json", hasher.finish())));
    std::iter::once(root.join(INDEX)).chain(own).collect()
}

/// In one step, because another `BoardSim` may be reading it. False where nothing can be written.
fn write(place: &Path, index: &Index) -> bool {
    let Ok(text) = serde_json::to_vec(index) else { return false };
    let draft = place.with_extension(format!("{}.new", host::process_id()));
    let folder = place.parent().unwrap_or(Path::new("."));
    let written = host::fs::create_dir_all(folder).and_then(|()| host::fs::write(&draft, text));
    let done = written.and_then(|()| host::fs::rename(&draft, place)).is_ok();
    if !done {
        let _ = host::fs::remove_file(&draft);
    }
    done
}

fn nanoseconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |time| time.as_nanos() as u64)
}

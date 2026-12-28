//! Every board is a project: one folder that holds all that belongs to its simulation. See "Projects" in DESIGN.md.
//!
//! This crate knows what lies where, and writes it safely. What a board does and when it is saved is the business of `control`.
pub mod disk;
mod known;
mod parts;
mod records;

pub use disk::{Lock, Result, Writer, now};
pub use known::{Known, Place, plain};
pub use parts::original;
pub use records::{Recording, Run, with_ending};

use kicad::{Harness, SOURCE, State};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const BOARD: &str = "board.toml";
const STATE: &str = "state.toml";
const VIEW: &str = "view.toml";
const CURRENTS: &str = "currents.toml";
const PROGRAMS: &str = "programs";
/// For the "/" in the name of a part that sits in a module, "U5/U3", which would be a folder.
const INSIDE: &str = "~";
const MEMORY: &str = "memory";
const LIBRARY: &str = "library";
const LOCK: &str = ".running";
/// Folders below that of the drawings that are looked at for more sheets.
const DEEP: u32 = 3;
/// What is too large for git, or of no use to others.
const IGNORED: &str = "/memory/\n/recordings/\n/runs/\n/library/.built/\n/.running\n.*.new\n";

/// A project on the disk. It is only a place: nothing is kept open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    folder: PathBuf,
}

/// What a memory was written to: the bytes as they are, or the image of a card, which has holes.
pub const RAW: &str = "bin";
pub const IMAGE: &str = "img";

impl Project {
    /// `None` when there is no project in this folder.
    pub fn at(folder: &Path) -> Option<Self> {
        let is_one = disk::read_text(&folder.join(BOARD)).is_some_and(|text| text.lines().any(|line| line.trim() == "[project]"));
        is_one.then(|| Self { folder: host::fs::absolute(folder).unwrap_or_else(|_| folder.to_owned()) })
    }
    pub fn folder(&self) -> &Path {
        &self.folder
    }
    pub fn name(&self) -> String {
        self.folder.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
    pub fn board_file(&self) -> PathBuf {
        self.folder.join(BOARD)
    }

    pub fn harness(&self) -> Result<Harness> {
        Harness::load(&self.board_file()).map_err(|error| format!("{error:#}"))
    }
    /// The state that `harness` may have goes into its own file and not into this one.
    pub fn write_harness(&self, harness: &Harness) -> Result {
        let head = "# Made by BoardSim, and written again when something is plugged in or programmed. It may be edited while the board is off.\n\n";
        let text = harness.to_text(&self.folder).map_err(|error| format!("{error:#}"))?;
        disk::write(&self.board_file(), format!("{head}{text}").as_bytes())
    }

    /// What was set, plugged, broken. A file that cannot be read is put aside, and the board starts as new.
    pub fn state(&self) -> (State, Option<String>) {
        let path = self.folder.join(STATE);
        let Some(text) = disk::read_text(&path) else { return (State::default(), None) };
        match State::from_text(&text) {
            Ok(state) => (state, None),
            Err(error) => {
                let aside = path.with_extension("toml.broken");
                let kept = disk::write(&aside, text.as_bytes());
                let kept = kept.map_or_else(|why| why, |()| format!("it is kept as {}", aside.display()));
                (State::default(), Some(format!("{} cannot be read: {error:#}; {kept}", path.display())))
            }
        }
    }
    pub fn state_file(&self) -> PathBuf {
        self.folder.join(STATE)
    }

    /// What the app remembers about how it was looked at.
    pub fn view(&self) -> Map<String, Value> {
        disk::read_text(&self.folder.join(VIEW)).and_then(|text| toml::from_str(&text).ok()).unwrap_or_default()
    }
    pub fn write_view(&self, view: &Map<String, Value>) -> Result {
        let text = toml::to_string(view).map_err(|error| format!("this view cannot be kept: {error}"))?;
        disk::write(&self.folder.join(VIEW), text.as_bytes())
    }

    /// Amperes that somebody has stated for parts and nets of which the library does not know them.
    pub fn currents(&self) -> BTreeMap<String, f64> {
        disk::read_text(&self.folder.join(CURRENTS)).and_then(|text| toml::from_str(&text).ok()).unwrap_or_default()
    }
    pub fn write_currents(&self, amps: &BTreeMap<String, f64>) -> Result {
        let text = toml::to_string(amps).map_err(|error| format!("these currents cannot be kept: {error}"))?;
        disk::write(&self.folder.join(CURRENTS), text.as_bytes())
    }

    /// Contents of memories after the last run, by part, with their files.
    pub fn memories(&self) -> BTreeMap<String, PathBuf> {
        let mut found = BTreeMap::new();
        for file in disk::list(&self.folder.join(MEMORY)) {
            let is_memory = file.extension().is_some_and(|own| own == RAW || own == IMAGE);
            if let (true, Some(part)) = (is_memory, file.file_stem()) {
                found.insert(part.to_string_lossy().replace(INSIDE, "/"), file);
            }
        }
        found
    }
    pub fn memory_file(&self, part: &str, extension: &str) -> PathBuf {
        self.folder.join(MEMORY).join(format!("{}.{extension}", part.replace('/', INSIDE)))
    }
    /// The memory of this part, or of all of them, is as new next time.
    pub fn forget_memory(&self, part: Option<&str>) -> Result {
        let mut all = self.memories().into_iter().filter(|(own, _)| part.is_none_or(|part| part == own));
        all.try_for_each(|(_, file)| disk::remove(&file))
    }

    /// Copies a program into the project. Returns the copy.
    pub fn keep_program(&self, processor: &str, file: &Path) -> Result<PathBuf> {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let copy = self.folder.join(PROGRAMS).join(format!("{}-{name}", processor.replace('/', INSIDE)));
        disk::copy_file(file, &copy)?;
        Ok(copy)
    }
    /// Files in `programs/` that no processor uses any more.
    pub fn clear_programs(&self, used: &[PathBuf]) {
        for file in disk::list(&self.folder.join(PROGRAMS)).into_iter().filter(|file| !used.contains(file)) {
            let _ = disk::remove(&file);
        }
    }

    /// Copies the drawings that the board is made from, as far as they have changed, for the day they are gone.
    pub fn keep_source(&self, harness: &Harness) -> Result {
        let copies = self.folder.join(SOURCE);
        for file in [&harness.schematic, &harness.pcb] {
            let Some(folder) = file.parent().filter(|folder| host::fs::is_file(file) && !folder.starts_with(&copies)) else {
                continue;
            };
            let mut files = Vec::new();
            // the other sheets of a schematic lie beside it or below; a board file is one file
            if file == &harness.schematic {
                drawings(folder, DEEP, &mut files);
            } else {
                files.push(file.clone());
            }
            for file in files {
                let Ok(inside) = file.strip_prefix(folder) else { continue };
                let copy = copies.join(inside);
                if disk::read(&file) != disk::read(&copy) {
                    disk::copy_file(&file, &copy)?;
                }
            }
        }
        let library = harness.from.as_ref().and_then(|from| from.parent()).map(|folder| folder.join("library"));
        match library {
            Some(library) if host::fs::is_dir(&library) && !library.starts_with(&self.folder) => {
                disk::copy_folder(&library, &copies.join("library"))
            }
            _ => Ok(()),
        }
    }

    /// Nobody else runs this project while the lock lives. `Err` says who does.
    pub fn lock(&self, session: &str) -> std::result::Result<Lock, String> {
        Lock::take(&self.folder.join(LOCK), session).map_err(Option::unwrap_or_default)
    }
    /// The session that runs it.
    pub fn running(&self) -> Option<String> {
        Lock::holder(&self.folder.join(LOCK))
    }
    pub fn bytes(&self) -> u64 {
        disk::bytes(&self.folder)
    }
}

fn drawings(folder: &Path, deep: u32, found: &mut Vec<PathBuf>) {
    for entry in disk::list(folder) {
        let name = entry.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if name.starts_with('.') || name.starts_with("_autosave") || name.ends_with("-backups") {
            continue;
        }
        if host::fs::is_dir(&entry) {
            if deep > 0 && !entry.is_symlink() {
                drawings(&entry, deep - 1, found);
            }
        } else if entry.extension().is_some_and(|own| ["kicad_sch", "kicad_pro", "net"].iter().any(|known| own == *known)) {
            found.push(entry);
        }
    }
}

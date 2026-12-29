//! What a project remembers of its runs, and what was recorded in them.
use crate::disk::{self, Result};
use crate::{Project, now};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const RUNS: &str = "runs";
const RECORDINGS: &str = "recordings";

/// One time that a board was on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    /// When it began.
    pub when: String,
    /// Simulated time.
    pub seconds: f64,
    /// "good" or "problems".
    pub state: String,
    pub errors: usize,
    pub warnings: usize,
    /// What the supplies gave at the end, or as good as the end when the program was killed.
    pub watts: f64,
    pub programs: Vec<String>,
    pub findings: Vec<String>,
}

/// Something that was recorded: files of one name with several endings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recording {
    pub when: String,
    /// "levels", "volts", "screen", "sound" or "serial"
    pub kind: String,
    /// Nets, or the part or port it is of.
    pub nets: Vec<String>,
    pub seconds: f64,
    /// The ending of the file that is meant for people and other programs.
    pub ending: String,
}

/// "2026-12-28 01:15:30" as the name of a file.
fn stem(when: &str) -> String {
    when.replace(' ', "_").replace(':', "-")
}

/// The notes in a folder, newest first. Those of one second count up: "2026-12-28_01-15-30.toml", then "2026-12-28_01-15-30-2.toml".
fn newest_first(folder: &Path) -> Vec<PathBuf> {
    /// Letters of a time, as `stem` writes it.
    const TIME: usize = 19;
    let mut notes = disk::list(folder);
    notes.retain(|file| file.extension().is_some_and(|own| own == "toml"));
    notes.sort_by_cached_key(|file| {
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let number = name.get(TIME..).and_then(|rest| rest.rsplit_once('-')?.1.parse::<u32>().ok()).unwrap_or(1);
        (name.get(..TIME).unwrap_or(&name).to_owned(), number)
    });
    notes.reverse();
    notes
}

impl Project {
    /// The file for a run that begins now. Two may begin within a second.
    pub fn run_file(&self, when: &str) -> PathBuf {
        let folder = self.folder().join(RUNS);
        let first = folder.join(format!("{}.toml", stem(when)));
        let others = (2..10_000).map(|number| folder.join(format!("{}-{number}.toml", stem(when))));
        [first.clone()].into_iter().chain(others).find(|file| !host::fs::exists(file)).unwrap_or(first)
    }
    /// Newest first.
    pub fn runs(&self) -> Vec<Run> {
        let files = newest_first(&self.folder().join(RUNS)).into_iter();
        files.filter_map(|file| toml::from_str(&disk::read_text(&file)?).ok()).collect()
    }
    pub fn last_run(&self) -> Option<Run> {
        toml::from_str(&disk::read_text(newest_first(&self.folder().join(RUNS)).first()?)?).ok()
    }

    /// Makes room for a recording and says how its files are called, without an ending.
    pub fn record(&self, kind: &str, nets: &[String], seconds: f64, ending: &str) -> Result<PathBuf> {
        let recording = Recording { when: now(), kind: kind.into(), nets: nets.to_vec(), seconds, ending: ending.into() };
        let folder = self.folder().join(RECORDINGS);
        let first = format!("{}_{kind}", stem(&recording.when));
        let is_free = |name: &String| !host::fs::exists(folder.join(format!("{name}.toml")));
        let mut names = (1..10_000).map(|number| if number == 1 { first.clone() } else { format!("{first}-{number}") });
        let base = folder.join(names.find(is_free).ok_or("too many recordings in one second")?);
        let text = toml::to_string(&recording).map_err(|error| error.to_string())?;
        disk::write(&with_ending(&base, "toml"), text.as_bytes())?;
        Ok(base)
    }
    /// Newest first, with their names and the file of each.
    pub fn recordings(&self) -> Vec<(String, Recording, PathBuf)> {
        newest_first(&self.folder().join(RECORDINGS))
            .into_iter()
            .filter_map(|file| {
                let recording: Recording = toml::from_str(&disk::read_text(&file)?).ok()?;
                let base = file.with_extension("");
                let name = base.file_name()?.to_string_lossy().into_owned();
                let file = with_ending(&base, &recording.ending);
                Some((name, recording, file))
            })
            .collect()
    }
    /// All of what was recorded, as the command gave it.
    pub fn recorded(&self, name: &str) -> Option<String> {
        let known = self.recordings().into_iter().any(|(own, ..)| own == name);
        known.then(|| disk::read_text(&with_ending(&self.folder().join(RECORDINGS).join(name), "json")))?
    }
}

pub fn with_ending(base: &Path, ending: &str) -> PathBuf {
    let name = base.file_name().unwrap_or_default().to_string_lossy();
    base.with_file_name(format!("{name}.{ending}"))
}

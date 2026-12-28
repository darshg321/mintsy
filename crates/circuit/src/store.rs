//! What was worked out for a board once is kept on disk, so that a board is on in an instant the next time. It is only taken when the
//! layout, the parts and everything else it was made from are the same.
use crate::emission::Emitter;
use crate::supply::RailData;
use physics::wiring::Wiring;
use serde::{Deserialize, Serialize};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

/// Counts up when the same input would give something else.
const VERSION: u32 = 5;
/// Files that stay; the oldest go.
const MOST: usize = 60;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Kept {
    pub wiring: Wiring,
    pub rails: Vec<RailData>,
    pub emitter: Emitter,
    /// See `board::Copper::bounces`: pin and volts.
    pub bounces: Vec<(u32, f64)>,
}

pub(crate) fn key(parts: &[&[u8]]) -> u64 {
    let mut hasher = DefaultHasher::new();
    (VERSION, env!("CARGO_PKG_VERSION")).hash(&mut hasher);
    parts.hash(&mut hasher);
    hasher.finish()
}

fn folder() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|folder| folder.is_absolute());
    let cache = cache.or_else(|| std::env::home_dir().map(|home| home.join(".cache")))?;
    Some(cache.join("boardsim").join("copper"))
}

/// From the disk, or from `make`, which is kept then. Without a place to keep it, it is made every time.
pub(crate) fn kept(key: u64, make: impl FnOnce() -> Kept) -> Kept {
    let Some(folder) = folder() else { return make() };
    let file = folder.join(format!("{key:016x}.json"));
    let old = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok());
    old.unwrap_or_else(|| {
        let made = make();
        // not being able to keep it costs time and nothing else
        if let Err(why) = keep(&folder, &file, &made) {
            eprintln!("DEBUG {why}");
        }
        made
    })
}

fn keep(folder: &Path, file: &Path, made: &Kept) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let unfinished = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&unfinished, serde_json::to_vec(made)?)?;
    std::fs::rename(&unfinished, file)?;
    let mut files: Vec<_> = std::fs::read_dir(folder)?
        .flatten()
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort();
    for (_, old) in files.iter().rev().skip(MOST) {
        std::fs::remove_file(old)?;
    }
    Ok(())
}

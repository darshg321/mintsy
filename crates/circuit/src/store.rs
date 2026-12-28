//! What was worked out for a board once is kept on disk, so that a board is on in an instant the next time. It is only taken when the
//! layout, the parts and everything else it was made from are the same.
use crate::emission::Emitter;
use crate::supply::RailData;
use physics::wiring::Wiring;
use serde::{Deserialize, Serialize};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

/// Counts up when the same input would give something else.
const VERSION: u32 = 9;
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
    for part in parts {
        // the same number on every computer, also where a length has 32 bits: what was worked out can be passed on
        hasher.write_u64(part.len() as u64);
        hasher.write(part);
    }
    hasher.finish()
}

/// Where it is kept.
pub fn folder() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|folder| folder.is_absolute());
    let cache = cache.or_else(|| host::home_dir().map(|home| home.join(".cache")))?;
    Some(cache.join("boardsim").join("copper"))
}

/// From the disk, or from `make`, which is kept then. Without a place to keep it, it is made every time.
pub(crate) fn kept(key: u64, make: impl FnOnce() -> Kept) -> Kept {
    let Some(folder) = folder() else { return make() };
    let file = folder.join(format!("{key:016x}.json"));
    let old = host::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok());
    old.unwrap_or_else(|| {
        // read back like a kept one, so that not even the last digit depends on where it comes from
        let made = as_kept(make());
        // not being able to keep it costs time and nothing else
        let _ = keep(&folder, &file, &made);
        made
    })
}

fn as_kept(made: Kept) -> Kept {
    serde_json::to_vec(&made).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or(made)
}

fn keep(folder: &Path, file: &Path, made: &Kept) -> std::io::Result<()> {
    host::fs::create_dir_all(folder)?;
    let unfinished = file.with_extension(format!("{}.tmp", host::process_id()));
    host::fs::write(&unfinished, serde_json::to_vec(made)?)?;
    host::fs::rename(&unfinished, file)?;
    let mut files: Vec<_> = host::fs::read_dir(folder)?
        .flatten()
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort();
    for (_, old) in files.iter().rev().skip(MOST) {
        host::fs::remove_file(old)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_answer_is_the_fresh_one() {
        // numbers without an end in binary: whoever prints and reads them again must get the same as the one who made them
        let emitter = crate::emission::Emitter::sample([0.1 + 0.2, 1.0 / 3.0, 2.0_f64.sqrt() * 1e-9]);
        let made = || Kept { emitter: emitter.clone(), bounces: vec![(1, 0.1 + 0.7)], ..Kept::default() };
        let once = serde_json::to_string(&as_kept(made())).unwrap();
        let twice = serde_json::to_string(&as_kept(as_kept(made()))).unwrap();
        assert_eq!(once, twice);
        assert_ne!(key(&[b"a", b"b"]), key(&[b"ab", b""]));
        assert_ne!(key(&[b"a", b"b"]), key(&[b"a", b"c"]));
    }
}

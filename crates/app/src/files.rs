//! Files on this computer for the page: boards of last time, completing a path, and boards that were dropped on the page.
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Boards that the start page remembers.
const RECENT: usize = 12;
/// Entries of a folder that are offered.
const MOST: usize = 200;
/// Copies of dropped boards are removed after this time.
const KEPT: Duration = Duration::from_hours(24 * 30);

/// Where the page keeps something from one time to the next: it may get lost, but should not.
#[derive(Debug, Clone)]
pub struct Shelf(PathBuf);

/// `~` at the start of a path is the home folder.
pub fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), std::env::home_dir()) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

impl Shelf {
    pub const fn new(folder: PathBuf) -> Self {
        Self(folder)
    }
    /// `$XDG_STATE_HOME/boardsim`
    pub fn usual() -> Self {
        let set = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
        let folder = set.or_else(|| Some(std::env::home_dir()?.join(".local/state"))).unwrap_or_else(std::env::temp_dir);
        Self::new(folder.join("boardsim"))
    }

    /// The last boards, newest first, that are still there.
    pub fn recent(&self) -> Vec<Value> {
        let text = fs::read_to_string(self.0.join("recent.json")).unwrap_or_default();
        let known: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
        known.into_iter().filter(|board| board["path"].as_str().is_some_and(|path| Path::new(path).exists())).collect()
    }

    /// Puts a board on top of the list. That it cannot be written is no reason to disturb anybody.
    pub fn remember(&self, name: &str, board: &str) {
        let Ok(path) = std::path::absolute(expand(board)) else { return };
        let mut boards = self.recent();
        boards.retain(|board| board["path"].as_str().map(Path::new) != Some(&path));
        boards.insert(0, json!({ "name": name, "path": path }));
        boards.truncate(RECENT);
        let write = || fs::write(self.0.join("recent.json"), Value::from(boards).to_string());
        let _ = fs::create_dir_all(&self.0).and_then(|()| write());
    }

    /// Keeps one file of a board that is dropped on the page. `drop` names the board, `path` the file in it. Returns what to
    /// load once all are there.
    pub fn keep(&self, drop: &str, path: &str, contents: &[u8]) -> Result<PathBuf, String> {
        let is_name = |name: &str| !name.is_empty() && name.len() < 40 && name.bytes().all(|b| b.is_ascii_alphanumeric());
        let path = Path::new(path);
        let is_inside = path.components().all(|part| matches!(part, Component::Normal(_))) && path.file_name().is_some();
        if !is_name(drop) || !is_inside {
            return Err("this is no file of a board".into());
        }
        let dropped = self.0.join("dropped");
        let folder = dropped.join(drop);
        if !folder.exists() {
            forget_old(&dropped);
        }
        let file = folder.join(path);
        let write = || -> io::Result<()> {
            fs::create_dir_all(file.parent().unwrap_or(&folder))?;
            fs::write(&file, contents)
        };
        write().map_err(|error| format!("{}: {error}", file.display()))?;
        // a dropped folder is the board, single files are one together
        let first = path.components().next().map(|first| folder.join(first)).filter(|first| first.is_dir());
        Ok(first.unwrap_or(folder))
    }
}

// ---- completing a path ---------------------------------------------------------------------------------------------
/// What is in a folder, written the way the folder was: folders with a slash at the end, then files. `boards`: only files
/// that can be loaded as a board.
pub fn inside(folder: &str, boards: bool) -> Vec<String> {
    let fits = |name: &str| {
        let is_board = [".kicad_pro", ".kicad_sch", ".kicad_pcb"].iter().any(|end| name.ends_with(end)) || name == "board.toml";
        !name.starts_with('.') && (!boards || is_board)
    };
    let (mut folders, mut files) = (Vec::new(), Vec::new());
    for entry in fs::read_dir(expand(folder)).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // follows links, unlike `file_type`
        if entry.path().is_dir() {
            if !name.starts_with('.') {
                folders.push(format!("{folder}{name}/"));
            }
        } else if fits(&name) {
            files.push(format!("{folder}{name}"));
        }
    }
    folders.sort_unstable();
    files.sort_unstable();
    folders.into_iter().chain(files).take(MOST).collect()
}

fn forget_old(dropped: &Path) {
    let is_old = |entry: &fs::DirEntry| {
        let changed = entry.metadata().and_then(|meta| meta.modified());
        changed.is_ok_and(|at| SystemTime::now().duration_since(at).is_ok_and(|age| age > KEPT))
    };
    for entry in fs::read_dir(dropped).into_iter().flatten().flatten().filter(is_old) {
        let _ = fs::remove_dir_all(entry.path());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_file_stays_in_its_folder() {
        for (drop, path) in [("..", "a.kicad_pcb"), ("1", "../a"), ("1", "/etc/passwd"), ("1", "a/../../b"), ("", "a"), ("1", "")]
        {
            assert!(Shelf::new(std::env::temp_dir()).keep(drop, path, b"").is_err(), "{drop} {path}");
        }
    }

    #[test]
    fn a_path_is_completed_the_way_it_was_typed() {
        let folder = format!("{}/", env!("CARGO_MANIFEST_DIR"));
        let found = inside(&folder, false);
        assert!(found.contains(&format!("{folder}src/")) && found.contains(&format!("{folder}Cargo.toml")), "{found:?}");
        assert!(!inside(&folder, true).contains(&format!("{folder}Cargo.toml")));
        assert_eq!(inside("/no/such/folder/", false), Vec::<String>::new());
        assert_eq!(expand("~/x"), std::env::home_dir().unwrap().join("x"));
        assert_eq!(expand("~x"), Path::new("~x"));
    }
}

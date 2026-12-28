//! What the app keeps from one time to the next: sizes of the docks, keys, the last boards. All reading and writing of its own
//! files is here. That something cannot be kept is no reason to disturb anybody.
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Shelf {
    /// `None`: nothing is kept, as in tests.
    state: Option<PathBuf>,
    config: Option<PathBuf>,
}

fn folder(variable: &str, usual: &str) -> Option<PathBuf> {
    let set = std::env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute());
    Some(set.or_else(|| Some(std::env::home_dir()?.join(usual)))?.join("boardsim"))
}
fn read(file: Option<PathBuf>) -> Value {
    file.and_then(|file| std::fs::read_to_string(file).ok()).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}
/// In one step, so that two windows never leave half a file.
fn write(file: Option<PathBuf>, value: &Value) {
    let Some(file) = file else { return };
    let draft = file.with_extension(format!("{}.new", std::process::id()));
    let _ = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&draft, format!("{value:#}\n")))
        .and_then(|()| std::fs::rename(&draft, &file));
}

impl Shelf {
    pub fn usual() -> Self {
        Self { state: folder("XDG_STATE_HOME", ".local/state"), config: folder("XDG_CONFIG_HOME", ".config") }
    }
    pub const fn none() -> Self {
        Self { state: None, config: None }
    }
    /// Everything in one folder, for tests.
    pub fn at(folder: &Path) -> Self {
        Self { state: Some(folder.to_owned()), config: Some(folder.to_owned()) }
    }
    fn state(&self, name: &str) -> Option<PathBuf> {
        Some(self.state.as_ref()?.join(name))
    }

    pub fn window(&self) -> Map<String, Value> {
        if let Value::Object(window) = read(self.state("window.json")) { window } else { Map::new() }
    }
    pub fn keep_window(&self, window: Map<String, Value>) {
        write(self.state("window.json"), &window.into());
    }

    pub fn keys(&self) -> Map<String, Value> {
        let file = self.config.as_ref().map(|folder| folder.join("keys.json"));
        if let Value::Object(keys) = read(file) { keys } else { Map::new() }
    }
    pub fn keep_keys(&self, keys: Map<String, Value>) {
        write(self.config.as_ref().map(|folder| folder.join("keys.json")), &keys.into());
    }

    /// Returns where it is.
    pub fn keep_report(&self, text: &str) -> Option<PathBuf> {
        let file = self.state("report.txt")?;
        std::fs::create_dir_all(file.parent()?).and_then(|()| std::fs::write(&file, text)).ok()?;
        Some(file)
    }

    /// The last boards that are still there, newest first: name and path. The page has the same list.
    pub fn recent(&self) -> Vec<(String, String)> {
        let known = read(self.state("recent.json"));
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let boards =
            known.as_array().into_iter().flatten().filter_map(|board| Some((text(&board["name"])?, text(&board["path"])?)));
        boards.filter(|(_, path)| Path::new(path).exists()).collect()
    }
    pub fn remember(&self, name: &str, path: &str) {
        const MOST: usize = 12;
        let Ok(path) = std::path::absolute(expand(path)) else { return };
        let path = path.to_string_lossy().into_owned();
        let mut boards = self.recent();
        boards.retain(|(_, other)| *other != path);
        boards.insert(0, (name.to_owned(), path));
        boards.truncate(MOST);
        let list: Vec<Value> = boards.into_iter().map(|(name, path)| serde_json::json!({ "name": name, "path": path })).collect();
        write(self.state("recent.json"), &list.into());
    }
}

/// `~` at the start of a path is the home folder.
pub fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), std::env::home_dir()) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

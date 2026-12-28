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
    Some(set.or_else(|| Some(host::home_dir()?.join(usual)))?.join("boardsim"))
}
fn read(file: Option<PathBuf>) -> Value {
    file.and_then(|file| host::fs::read_to_string(file).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}
/// In one step, so that two windows never leave half a file.
fn write(file: Option<PathBuf>, value: &Value) {
    let Some(file) = file else { return };
    let draft = file.with_extension(format!("{}.new", host::process_id()));
    let _ = file
        .parent()
        .map_or(Ok(()), host::fs::create_dir_all)
        .and_then(|()| host::fs::write(&draft, format!("{value:#}\n")))
        .and_then(|()| host::fs::rename(&draft, &file));
}

/// Boards that come with the program, to try it without one: name and folder of each.
pub fn examples() -> Vec<(String, PathBuf)> {
    let folder = loader::library_folder().and_then(|library| Some(library.parent()?.join("examples")));
    let inside = folder.and_then(|folder| host::fs::read_dir(folder).ok()).into_iter().flatten().flatten();
    let mut found: Vec<(String, PathBuf)> = inside
        .map(|entry| entry.path())
        .filter(|folder| host::fs::is_file(folder.join("board.toml")))
        .filter_map(|folder| Some((folder.file_name()?.to_string_lossy().replace('-', " "), folder)))
        .collect();
    found.sort();
    found
}

impl Shelf {
    pub fn usual() -> Self {
        Self {
            state: folder("XDG_STATE_HOME", ".local/state"),
            config: control::config::usual_file().and_then(|file| file.parent().map(Path::to_path_buf)),
        }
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

    /// The settings that the command line has as well.
    pub fn settings_file(&self) -> Option<PathBuf> {
        Some(self.config.as_ref()?.join("settings.toml"))
    }
    fn themes(&self) -> Option<PathBuf> {
        Some(self.config.as_ref()?.join("themes"))
    }
    /// Where the user's themes are. It is made when somebody asks for it.
    pub fn themes_folder(&self) -> Option<PathBuf> {
        let folder = self.themes()?;
        host::fs::create_dir_all(&folder).ok()?;
        Some(folder)
    }
    /// What the app reads again when somebody changes it.
    pub fn watched(&self) -> Vec<PathBuf> {
        self.settings_file().into_iter().chain(self.themes()).collect()
    }
    /// Themes of the user: path and contents.
    pub fn theme_files(&self) -> Vec<(PathBuf, String)> {
        let folder = self.themes().and_then(|folder| host::fs::read_dir(folder).ok());
        let files = folder.into_iter().flatten().flatten().map(|entry| entry.path());
        let mut files: Vec<PathBuf> = files.filter(|file| file.extension().is_some_and(|end| end == "toml")).collect();
        files.sort_unstable();
        files.into_iter().filter_map(|file| Some((file.clone(), host::fs::read_to_string(file).ok()?))).collect()
    }
    /// Keeps a theme under a file name made of its own, which is not taken yet.
    pub fn keep_theme(&self, name: &str, text: &str) -> Result<PathBuf, String> {
        let folder = self.themes().ok_or("nothing is kept here")?;
        let plain: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        let file =
            (1..).map(|number| folder.join(if number == 1 { format!("{plain}.toml") } else { format!("{plain}-{number}.toml") }));
        let file = file.take(1000).find(|file| !host::fs::exists(file)).ok_or("there are too many of that name")?;
        host::fs::create_dir_all(&folder)
            .and_then(|()| host::fs::write(&file, text))
            .map_err(|error| format!("{}: {error}", file.display()))?;
        Ok(file)
    }

    /// Returns where it is.
    pub fn keep_report(&self, text: &str) -> Option<PathBuf> {
        let file = self.state("report.txt")?;
        host::fs::create_dir_all(file.parent()?).and_then(|()| host::fs::write(&file, text)).ok()?;
        Some(file)
    }

    /// The last boards that are still there, newest first: name and path. The page has the same list.
    pub fn recent(&self) -> Vec<(String, String)> {
        let known = read(self.state("recent.json"));
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let boards =
            known.as_array().into_iter().flatten().filter_map(|board| Some((text(&board["name"])?, text(&board["path"])?)));
        boards.filter(|(_, path)| host::fs::exists(path)).collect()
    }
    pub fn remember(&self, name: &str, path: &str) {
        const MOST: usize = 12;
        let Ok(path) = host::fs::absolute(expand(path)) else { return };
        let path = path.to_string_lossy().into_owned();
        let mut boards = self.recent();
        boards.retain(|(_, other)| *other != path);
        boards.insert(0, (name.to_owned(), path));
        boards.truncate(MOST);
        let list: Vec<Value> = boards.into_iter().map(|(name, path)| serde_json::json!({ "name": name, "path": path })).collect();
        write(self.state("recent.json"), &list.into());
    }
}

/// Where a page puts single files that were dropped on it (`crates/online/src/bring.rs`).
pub const DROPPED: [&str; 2] = ["/home/files/", "/tmp/files/"];

/// `~` at the start of a path is the home folder.
pub fn expand(path: &str) -> PathBuf {
    if host::IN_BROWSER && !path.is_empty() && !path.contains('/') {
        let dropped = DROPPED.iter().map(|folder| Path::new(folder).join(path)).find(|file| host::fs::exists(file));
        return dropped.unwrap_or_else(|| PathBuf::from(path));
    }
    match (path.strip_prefix('~'), host::home_dir()) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

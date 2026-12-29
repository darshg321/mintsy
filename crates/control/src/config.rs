//! Settings of the whole program, which the app, the command line and agents share. They are kept in
//! `~/.config/boardsim/settings.toml`, and only those that differ from the usual ones, so that the file stays short and can be
//! written by hand. What belongs to one board is kept with the board, not here.
use crate::args::Args;
use host::time::SystemTime;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What a setting can be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// With its usual value.
    Flag(bool),
    /// One of these: the word in the file, and what it means. The first is the usual one.
    One(&'static [(&'static str, &'static str)]),
    Number {
        usual: f64,
        min: f64,
        max: f64,
        step: f64,
        unit: &'static str,
    },
    /// The name of something that the program does not know beforehand, and the usual one.
    Name(&'static str),
    /// A folder, and the usual one.
    Folder(&'static str),
}

#[derive(Debug, Clone, Copy)]
pub struct Entry {
    /// "appearance.theme": the part before the point is the table in the file.
    pub key: &'static str,
    pub group: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub kind: Kind,
}

const LOOKS: &str = "Appearance";
const MOUSE: &str = "Mouse and keys";
const BOARDS: &str = "Simulation";
const FOLDERS: &str = "Library";
/// In the order in which they are shown.
pub const GROUPS: [&str; 4] = [LOOKS, MOUSE, BOARDS, FOLDERS];

const fn entry(key: &'static str, group: &'static str, name: &'static str, about: &'static str, kind: Kind) -> Entry {
    Entry { key, group, name, about, kind }
}

/// Every setting. A new one is a line here, and with that it is in the app, in the file and in the command.
#[rustfmt::skip] // one block per setting
pub static TABLE: &[Entry] = &[
    entry("appearance.theme", LOOKS, "Dark or light", "Which of the two themes below is used",
        Kind::One(&[("system", "As the system"), ("dark", "Dark"), ("light", "Light")])),
    entry("appearance.dark", LOOKS, "Dark theme", "Built in, or your own file",
        Kind::Name("Boardsim dark")),
    entry("appearance.light", LOOKS, "Light theme", "Built in, or your own file",
        Kind::Name("Boardsim light")),
    entry("appearance.size", LOOKS, "Size of the interface", "Text, bars and signs, on top of the scale of the system. The board has its own zoom",
        Kind::Number { usual: 1.0, min: 0.7, max: 2.0, step: 0.05, unit: "" }),
    entry("appearance.board", LOOKS, "Colours of the board", "Solder mask and silkscreen",
        Kind::One(&[("file", "As the board file says"), ("theme", "As the theme")])),
    entry("appearance.labels", LOOKS, "Labels on parts", "Written into a part where there is room and it is not printed beside it",
        Kind::One(&[("names", "References"), ("values", "References and values"), ("none", "None")])),
    entry("appearance.units", LOOKS, "Units", "For coordinates and the ruler",
        Kind::One(&[("mm", "Millimetres"), ("mil", "Mils, thousandths of an inch")])),
    entry("appearance.products", LOOKS, "Products on signs", "The name of the product behind what a plug is", Kind::Flag(true)),
    entry("mouse.wheel", MOUSE, "Wheel", "With Ctrl it does the other thing. Two fingers on a touchpad always move the board, and a pinch zooms",
        Kind::One(&[("zoom", "Zooms to the pointer, as in KiCad"), ("move", "Moves up and down")])),
    entry("mouse.zoom_speed", MOUSE, "Speed of zooming", "How much one turn of the wheel zooms",
        Kind::Number { usual: 1.0, min: 0.25, max: 4.0, step: 0.05, unit: "" }),
    entry("simulation.speed", BOARDS, "Speed", "Of boards for which nobody has chosen one",
        Kind::One(&[("real", "As the real board"), ("half", "Half as fast"), ("tenth", "A tenth"), ("max", "As fast as this computer can")])),
    entry("simulation.bounce", BOARDS, "Contacts bounce", "Buttons and switches close several times within a few milliseconds, as real ones do",
        Kind::Flag(true)),
    entry("simulation.copper", BOARDS, "Copper of the layout", "Edges take time, ring and get over to neighbours, supplies sag. A board that is switched on for the first time needs some seconds more",
        Kind::One(&[("real", "Is part of the circuit"), ("ideal", "Left out: ideal wires")])),
    entry("simulation.usb", BOARDS, "Plug USB into this computer", "Every program finds the USB devices of a board as soon as it is on, but for keyboards, mice, disks and network adapters, which wait for \"usb connect\". If the computer is not set up for it: boardsim setup usb says how",
        Kind::Flag(true)),
    entry("library.folder", FOLDERS, "Your own parts", "Parts that you have made, for all boards",
        Kind::Folder("~/.config/boardsim/library")),
];

pub fn find(key: &str) -> Option<&'static Entry> {
    TABLE.iter().find(|entry| entry.key == key)
}

impl Kind {
    pub fn usual(self) -> Value {
        match self {
            Self::Flag(usual) => json!(usual),
            Self::One(choices) => json!(choices.first().map(|(word, _)| *word)),
            Self::Number { usual, .. } => json!(usual),
            Self::Name(usual) | Self::Folder(usual) => json!(usual),
        }
    }
    /// The value as it is kept, or what would be right instead.
    fn check(self, value: &Value) -> Result<Value, String> {
        match self {
            Self::Flag(_) => value.as_bool().map(Value::from).ok_or_else(|| "true or false".into()),
            Self::One(choices) => {
                let known = choices.iter().find(|(word, _)| value == word).map(|(word, _)| json!(word));
                known.ok_or_else(|| format!("one of {}", choices.iter().map(|(word, _)| *word).collect::<Vec<_>>().join(", ")))
            }
            Self::Number { min, max, .. } => {
                let number = value.as_f64().filter(|number| (min..=max).contains(number));
                number.map(Value::from).ok_or_else(|| format!("a number from {min} to {max}"))
            }
            Self::Name(_) => {
                let name = value.as_str().filter(|name| !name.trim().is_empty());
                name.map(Value::from).ok_or_else(|| "a name".into())
            }
            Self::Folder(_) => {
                let folder = value.as_str().map(str::trim).filter(|path| path.starts_with('/') || path.starts_with("~/"));
                folder.map(Value::from).ok_or_else(|| "the whole path of a folder".into())
            }
        }
    }
}

/// The settings of one file, as they were when it was read last.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// `None`: nothing is kept, as in tests.
    file: Option<PathBuf>,
    saved: Option<SystemTime>,
    /// By key, only what differs from the usual. Those of a newer version, which are not in the table, stay as they are.
    own: Map<String, Value>,
    /// Why the file cannot be understood. It is not written over then.
    pub trouble: Option<String>,
}

impl Config {
    pub fn none() -> Self {
        Self::default()
    }
    pub fn at(file: PathBuf) -> Self {
        let mut config = Self { file: Some(file), ..Self::default() };
        config.read();
        config
    }
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Reads the file again if somebody has changed it. Says whether that was so.
    pub fn refresh(&mut self) -> bool {
        let changed = self.file.as_deref().and_then(when) != self.saved;
        if changed {
            self.read();
        }
        changed
    }
    fn read(&mut self) {
        let Some(file) = &self.file else { return };
        self.saved = when(file);
        self.trouble = None;
        let text = match host::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                self.trouble = Some(format!("{}: {error}", file.display()));
                return;
            }
        };
        match toml::from_str::<Map<String, Value>>(&text) {
            Ok(tables) => {
                self.own.clear();
                for (table, values) in tables {
                    match values {
                        Value::Object(values) => {
                            self.own.extend(values.into_iter().map(|(name, value)| (format!("{table}.{name}"), value)));
                        }
                        value => _ = self.own.insert(table, value),
                    }
                }
            }
            Err(error) => self.trouble = Some(format!("{}: {}", file.display(), error.message())),
        }
    }
    /// In one step, because another program may be reading it.
    fn write(&self) -> Result<(), String> {
        let Some(file) = &self.file else { return Ok(()) };
        let mut tables: Map<String, Value> = Map::new();
        for (key, value) in &self.own {
            match key.split_once('.') {
                Some((table, name)) => tables.entry(table).or_insert_with(|| json!({}))[name] = value.clone(),
                None => _ = tables.insert(key.clone(), value.clone()),
            }
        }
        let text = toml::to_string_pretty(&tables).map_err(|error| error.to_string())?;
        let text =
            format!("# Settings of boardsim. `boardsim config` lists all of them; what is not here is as usual.\n\n{text}");
        let draft = file.with_extension(format!("{}.new", host::process_id()));
        let folder = file.parent().unwrap_or(Path::new("."));
        let written = host::fs::create_dir_all(folder)
            .and_then(|()| host::fs::write(&draft, text))
            .and_then(|()| host::fs::rename(&draft, file));
        written.map_err(|error| format!("{}: {error}", file.display()))
    }

    /// What is set, or the usual value. One that makes no sense counts as not set.
    pub fn get(&self, key: &str) -> Value {
        let own = self.own.get(key);
        match find(key) {
            Some(entry) => own.and_then(|own| entry.kind.check(own).ok()).unwrap_or_else(|| entry.kind.usual()),
            None => own.cloned().unwrap_or(Value::Null),
        }
    }
    pub fn flag(&self, key: &str) -> bool {
        self.get(key) == true
    }
    pub fn number(&self, key: &str) -> f64 {
        self.get(key).as_f64().unwrap_or(0.0)
    }
    pub fn text(&self, key: &str) -> String {
        self.get(key).as_str().unwrap_or_default().to_owned()
    }
    pub fn is(&self, key: &str, word: &str) -> bool {
        self.get(key) == word
    }
    pub fn is_usual(&self, key: &str) -> bool {
        find(key).is_some_and(|entry| self.get(key) == entry.kind.usual())
    }

    /// Sets it and writes the file. `None`: as usual again.
    pub fn set(&mut self, key: &str, value: Option<&Value>) -> Result<(), String> {
        let entry = find(key).ok_or_else(|| unknown(key))?;
        let checked =
            value.map(|value| entry.kind.check(value).map_err(|wanted| format!("{key} has to be {wanted}, not {value}")));
        self.put(key, checked.transpose()?.filter(|value| *value != entry.kind.usual()))
    }
    fn put(&mut self, key: &str, value: Option<Value>) -> Result<(), String> {
        self.refresh(); // somebody else may have changed another one
        if let Some(trouble) = &self.trouble {
            return Err(format!("the settings cannot be changed before their file is repaired: {trouble}"));
        }
        if self.own.get(key) == value.as_ref() {
            return Ok(());
        }
        match value {
            Some(value) => _ = self.own.insert(key.to_owned(), value),
            None => _ = self.own.remove(key),
        }
        self.write()?;
        self.saved = self.file.as_deref().and_then(when);
        Ok(())
    }

    /// Keys that somebody has given to what the app can do, by its name: `{"Run or pause": ["F5"]}`.
    pub fn keys(&self) -> Map<String, Value> {
        let keys = self.own.iter().filter_map(|(key, value)| Some((key.strip_prefix("keys.")?.to_owned(), value.clone())));
        keys.collect()
    }
    /// Replaces them all.
    pub fn set_keys(&mut self, keys: &Map<String, Value>) -> Result<(), String> {
        let gone: Vec<String> = self.keys().into_iter().map(|(name, _)| name).filter(|name| !keys.contains_key(name)).collect();
        for name in gone {
            self.put(&format!("keys.{name}"), None)?;
        }
        for (name, own) in keys {
            self.put(&format!("keys.{name}"), Some(own.clone()))?;
        }
        Ok(())
    }
}
fn unknown(key: &str) -> String {
    format!("there is no setting {key}; `config` lists them")
}

/// When the file was saved, `None` if there is none.
fn when(file: &Path) -> Option<SystemTime> {
    host::fs::metadata(file).and_then(|meta| meta.modified()).ok()
}

// ---- the settings of this program ------------------------------------------------------------------------------------------
static FILE: OnceLock<PathBuf> = OnceLock::new();

/// `settings.toml` in `host::config_dir`
pub fn usual_file() -> Option<PathBuf> {
    Some(host::config_dir()?.join("settings.toml"))
}
/// Once, by the main of a program that somebody uses. Without it everything is as usual: tests must not depend on who runs them.
pub fn use_file(file: PathBuf) {
    let _ = FILE.set(file);
}
/// As they are now.
pub fn current() -> Config {
    FILE.get().map_or_else(Config::none, |file| Config::at(file.clone()))
}

/// What the settings say about every board, as far as nobody has chosen something else for that board.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usual {
    /// Simulated per real time; `None` is as fast as possible.
    pub speed: Option<f64>,
    pub bounces: bool,
    /// Its USB devices are plugged into this computer.
    pub connects: bool,
}
impl Default for Usual {
    /// For tests and examples, which leave the computer alone.
    fn default() -> Self {
        Self { speed: Some(1.0), bounces: true, connects: false }
    }
}
impl Usual {
    pub fn now() -> Self {
        let config = current();
        let usual = if config.file().is_none() { Self::default() } else { Self::of(&config) };
        // the boards of tests have no business on the USB of whoever runs them, also where a test has settings
        Self { connects: usual.connects && !host::is_apart(), ..usual }
    }
    fn of(config: &Config) -> Self {
        let speed = match config.text("simulation.speed").as_str() {
            "half" => Some(0.5),
            "tenth" => Some(0.1),
            "max" => None,
            _ => Some(1.0),
        };
        Self { speed, bounces: config.flag("simulation.bounce"), connects: config.flag("simulation.usb") }
    }
}
/// The library is opened by crates that know nothing of settings, so they are told where the user's parts are.
pub fn use_folders() {
    let config = current();
    let own = Some("library.folder").filter(|key| !config.is_usual(key));
    loader::use_own_folder(own.map(|key| crate::file::expand(&config.text(key))));
}

/// The command `config`.
pub fn command(args: &Args) -> Result<Value, String> {
    let mut config = current();
    if let Some(key) = args.text("key") {
        return one(&mut config, key, args.value("value"), args.flag("reset"));
    }
    let all: Map<String, Value> = TABLE.iter().map(|entry| (entry.key.to_owned(), config.get(entry.key))).collect();
    let mut result = json!({ "file": config.file(), "settings": all });
    if !config.keys().is_empty() {
        result["keys"] = config.keys().into();
    }
    if let Some(trouble) = &config.trouble {
        result["trouble"] = json!(trouble);
    }
    Ok(result)
}
fn one(config: &mut Config, key: &str, value: Option<&Value>, reset: bool) -> Result<Value, String> {
    let entry = find(key).ok_or_else(|| unknown(key))?;
    if (reset || value.is_some()) && config.file().is_none() {
        return Err("this program keeps no settings".into());
    }
    if reset {
        config.set(key, None)?;
    } else if value.is_some() {
        config.set(key, value)?;
    }
    let mut result =
        json!({ "key": key, "is": entry.name, "value": config.get(key), "usual": entry.kind.usual(), "about": entry.about });
    match entry.kind {
        Kind::One(choices) => {
            let words = choices.iter().map(|(word, means)| ((*word).to_owned(), json!(means)));
            result["one_of"] = words.collect::<Map<_, _>>().into();
        }
        Kind::Number { min, max, .. } => (result["from"], result["to"]) = (json!(min), json!(max)),
        Kind::Flag(_) | Kind::Name(_) | Kind::Folder(_) => {}
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_usual_for_a_board() {
        let folder = Folder::new("usual");
        let mut config = Config::at(folder.file());
        assert_eq!(Usual::of(&config), Usual { speed: Some(1.0), bounces: true, connects: true });
        config.set("simulation.speed", Some(&json!("max"))).unwrap();
        config.set("simulation.bounce", Some(&json!(false))).unwrap();
        assert_eq!(Usual::of(&config), Usual { speed: None, bounces: false, connects: true });
        assert!(config.set("library.folder", Some(&json!("parts"))).is_err(), "nobody knows where that would be");
        config.set("library.folder", Some(&json!("~/parts"))).unwrap();
        assert_eq!(config.text("library.folder"), "~/parts");
        // a program that keeps no settings leaves the computer alone, and so does a test that has some
        assert!(!Usual::now().connects);
        use_file(Folder::new("nothing-set").file());
        assert!(Usual::of(&current()).connects && !Usual::now().connects);
    }

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("boardsim-config-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            Self(folder)
        }
        fn file(&self) -> PathBuf {
            self.0.join("boardsim/settings.toml")
        }
        fn text(&self) -> String {
            std::fs::read_to_string(self.file()).unwrap()
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn every_setting_has_a_sensible_usual_value() {
        for entry in TABLE {
            assert_eq!(entry.kind.check(&entry.kind.usual()), Ok(entry.kind.usual()), "{}", entry.key);
            assert!(
                entry.key.split_once('.').is_some_and(|(table, name)| table != "keys" && !name.contains('.')),
                "{}",
                entry.key
            );
            assert!(GROUPS.contains(&entry.group) && !entry.about.ends_with('.'), "{}", entry.key);
            assert_eq!(TABLE.iter().filter(|other| other.key == entry.key).count(), 1, "{}", entry.key);
        }
    }

    #[test]
    fn only_what_is_different_is_kept() {
        let folder = Folder::new("kept");
        let mut config = Config::at(folder.file());
        assert!(!folder.file().exists(), "looking writes nothing");
        config.set("appearance.theme", Some(&json!("light"))).unwrap();
        config.set("mouse.zoom_speed", Some(&json!(2))).unwrap();
        config.set_keys(json!({ "Run or pause": ["F6"] }).as_object().unwrap()).unwrap();
        let text = folder.text();
        assert!(text.contains("[appearance]\ntheme = \"light\"") && text.contains("\"Run or pause\" = [\"F6\"]"), "{text}");
        assert!(!text.contains("wheel") && !text.contains("labels"), "{text}");
        let again = Config::at(folder.file());
        assert!(again.is("appearance.theme", "light") && again.number("mouse.zoom_speed") == 2.0);
        assert_eq!((again.keys(), again.text("appearance.dark")), (config.keys(), "Boardsim dark".into()));
        config.set("appearance.theme", None).unwrap();
        config.set_keys(&Map::new()).unwrap();
        assert!(!folder.text().contains("[appearance]") && config.keys().is_empty() && config.is_usual("appearance.theme"));
    }

    #[test]
    fn a_wrong_value_names_the_right_ones() {
        let mut config = Config::none();
        let mut wrong = |key: &str, value: Value| config.set(key, Some(&value)).unwrap_err();
        assert!(wrong("appearance.theme", json!("blue")).contains("one of system, dark, light"));
        assert!(wrong("appearance.size", json!(9)).contains("from 0.7 to 2"));
        assert!(wrong("appearance.products", json!("yes")).contains("true or false"));
        assert!(wrong("appearance.them", json!(1)).contains("no setting appearance.them"));
        let given = |given: Value| {
            Args::new("config", crate::commands::find("config").unwrap().args, given.as_object().unwrap().clone()).unwrap()
        };
        // a program that keeps none still answers what there is
        assert_eq!(command(&given(json!({}))).unwrap()["settings"]["appearance.theme"], "system");
        assert_eq!(command(&given(json!({ "key": "mouse.wheel" }))).unwrap()["one_of"]["move"], "Moves up and down");
        assert!(command(&given(json!({ "key": "mouse.wheel", "value": "move" }))).unwrap_err().contains("keeps no settings"));
    }

    #[test]
    fn a_file_with_a_mistake_is_not_written_over() {
        let folder = Folder::new("mistake");
        std::fs::create_dir_all(folder.file().parent().unwrap()).unwrap();
        let text = "[appearance]\ntheme = light\n";
        std::fs::write(folder.file(), text).unwrap();
        let mut config = Config::at(folder.file());
        assert!(config.trouble.is_some() && config.is("appearance.theme", "system"));
        assert!(config.set("appearance.size", Some(&json!(1.2))).unwrap_err().contains("repaired"));
        assert_eq!(folder.text(), text);
        // repaired by hand, with a setting that this version does not know
        std::fs::write(folder.file(), "[appearance]\ntheme = \"light\"\nsparkle = 3\n").unwrap();
        config.read();
        config.set("appearance.size", Some(&json!(1.2))).unwrap();
        let text = folder.text();
        assert!(text.contains("sparkle = 3") && text.contains("size = 1.2") && config.is("appearance.theme", "light"), "{text}");
    }
}

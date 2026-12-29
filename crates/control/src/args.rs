//! What a command takes: names, types and a line about each, from which the command line, the MCP server and the page make
//! their own form.
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    /// A file or folder. One without the way to it is meant from the folder that the user is in, wherever the board runs.
    File,
    /// The same, or a name that is known here.
    NameOrFile,
    /// One or several files, each perhaps with an address: `0x8000=FILE`.
    Files,
    Number,
    /// Not negative.
    Whole,
    Flag,
    /// Any JSON value.
    Any,
    /// `{"name": value, ...}`
    Table,
    /// Several texts.
    Texts,
    One(&'static [&'static str]),
}

#[derive(Debug, Clone, Copy)]
pub struct Arg {
    pub name: &'static str,
    pub about: &'static str,
    pub kind: Kind,
    /// The command cannot do without it. These come first.
    pub needed: bool,
    /// A flag that is on until somebody says `false`.
    pub is_on: bool,
}

pub const fn need(name: &'static str, kind: Kind, about: &'static str) -> Arg {
    Arg { name, about, kind, needed: true, is_on: false }
}
pub const fn may(name: &'static str, kind: Kind, about: &'static str) -> Arg {
    Arg { name, about, kind, needed: false, is_on: false }
}
pub const fn on(name: &'static str, about: &'static str) -> Arg {
    Arg { name, about, kind: Kind::Flag, needed: false, is_on: true }
}

impl Kind {
    /// JSON Schema of a value of this kind.
    pub fn schema(self) -> Value {
        match self {
            Self::Text | Self::File | Self::NameOrFile => json!({ "type": "string" }),
            Self::Number => json!({ "type": "number" }),
            Self::Whole => json!({ "type": "integer", "minimum": 0 }),
            Self::Flag => json!({ "type": "boolean" }),
            Self::Any => json!({}),
            Self::Table => json!({ "type": "object" }),
            Self::Texts => json!({ "type": "array", "items": { "type": "string" } }),
            Self::Files => json!({ "anyOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }] }),
            Self::One(choices) => json!({ "type": "string", "enum": choices }),
        }
    }

    fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Text | Self::File | Self::NameOrFile => value.is_string(),
            Self::Number => value.is_number(),
            Self::Whole => value.is_u64(),
            Self::Flag => value.is_boolean(),
            Self::Any => true,
            Self::Table => value.is_object(),
            Self::Texts => value.as_array().is_some_and(|list| list.iter().all(Value::is_string)),
            Self::Files => value.is_string() || value.as_array().is_some_and(|list| list.iter().all(Value::is_string)),
            Self::One(choices) => value.as_str().is_some_and(|text| choices.contains(&text)),
        }
    }

    /// "a number", for messages.
    fn words(self) -> String {
        match self {
            Self::Text => "a text".into(),
            Self::File => "the name of a file".into(),
            Self::NameOrFile => "a name or a file".into(),
            Self::Number => "a number".into(),
            Self::Whole => "a whole number".into(),
            Self::Flag => "true or false".into(),
            Self::Any => "a value".into(),
            Self::Table => "names with values".into(),
            Self::Texts => "a list of texts".into(),
            Self::Files => "the name of a file or a list of them".into(),
            Self::One(choices) => format!("one of {}", choices.join(", ")),
        }
    }

    /// A word from a command line. Texts are taken as they are; `Any` is read as JSON if it is some.
    pub fn read(self, word: &str) -> Value {
        let parsed = || serde_json::from_str(word).ok();
        match self {
            Self::Text | Self::File | Self::NameOrFile | Self::One(_) => word.into(),
            Self::Texts | Self::Files => json!([word]),
            Self::Number | Self::Whole | Self::Flag | Self::Any | Self::Table => parsed().unwrap_or_else(|| word.into()),
        }
    }
}

/// Writes out where the files are. The board may run in another program, started from another folder.
pub fn place_files(wanted: &[Arg], given: &mut Map<String, Value>) {
    for arg in wanted.iter().filter(|arg| arg.kind == Kind::Files) {
        let files = given.get_mut(arg.name).map_or(&mut [][..], |files| match files {
            Value::Array(files) => &mut files[..],
            one => std::slice::from_mut(one),
        });
        for text in files {
            let Some((at, file)) = text.as_str().filter(|text| !text.is_empty()).map(crate::pieces::split) else { continue };
            let Ok(whole) = host::fs::absolute(crate::file::expand(file)) else { continue };
            let whole = whole.to_string_lossy();
            *text = at.map_or_else(|| json!(whole), |at| json!(format!("{at:#x}={whole}")));
        }
    }
    for arg in wanted.iter().filter(|arg| matches!(arg.kind, Kind::File | Kind::NameOrFile)) {
        let Some(Value::String(file)) = given.get_mut(arg.name).filter(|file| **file != "") else { continue };
        let Ok(whole) = host::fs::absolute(crate::file::expand(file)) else { continue };
        if arg.kind == Kind::File || host::fs::is_file(&whole) {
            *file = whole.to_string_lossy().into_owned();
        }
    }
}

/// Arguments that fit the command.
#[derive(Debug, Clone, Default)]
pub struct Args(Map<String, Value>);

impl Args {
    /// Refuses what the command does not know, what has the wrong type, and what is missing, and says what it wants instead.
    pub fn new(command: &str, wanted: &[Arg], given: Map<String, Value>) -> Result<Self, String> {
        let names = || wanted.iter().map(|arg| arg.name).collect::<Vec<_>>().join(", ");
        for (name, value) in &given {
            let Some(arg) = wanted.iter().find(|arg| arg.name == name) else {
                return Err(if wanted.is_empty() {
                    format!("{command} takes no arguments, not even {name}")
                } else {
                    format!("{command} has no argument {name}; it has {}", names())
                });
            };
            if !value.is_null() && !arg.kind.accepts(value) {
                return Err(format!("{command}: {name} has to be {}, not {value}", arg.kind.words()));
            }
        }
        let given: Map<String, Value> = given.into_iter().filter(|(_, value)| !value.is_null()).collect();
        match wanted.iter().find(|arg| arg.needed && !given.contains_key(arg.name)) {
            Some(arg) => Err(format!("{command} needs {}: {}", arg.name, arg.about)),
            None => Ok(Self(given)),
        }
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        self.0.get(name)?.as_str()
    }
    /// A needed text. `new` has made sure that it is there.
    pub fn must(&self, name: &str) -> &str {
        self.text(name).unwrap_or_default()
    }
    pub fn number(&self, name: &str) -> Option<f64> {
        self.0.get(name)?.as_f64()
    }
    pub fn whole(&self, name: &str) -> Option<usize> {
        usize::try_from(self.0.get(name)?.as_u64()?).ok()
    }
    pub fn flag(&self, name: &str) -> bool {
        self.0.get(name).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn value(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }
    pub fn table(&self, name: &str) -> Option<&Map<String, Value>> {
        self.0.get(name)?.as_object()
    }
    pub fn texts(&self, name: &str) -> Vec<String> {
        let list = match self.0.get(name) {
            Some(Value::Array(list)) => &list[..],
            one => one.map_or(&[][..], std::slice::from_ref),
        };
        list.iter().filter_map(Value::as_str).map(str::to_owned).collect()
    }

    /// Simulated time in nanoseconds from an argument in seconds.
    pub fn nanoseconds(&self, name: &str) -> Result<Option<board::Ns>, String> {
        const LONGEST: f64 = 100.0 * 3600.0;
        match self.number(name) {
            None => Ok(None),
            Some(seconds) if (0.0..=LONGEST).contains(&seconds) => Ok(Some((seconds * 1e9).round() as board::Ns)),
            Some(seconds) => Err(format!("{name}: {seconds} is not between 0 and {LONGEST} seconds")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WANTED: &[Arg] = &[
        need("net", Kind::Text, "which net"),
        may("seconds", Kind::Number, "how long"),
        may("mode", Kind::One(&["on", "off"]), "what then"),
        may("faults", Kind::Texts, "what is broken"),
    ];
    fn args(given: &Value) -> Result<Args, String> {
        Args::new("probe", WANTED, given.as_object().unwrap().clone())
    }

    #[test]
    fn mistakes_name_the_way_out() {
        for (given, hint) in [
            (json!({}), "probe needs net: which net"),
            (json!({ "net": null }), "probe needs net"),
            (json!({ "net": 5 }), "net has to be a text, not 5"),
            (json!({ "net": "A", "secs": 1 }), "no argument secs; it has net, seconds, mode, faults"),
            (json!({ "net": "A", "mode": "half" }), "mode has to be one of on, off"),
            (json!({ "net": "A", "faults": [1] }), "a list of texts"),
        ] {
            let error = args(&given).unwrap_err();
            assert!(error.contains(hint), "{given}: {error}");
        }
        assert!(Args::new("pause", &[], json!({ "x": 1 }).as_object().unwrap().clone()).unwrap_err().contains("no arguments"));
    }

    #[test]
    fn values_come_out_as_they_went_in() {
        let given = args(&json!({ "net": "+3V3", "seconds": 0.25, "faults": ["cut U1.1"], "mode": null })).unwrap();
        assert_eq!((given.must("net"), given.nanoseconds("seconds"), given.text("mode")), ("+3V3", Ok(Some(250_000_000)), None));
        assert_eq!(given.texts("faults"), ["cut U1.1"]);
        assert!(args(&json!({ "net": "A", "seconds": -1 })).unwrap().nanoseconds("seconds").is_err());
    }

    #[test]
    fn files_are_meant_from_where_somebody_is() {
        const WANTED: &[Arg] =
            &[need("file", Kind::File, "which"), may("other", Kind::File, "more"), may("text", Kind::Text, "no file")];
        let mut given = json!({ "file": "a/b.bin", "other": "~/c.bin", "text": "a/b.bin" }).as_object().unwrap().clone();
        place_files(WANTED, &mut given);
        let here = std::env::current_dir().unwrap();
        assert_eq!((&given["file"], &given["text"]), (&json!(here.join("a/b.bin")), &json!("a/b.bin")));
        assert_eq!(given["other"], json!(host::home_dir().unwrap().join("c.bin")));
        let before = given.clone();
        place_files(WANTED, &mut given); // the program that runs the board does it again
        assert_eq!(given, before);
    }

    #[test]
    fn words_become_values() {
        assert_eq!(Kind::Text.read("5"), "5");
        assert_eq!(Kind::Number.read("5"), 5);
        assert_eq!(Kind::Any.read("[1, 2]"), json!([1, 2]));
        assert_eq!(Kind::Any.read("PAL"), "PAL");
        assert_eq!(Kind::Table.read("{\"a\":1}"), json!({ "a": 1 }));
        // a wrong word stays a text, and `Args::new` says what was wanted
        assert_eq!(Kind::Number.read("ten"), "ten");
    }
}

//! The format of an entry. DESIGN.md, "Parts library", explains it for people who write one.
use board::needs::Without;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;

/// How far an entry can be believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trust {
    /// Tested against its datasheet and with a real driver talking to it.
    Verified,
    /// Tested against its datasheet only.
    Tested,
    /// Typical figures that do not come from the part's own datasheet.
    Assumed,
}

impl fmt::Display for Trust {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Verified => "verified",
            Self::Tested => "tested",
            Self::Assumed => "assumed",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Chip,
    Passive,
    Connector,
    /// Holes, logos, fiducials: nothing electrical to simulate.
    Mechanical,
}

/// The document an entry was written from.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Datasheet {
    pub title: String,
    #[serde(default)]
    pub revision: String,
    pub url: String,
    /// Of the PDF, so that a changed document is noticed.
    #[serde(default)]
    pub sha256: String,
    /// Its name in `library/datasheets/`; made from the title if none is given.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// The day on which nobody could get it from `url` any more, "2026-12-28". `tools/check-links.py` finds such links.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gone: String,
}

/// Where something stands in a document, so that anybody can look it up and a program can compare it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Cite<'a> {
    /// Title of the document if the entry has several and it is not the first.
    pub datasheet: &'a str,
    /// Counted from the first page of the file, whatever is printed on it.
    pub page: Option<u32>,
    /// Table or section.
    pub source: &'a str,
    /// The few words or numbers as printed there; `...` leaves something out.
    pub quote: &'a [String],
    /// How the value follows from the quote if it is not the same.
    pub derived: &'a str,
}

macro_rules! cited {
    ($($(#[$note:meta])* $name:ident { $($(#[$meta:meta])* $field:ident: $type:ty),* $(,)? })*) => {$(
        $(#[$note])*
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $($(#[$meta])* pub $field: $type,)*
            // see `Cite`. They are for people and for `verify`: no model gets them
            #[serde(default, skip_serializing)]
            pub datasheet: String,
            #[serde(default, skip_serializing)]
            pub page: Option<u32>,
            #[serde(default, skip_serializing)]
            pub source: String,
            #[serde(default, skip_serializing, deserialize_with = "one_or_many")]
            pub quote: Vec<String>,
            #[serde(default, skip_serializing)]
            pub derived: String,
        }
        impl $name {
            pub fn cite(&self) -> Cite<'_> {
                Cite {
                    datasheet: &self.datasheet,
                    page: self.page,
                    source: &self.source,
                    quote: &self.quote,
                    derived: &self.derived,
                }
            }
        }
    )*};
}

/// A pinout often takes a quote for each line of a table.
fn one_or_many<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Quote {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Quote::deserialize(deserializer)? {
        Quote::One(text) => vec![text],
        Quote::Many(texts) => texts,
    })
}

/// What the component's value string holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueOf {
    Ohms,
    Farads,
    Hz,
}

/// All given conditions must hold.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Condition {
    /// Patterns for the value, the part number fields or the symbol name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub id: Vec<String>,
    /// Functions of logic chips, "595" or "1G08", whatever their family.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub logic: Vec<String>,
    /// Patterns for "library:symbol".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub symbol: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub footprint: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub description: Vec<String>,
    /// Reference letters, e.g. "R".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    /// Exact number of pads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pins: Option<usize>,
    /// Names that pins of the symbol must have, one pattern for each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<String>,
    /// Pads that the copper of the footprint joins, on boards that have a board file.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bridged: Vec<String>,
}

cited! {
    /// A number, list or table of the datasheet, and where it stands there.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    Figure {
        value: Value,
    }

    /// Pad number -> role for a package, recognised by its footprint name.
    #[derive(Debug, Clone, Deserialize, Serialize)]
    Package {
        footprint: Vec<String>,
        pads: BTreeMap<String, String>,
    }

    /// A function table of a logic chip, see `logic`.
    #[derive(Debug, Clone, Deserialize, Serialize)]
    Cell {
        /// One copy of the cell per letter, put in place of `#`; `<` stands for the letter before, `0` before the first.
        #[serde(default)]
        units: String,
        /// The same for `*`, within each unit.
        #[serde(default)]
        bits: String,
        #[serde(rename = "in")]
        inputs: Vec<String>,
        #[serde(rename = "out")]
        outputs: Vec<String>,
        rows: Vec<String>,
    }

    /// A capacitor that the datasheet asks for: `[[capacitor]]`. What the fields mean stands at `board::needs::Need`.
    #[derive(Debug, Clone, Deserialize, Serialize)]
    Capacitor {
        /// Pin by its role, or `coil` for the output of a converter behind its coil.
        at: String,
        /// Pin at the other end, if that is not the ground.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        to: String,
        /// The smallest that will do, in microfarads; 0 if the datasheet says that none is needed.
        uf: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        left_uf: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uf_max: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ohms: Option<[f64; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        close: Option<u32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        smaller: bool,
        /// What the datasheet says about the part without it.
        #[serde(default)]
        without: Without,
    }
}

/// A part that a module consists of, for modules that are small boards: `[[inside]]`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Inside {
    /// Its name on the module, "U1".
    #[serde(rename = "ref")]
    pub reference: String,
    /// What a schematic would say: "RP2040", "470", "12MHz". By this and the symbol it is found in the library.
    pub value: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub footprint: String,
    /// Pin, by its role or number, and what it is wired to: a pad of the module, a net that stays inside, or "" for nothing.
    pub wires: BTreeMap<String, String>,
    /// Where it sits, in millimetres from the middle of the module, x to the right and y down with pad 1 at the top left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f64; 2]>,
    /// Its width and height there in millimetres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[f64; 2]>,
}

macro_rules! entry_structs {
    ($($(#[$note:meta])* $field:ident: $type:ty),* $(,)?) => {
        /// A file of the library, before its variants are worked out.
        #[derive(Debug, Clone, Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        pub struct Entry {
            /// Name of its folder.
            #[serde(skip_deserializing)]
            pub id: String,
            /// The folders between that one and `library/`.
            #[serde(skip_deserializing)]
            pub category: String,
            /// Path for people: "library/sensors/bmp280/part.toml".
            #[serde(skip_deserializing)]
            pub file: String,
            /// From a folder of the user or of a board rather than from the library of the program.
            #[serde(skip_deserializing)]
            pub user: bool,

            pub name: String,
            pub description: String,
            #[serde(default)]
            pub manufacturer: String,
            /// Part numbers it covers, for people; `match` decides.
            #[serde(default)]
            pub parts: Vec<String>,
            #[serde(default)]
            pub lcsc: Vec<String>,
            pub status: Trust,
            /// Catches whatever has no entry of its own, by symbol or reference letter.
            #[serde(default)]
            pub generic: bool,
            /// Entries with a higher rank are tried later. 0 for real parts.
            #[serde(default)]
            pub rank: u32,
            /// What the simulation does not do.
            #[serde(default)]
            pub leaves_out: String,
            #[serde(default)]
            pub datasheet: Vec<Datasheet>,
            /// Who compared the entry with its documents, other than its author: "2026-12-28, by agent verify".
            #[serde(default, skip_serializing_if = "String::is_empty")]
            pub checked: String,
            /// This entry describes a logic family, "HC", and not a part.
            #[serde(default)]
            pub family: String,
            /// The parts of a module, with the model `Module`.
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            pub inside: Vec<Inside>,
            #[serde(default, rename = "match")]
            pub matches: Vec<Match>,
            $($(#[$note])* #[serde(default)] pub $field: $type,)*
        }

        /// One way to recognise the part, and whatever is different from the rest of the entry then.
        #[derive(Debug, Clone, Default, Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        pub struct Match {
            /// Any one of these must fit.
            pub when: Vec<Condition>,
            $($(#[$note])* #[serde(default)] pub $field: $type,)*
        }
    };
}

entry_structs! {
    /// Name from the model table: a Rust model, or `Logic`, `Ldo`... that need nothing but data.
    #[serde(skip_serializing_if = "String::is_empty")]
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<Kind>,
    /// Go by pad number only: makers use the same pin names for different pins.
    #[serde(skip_serializing_if = "Option::is_none")]
    by_pad: Option<bool>,
    /// Name MCU port pins "PA5" by their function.
    #[serde(skip_serializing_if = "Option::is_none")]
    gpio: Option<bool>,
    /// Role -> pin names used for it in symbols.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    functions: BTreeMap<String, Vec<String>>,
    /// Pad number -> role when the symbol does not name its pins.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pads: BTreeMap<String, String>,
    /// Datasheet pinouts. The chip obeys these, whatever the symbol says.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    package: Vec<Package>,
    /// Figures of the datasheet. They become params of the part.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "figures")]
    rules: BTreeMap<String, Figure>,
    /// Settings of the model that are no figures of a datasheet.
    #[serde(skip_serializing_if = "Map::is_empty")]
    params: Map<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cell: Vec<Cell>,
    /// Capacitors that the part needs at its pins.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    capacitor: Vec<Capacitor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<ValueOf>,
    /// The value is missing or unreadable and that is fine: say this in the coverage report.
    #[serde(skip_serializing_if = "Option::is_none")]
    value_optional: Option<String>,
    /// Something about the model is a guess for this part: say this in the coverage report.
    #[serde(skip_serializing_if = "Option::is_none")]
    assumed: Option<String>,
    /// Remark for the coverage report.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

/// A `Match` with everything it takes over from its entry.
#[derive(Debug, Clone, Default)]
pub struct Rule {
    pub model: String,
    pub kind: Kind,
    pub when: Vec<Condition>,
    pub params: Map<String, Value>,
    pub value: Option<ValueOf>,
    pub value_optional: Option<String>,
    pub assumed: Option<String>,
    pub note: Option<String>,
    pub gpio: bool,
    pub by_pad: bool,
    pub functions: BTreeMap<String, Vec<String>>,
    pub pads: BTreeMap<String, String>,
    pub package: Vec<Package>,
}

/// `volts = 3.3` is a figure too, only nobody knows where it stands: enough to try a part, and `verify` asks for the rest.
fn figures<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, Figure>, D::Error> {
    use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
    use serde::de::{Error, MapAccess, SeqAccess, Visitor};

    struct Written(Figure);
    struct Reader;
    fn bare<E>(value: impl Into<Value>) -> Result<Written, E> {
        let (value, nothing) = (value.into(), String::new());
        Ok(Written(Figure {
            value,
            datasheet: nothing.clone(),
            page: None,
            source: nothing.clone(),
            quote: Vec::new(),
            derived: nothing,
        }))
    }
    impl<'de> Visitor<'de> for Reader {
        type Value = Written;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a figure: 3.3, or { value = 3.3, page = 4, source = \"table 6\", quote = \"...\" }")
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Written, A::Error> {
            Figure::deserialize(MapAccessDeserializer::new(map)).map(Written)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, list: A) -> Result<Written, A::Error> {
            bare(Value::deserialize(SeqAccessDeserializer::new(list))?)
        }
        fn visit_f64<E: Error>(self, value: f64) -> Result<Written, E> {
            bare(value)
        }
        fn visit_i64<E: Error>(self, value: i64) -> Result<Written, E> {
            bare(value)
        }
        fn visit_u64<E: Error>(self, value: u64) -> Result<Written, E> {
            bare(value)
        }
        fn visit_bool<E: Error>(self, value: bool) -> Result<Written, E> {
            bare(value)
        }
        fn visit_str<E: Error>(self, value: &str) -> Result<Written, E> {
            bare(value)
        }
    }
    impl<'de> Deserialize<'de> for Written {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserializer.deserialize_any(Reader)
        }
    }
    let written = BTreeMap::<String, Written>::deserialize(deserializer)?;
    Ok(written.into_iter().map(|(name, Written(figure))| (name, figure)).collect())
}

/// Figures as plain params: `{ vref = { value = 0.8, source = "7.5" } }` -> `{ vref = 0.8 }`.
fn plain(rules: &BTreeMap<String, Figure>) -> Map<String, Value> {
    rules.iter().map(|(name, figure)| (name.clone(), figure.value.clone())).collect()
}

fn add_cells(params: &mut Map<String, Value>, cells: &[Cell]) {
    if !cells.is_empty() {
        params.insert("cells".to_owned(), serde_json::to_value(cells).unwrap_or_default());
    }
}

/// A variant that lists its own has none of those of the entry.
fn add_capacitors(params: &mut Map<String, Value>, capacitors: &[Capacitor]) {
    if !capacitors.is_empty() {
        params.insert(board::needs::PARAM.to_owned(), serde_json::to_value(capacitors).unwrap_or_default());
    }
}

impl Entry {
    /// Params a part gets when nothing but the entry is known.
    pub fn defaults(&self) -> Map<String, Value> {
        let mut params = plain(&self.rules);
        params.extend(self.params.clone());
        add_cells(&mut params, &self.cell);
        add_capacitors(&mut params, &self.capacitor);
        params
    }

    /// `own` with everything it takes over from this entry.
    pub fn resolve(&self, own: &Match) -> Rule {
        let mut params = self.defaults();
        params.extend(plain(&own.rules));
        params.extend(own.params.clone());
        add_cells(&mut params, &own.cell);
        add_capacitors(&mut params, &own.capacitor);
        let mut functions = self.functions.clone();
        functions.extend(own.functions.clone());
        Rule {
            model: if own.model.is_empty() { self.model.clone() } else { own.model.clone() },
            kind: own.kind.or(self.kind).unwrap_or_default(),
            when: own.when.clone(),
            params,
            value: own.value.or(self.value),
            value_optional: own.value_optional.clone().or_else(|| self.value_optional.clone()),
            assumed: own.assumed.clone().or_else(|| self.assumed.clone()),
            note: own.note.clone().or_else(|| self.note.clone()),
            gpio: own.gpio.or(self.gpio).unwrap_or_default(),
            by_pad: own.by_pad.or(self.by_pad).unwrap_or_default(),
            functions,
            pads: if own.pads.is_empty() { self.pads.clone() } else { own.pads.clone() },
            package: if own.package.is_empty() { self.package.clone() } else { own.package.clone() },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_figure_may_stand_alone() {
        let entry = |rules: &str| {
            Entry::parse(
                &format!("name = \"X\"\ndescription = \"Y\"\nstatus = \"assumed\"\nmodel = \"Ldo\"\n[rules]\n{rules}\n"),
                "x/part.toml",
            )
        };
        let read =
            entry("volts = 3.3\nsteps = 4\nsupply = [1.8, 5.5]\nvin_max = { value = 6, page = 3, quote = \"6 V\" }").unwrap();
        let value = |name: &str| read.rules[name].value.clone();
        assert_eq!((value("volts"), value("steps"), value("supply")), (3.3.into(), 4.into(), serde_json::json!([1.8, 5.5])));
        assert_eq!((read.rules["volts"].page, read.rules["vin_max"].page), (None, Some(3)));
        // a mistake is named, with its line
        for (rules, line, says) in [("volts = { page = 3 }", 6, "value"), ("a = 1\nvolts = { value = 3, pages = 3 }", 7, "pages")]
        {
            let problem = entry(rules).unwrap_err();
            assert!(problem.line == line && problem.message.contains(says), "{problem}");
        }
    }
}

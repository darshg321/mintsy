//! A new entry from what a schematic knows about a part. What only the datasheet or a person knows is left as "?", and
//! `problems` names every one of these places.
use crate::check::OPEN;
use crate::models::{self, Model};
use crate::store::PART;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// A part as its symbol on a schematic describes it.
#[derive(Debug, Clone, Default)]
pub struct Unknown {
    pub reference: String,
    pub value: String,
    /// "`Sensor_Temperature:TMP117`"
    pub symbol: String,
    pub footprint: String,
    pub description: String,
    /// Everything else that is written at the symbol, by name.
    pub fields: Vec<(String, String)>,
    pub pads: Vec<Pad>,
    /// What the nets and the footprint say about the pads, for models whose pins no symbol names: name of the model, pad -> its pin.
    pub drawn: BTreeMap<String, BTreeMap<String, String>>,
}
#[derive(Debug, Clone, Default)]
pub struct Pad {
    pub number: String,
    /// Name of the pin in the symbol.
    pub name: String,
    /// "`power_in`", "bidirectional"...
    pub kind: String,
}

impl Unknown {
    fn field(&self, names: &[&str]) -> Option<&str> {
        let letters = |text: &str| text.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        let found =
            names.iter().find_map(|name| self.fields.iter().find(|(own, value)| letters(own) == *name && !is_nothing(value)));
        found.map(|(_, value)| value.trim())
    }
    /// The maker's part number, or what is most like one: "TMP117AIDRVR".
    pub fn number(&self) -> Option<&str> {
        let named = [
            "mpn",
            "manufacturerpartnumber",
            "mfrpartnumber",
            "mfrpart",
            "partnumber",
            "manufacturerpart",
            "mfgpartnumber",
            "partno",
        ];
        let symbol = self.symbol.rsplit(':').next();
        let is_number = |text: &&str| {
            text.len() >= 4 && text.chars().any(|c| c.is_ascii_digit()) && text.chars().any(|c| c.is_ascii_alphabetic())
        };
        // the order number of a shop is no name: "C133056"
        self.field(&named)
            .filter(|number| !is_lcsc(number))
            .or_else(|| [Some(self.value.trim()), symbol].into_iter().flatten().find(is_number))
            .or(symbol)
    }
    fn maker(&self) -> Option<&str> {
        self.field(&["manufacturer", "manufacturername", "mfr", "mfg", "maker", "vendor"])
    }
    fn lcsc(&self) -> Option<&str> {
        self.fields.iter().map(|(_, value)| value.trim()).find(|value| is_lcsc(value))
    }
    fn datasheet(&self) -> Option<&str> {
        self.field(&["datasheet", "datasheeturl", "datasheetlink"]).filter(|url| url.starts_with("http"))
    }
}

fn is_lcsc(text: &str) -> bool {
    text.strip_prefix('C').is_some_and(|rest| rest.len() > 2 && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn is_nothing(text: &str) -> bool {
    matches!(text.trim(), "" | "~" | "?" | "-" | "N/A" | "n/a")
}

/// "TMP117AIDRVR" -> "tmp117aidrvr"
pub fn id_of(name: &str) -> String {
    let mut id = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c.to_ascii_lowercase());
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    id.trim_end_matches('-').to_owned()
}

/// "~{CS}" -> "CS", "SDA/SDI" -> "SDA"
fn role(name: &str) -> String {
    let name: String = name.chars().filter(|c| !matches!(c, '~' | '{' | '}' | '#' | ' ')).collect();
    name.split(['/', '(']).next().unwrap_or_default().to_ascii_uppercase()
}

/// The pin names of a new model for this part, each once.
pub fn roles(part: &Unknown) -> Vec<String> {
    let mut roles: Vec<String> = Vec::new();
    for role in part.pads.iter().map(|pad| new_role(part, pad)) {
        if !roles.contains(&role) {
            roles.push(role);
        }
    }
    roles
}

/// What a new model calls a pad. A chip on I2C has the names that `kit::bus::shell` knows, whatever its symbol says: VDD and GND.
fn new_role(part: &Unknown, pad: &Pad) -> String {
    if pad.name.is_empty() {
        return pad.number.clone();
    }
    let own = role(&pad.name);
    let has = |wanted: &str| part.pads.iter().any(|pad| role(&pad.name) == wanted);
    let same = [("VDD", ["VCC", "V+", "VS", "VIN", "3V3"].as_slice()), ("GND", ["VSS", "V-", "AGND"].as_slice())];
    let usual = same.iter().find(|(usual, names)| !has(usual) && names.contains(&own.as_str()));
    match usual {
        Some((usual, _)) if has("SCL") && has("SDA") => (*usual).to_owned(),
        _ => own,
    }
}

/// "Package_SON:WSON-6-1EP_2x2mm" -> "*WSON-6*"
fn footprint(name: &str) -> String {
    let name = name.rsplit(':').next().unwrap_or_default();
    let name = name.split('_').next().unwrap_or_default();
    let mut words = name.split('-');
    let first = words.next().unwrap_or_default();
    let count = words.next().filter(|word| word.bytes().next().is_some_and(|b| b.is_ascii_digit()));
    if first.is_empty() {
        OPEN.to_owned()
    } else {
        format!("*{}*", count.map_or(first.to_owned(), |count| format!("{first}-{count}")))
    }
}

fn quoted(text: &str) -> String {
    toml::Value::String(text.trim().to_owned()).to_string()
}

/// The model of a new entry: its name, its row unless it is still to be written, and the figures it needs.
pub type Wanted<'a> = (&'a str, Option<&'a Model>, &'a [&'a str]);

/// What the entry is called. "TMP117MAIDRVR" is one of many ways to order a TMP117, so the name of a model of its own is better.
fn name_of<'a>(part: &'a Unknown, model: Option<&'a str>) -> Option<&'a str> {
    let number = part.number()?;
    let is_start = |model: &&str| number.get(..model.len()).is_some_and(|start| start.eq_ignore_ascii_case(model));
    Some(model.filter(is_start).unwrap_or(number))
}

/// The text of the entry.
pub fn text(part: &Unknown, model: Option<Wanted>) -> String {
    let number = part.number().unwrap_or(OPEN);
    let name_of_it = name_of(part, model.map(|(name, ..)| name)).unwrap_or(OPEN);
    let or_open = |text: Option<&str>| quoted(text.filter(|text| !is_nothing(text)).unwrap_or(OPEN));
    let (name, row, needs) = model.unwrap_or((OPEN, None, &[]));
    let mut out = String::new();
    let mut line = |text: std::fmt::Arguments| {
        let _ = writeln!(out, "{text}");
    };
    line(format_args!(
        "# Made from the symbol of {}, {}. Every \"?\" is still to be filled in from the datasheet;",
        part.reference,
        quoted(&part.symbol)
    ));
    line(format_args!(
        "# `boardsim parts check {}` names them. A figure says where it stands: page of the PDF file, table, and the",
        id_of(name_of_it)
    ));
    line(format_args!("# words or numbers as printed there; `...` leaves something out."));
    line(format_args!("name = {}", quoted(name_of_it)));
    line(format_args!("description = {}", or_open(Some(&part.description))));
    line(format_args!("manufacturer = {}", or_open(part.maker())));
    line(format_args!("parts = [{}]", quoted(number)));
    line(format_args!("lcsc = [{}]", part.lcsc().map_or_default(quoted)));
    line(format_args!(
        "status = \"assumed\"                       # \"tested\" once `parts verify` and tests agree with the datasheet"
    ));
    line(format_args!("leaves_out = \"?\"                         # what the simulation does not do"));
    match (name, row) {
        (OPEN, _) => line(format_args!(
            "model = \"?\"                              # `parts models` lists them; `parts new --model NAME` makes one"
        )),
        (name, _) => line(format_args!("model = {}", quoted(name))),
    }
    line(format_args!("\n[[datasheet]]"));
    line(format_args!(
        "title = \"?\"                              # number of the document; it is kept as datasheets/<title>.pdf"
    ));
    line(format_args!("revision = \"\""));
    line(format_args!("url = {}", or_open(part.datasheet())));
    line(format_args!("sha256 = \"\"                              # `parts fetch` writes it"));

    line(format_args!("\n[rules]"));
    let is_logic = needs.contains(&"cells");
    let figures: Vec<&str> = if is_logic { vec!["supply", "input_max", "levels", "ohms"] } else { needs.to_vec() };
    for figure in &figures {
        line(format_args!("{figure} = {{ value = \"?\", page = 0, source = \"?\", quote = \"?\" }}"));
    }
    if figures.is_empty() {
        line(format_args!(
            "# supply = {{ value = [1.8, 5.5], page = 4, source = \"table 6.3\", quote = \"Supply voltage ... 1.8 3.3 5.5 V\" }}"
        ));
    }

    if row.is_some_and(|row| row.roles.iter().any(|role| ["OUT", "VOUT", "SW", "BAT"].contains(role)) && !row.supplies.is_empty())
    {
        line(format_args!(
            "\n# Capacitors that the data sheet asks for. Many regulators oscillate without; uf = 0 if it says that none is needed."
        ));
        line(format_args!("# [[capacitor]]"));
        line(format_args!(
            "# at = \"OUT\"                             # a pin, or \"coil\" for the output behind the coil at SW"
        ));
        line(format_args!("# uf = 1.0                               # the smallest that will do"));
        line(format_args!(
            "# without = \"oscillates\"                 # or \"fails\": it is required; leave it out if it is only advised"
        ));
        line(format_args!("# page = 1"));
        line(format_args!("# source = \"?\""));
        line(format_args!("# quote = \"?\""));
    }

    if is_logic {
        line(format_args!(
            "\n# The function table; `parts guide entry` explains the letters. One [[cell]] for each kind of gate in the chip."
        ));
        line(format_args!("[[cell]]"));
        line(format_args!(
            "in = [\"?\"]                               # [\"1A\", \"1B\"], or [\"#A\", \"#B\"] with units = \"1234\""
        ));
        line(format_args!("out = [\"?\"]                              # [\"1Y\"]"));
        line(format_args!("rows = [\"?\"]                             # [\"HH:L\", \"LX:H\", \"XL:H\"]"));
        line(format_args!("page = 0"));
        line(format_args!("source = \"\""));
        line(format_args!("quote = \"?\""));
    }
    line(format_args!(
        "\n# From the symbol. The chip obeys this, whatever a symbol says, so compare it with the pinout of the datasheet."
    ));
    line(format_args!("[[package]]"));
    line(format_args!("footprint = [{}]                    # {}", quoted(&footprint(&part.footprint)), part.footprint));
    line(format_args!("page = 0"));
    line(format_args!("source = \"\""));
    line(format_args!("quote = \"?\"                              # or a list, one line of the table for each pad"));
    line(format_args!("[package.pads]"));
    for pad in &part.pads {
        let own = role(&pad.name);
        let drawn = row.and_then(|row| part.drawn.get(row.name)?.get(&pad.number)).cloned();
        let known = match row {
            Some(_) if drawn.is_some() => drawn,
            Some(row) if row.roles.is_empty() => Some(pad.number.clone()),
            Some(row) => known_role(row, &own),
            None => Some(new_role(part, pad)),
        };
        let note =
            [pad.name.as_str(), pad.kind.as_str()].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(", ");
        line(format_args!("{} = {:<16} # symbol: {note}", quoted(&pad.number), quoted(known.as_deref().unwrap_or(OPEN))));
    }
    if row.is_some_and(|row| row.name == "Switch") && part.pads.len() > 2 {
        line(format_args!("# Pads that are one piece of metal get the same name: 1 is one side of the contact, 2 the other."));
    }
    if let Some(row) = row.filter(|row| !row.roles.is_empty() && row.roles.len() <= 60) {
        line(format_args!("# {} has the pins {}", row.name, row.roles.join(", ")));
    }

    line(format_args!("\n[[match]]"));
    line(format_args!("when = [{{ id = [{}] }}]", quoted(&format!("{name_of_it}*"))));
    out
}

/// The pin of the model that a name in a symbol means.
fn known_role(model: &Model, own: &str) -> Option<String> {
    let is = |name: &str| model.roles.contains(&name);
    if is(own) || models::gpio_name(own).is_some() {
        return Some(own.to_owned());
    }
    const SAME: &[&[&str]] = &[
        &["VDD", "VCC", "V+", "VS", "VIN", "IN", "3V3", "AVDD", "DVDD"],
        &["GND", "VSS", "V-", "AGND", "DGND", "GROUND"],
        &["SCL", "SCK", "SCLK", "CLK"],
        &["SDA", "SDI", "MOSI", "DI", "DIN"],
        &["SDO", "MISO", "DO", "DOUT"],
        &["CS", "CSB", "NCS", "SS", "CSN"],
        &["OUT", "VOUT"],
        &["EN", "CE", "SHDN", "ENABLE"],
        &["EP", "PAD", "EPAD", "THERMAL"],
        &["DP", "D+", "USB_DP", "USB_D+", "D_P", "DP1", "DP2"],
        &["DM", "D-", "DN", "USB_DM", "USB_DN", "USB_D-", "D_N", "DN1", "DN2"],
        &["VBUS", "VUSB"],
        &["SHIELD", "SHELL", "CHASSIS"],
    ];
    let family = SAME.iter().find(|family| family.contains(&own))?;
    family.iter().find(|name| is(name)).map(|name| (*name).to_owned())
}

/// How well the pins of a part and those of a model go together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    /// Pads of the part that the model has a pin for.
    pub known: usize,
    /// Pins that the model cannot do without, and that the part has not.
    pub lacking: usize,
}
pub fn fit(part: &Unknown, model: &Model) -> Fit {
    let roles: Vec<String> = part.pads.iter().filter_map(|pad| known_role(model, &role(&pad.name))).collect();
    let lacking = model.required.iter().filter(|needed| !roles.iter().any(|role| role == *needed)).count();
    Fit { known: roles.iter().filter(|role| model.roles.contains(&role.as_str())).count(), lacking }
}

/// The file that `write` makes for this part.
pub fn file_of(part: &Unknown, model: Option<&str>, into: &Path) -> Result<PathBuf, String> {
    let name = name_of(part, model);
    let id = id_of(name.ok_or_else(|| format!("{} has no value, part number or symbol to call it by", part.reference))?);
    Ok(into.join(id).join(PART))
}

/// Writes the entry into the library folder `into` and returns its file. Nothing that is there is changed.
pub fn write(part: &Unknown, model: Option<Wanted>, into: &Path) -> Result<PathBuf, String> {
    let file = file_of(part, model.map(|(name, ..)| name), into)?;
    if host::fs::exists(&file) {
        return Err(format!("{} is there already: edit it, `parts check` says what is missing", file.display()));
    }
    let failed = |error: std::io::Error| format!("cannot write {}: {error}", file.display());
    host::fs::create_dir_all(file.parent().unwrap_or(into)).map_err(failed)?;
    host::fs::write(&file, text(part, model)).map_err(failed)?;
    Ok(file)
}

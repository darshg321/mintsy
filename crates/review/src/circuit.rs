//! What nets and parts are for, as far as the board file, the schematic and the library tell.
use crate::maker::Range;
use kicad::Loaded;
use kicad::layout::{Layout, NetId, Pad, Part};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Ground,
    Supply,
    Signal,
}

#[derive(Debug, Clone)]
pub struct Net {
    pub role: Role,
    /// Voltage against ground, if its name or a run tells.
    pub volts: Option<f64>,
    /// Indexes into the lists of `Layout`.
    pub pads: Vec<usize>,
    pub tracks: Vec<usize>,
    pub vias: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Resistor,
    Capacitor,
    Inductor,
    Ferrite,
    Crystal,
    Diode,
    /// Diodes or arrays against static discharge.
    Protector,
    Connector,
    Switch,
    Processor,
    Chip,
    TestPoint,
    Other,
    /// Its place is there, but nobody puts the part on: it does nothing.
    Absent,
}

/// What the library says about a part.
#[derive(Debug, Clone, Default)]
pub struct Known {
    pub model: String,
    /// Folder of its entry: "mcu", "diodes".
    pub category: String,
    /// What the entry says it is.
    pub about: String,
    pub params: Map<String, Value>,
}

#[derive(Debug, Default)]
pub struct Circuit {
    pub nets: Vec<Net>,
    pub classes: Vec<Class>,
    /// By reference. Empty for a board file without the rest of its project.
    pub known: BTreeMap<String, Known>,
}

/// The last part of a name like "/power/+3V3".
pub fn plain(net: &str) -> &str {
    net.rsplit('/').next().unwrap_or(net)
}

pub fn is_ground(net: &str) -> bool {
    let name = plain(net).trim_start_matches(['+', '-']).to_uppercase();
    let is_word =
        |word: &str| matches!(word, "GND" | "VSS" | "VSSA" | "0V" | "EARTH" | "GROUND" | "AGND" | "DGND" | "PGND" | "SGND");
    is_word(&name) || name.split(['_', '-', '.']).any(|word| is_word(word) || word.starts_with("GND") && word.len() <= 5)
}

/// "+3V3" is 3.3, "5V" is 5, "VBUS" is 5. `None` if a name says nothing.
pub fn volts(net: &str) -> Option<f64> {
    let name = plain(net).to_uppercase();
    if name.starts_with("VBUS") || name.starts_with("+VBUS") {
        return Some(5.0);
    }
    let bytes = name.as_bytes();
    for (at, _) in name.match_indices('V') {
        let before = &name[..at];
        let digits = before.len() - before.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.').len();
        if digits == 0 {
            continue;
        }
        // "PV12V" or "R12V" would be a number of something else
        let ahead = before[..before.len() - digits].chars().last();
        if ahead.is_some_and(char::is_alphanumeric) {
            continue;
        }
        let whole: f64 = before[before.len() - digits..].parse().ok()?;
        let tail: String = name[at + 1..].chars().take_while(char::is_ascii_digit).collect();
        // "3V3" but not "5V_1"
        let part = if bytes.get(at + 1).is_some_and(u8::is_ascii_digit) && tail.len() <= 2 {
            tail.parse::<f64>().ok()? / 10f64.powi(tail.len() as i32)
        } else {
            0.0
        };
        return Some((whole + part) * if name.starts_with('-') { -1.0 } else { 1.0 });
    }
    None
}

/// Whether a name looks like one of a supply.
fn is_supply_name(net: &str) -> bool {
    let name = plain(net).to_uppercase();
    let bare = name.trim_start_matches(['+', '-']);
    name.starts_with('+') && name.len() > 1 && !name.ends_with(['+', '-'])
        || ["VCC", "VDD", "VBUS", "VBAT", "VIN", "VSYS", "VMOT", "AVDD", "DVDD", "VAA"].iter().any(|word| bare.starts_with(word))
        || volts(net).is_some() && bare.starts_with(|c: char| c.is_ascii_digit())
}

impl Class {
    /// Whether it drives lines and takes a supply.
    pub fn is_chip(self) -> bool {
        matches!(self, Self::Chip | Self::Processor)
    }
}

impl Circuit {
    pub fn new(layout: &Layout, loaded: Option<&Loaded>) -> Self {
        let known = loaded.map_or_else(BTreeMap::new, known);
        let mut nets: Vec<Net> = layout
            .nets
            .iter()
            .map(|name| Net {
                role: if is_ground(name) { Role::Ground } else { Role::Signal },
                volts: volts(name).filter(|_| is_supply_name(name)),
                pads: Vec::new(),
                tracks: Vec::new(),
                vias: Vec::new(),
            })
            .collect();
        let mut add = |net: Option<NetId>, index: usize, list: fn(&mut Net) -> &mut Vec<usize>| {
            if let Some(net) = net.and_then(|net| nets.get_mut(net)) {
                list(net).push(index);
            }
        };
        layout.pads.iter().enumerate().for_each(|(index, pad)| add(pad.net, index, |net| &mut net.pads));
        layout.tracks.iter().enumerate().for_each(|(index, track)| add(track.net, index, |net| &mut net.tracks));
        layout.vias.iter().enumerate().for_each(|(index, via)| add(via.net, index, |net| &mut net.vias));
        for (id, net) in nets.iter_mut().enumerate().filter(|(_, net)| net.role == Role::Signal) {
            let is_fed = net.pads.iter().any(|pad| layout.pads[*pad].pin_type == "power_out");
            let users = net.pads.iter().filter(|pad| layout.pads[**pad].pin_type == "power_in").count();
            // the switched side of a converter is no supply, though its pin gives power
            let is_switched = |pad: &usize| {
                let name = layout.pads[*pad].function.to_uppercase();
                matches!(name.trim_end_matches(|c: char| c.is_ascii_digit()), "SW" | "LX" | "PH" | "PHASE" | "SWITCH" | "VSW")
            };
            if net.pads.iter().any(is_switched) {
                continue;
            }
            if is_supply_name(&layout.nets[id]) || is_fed && net.pads.len() > 2 || users >= 2 {
                net.role = Role::Supply;
            }
        }
        let class = |(index, part): (usize, &Part)| {
            let own = class(part, layout.pads_of(index), known.get(&part.reference));
            // a socket that is put on by hand is marked like this too, and something may be plugged into bare holes
            let stays = part.is_fitted || matches!(own, Class::Connector | Class::TestPoint);
            if stays { own } else { Class::Absent }
        };
        let classes = layout.parts.iter().enumerate().map(class);
        let classes = classes.collect();
        Self { nets, classes, known }
    }

    pub fn net(&self, net: Option<NetId>) -> Option<&Net> {
        self.nets.get(net?)
    }

    pub fn role(&self, net: Option<NetId>) -> Option<Role> {
        self.net(net).map(|net| net.role)
    }

    /// Farads, ohms or henries of a part.
    pub fn value(&self, part: &Part, unit: &str) -> Option<f64> {
        self.known.get(&part.reference)?.params.get(unit)?.as_f64()
    }
}

fn known(loaded: &Loaded) -> BTreeMap<String, Known> {
    let entries: BTreeMap<&str, &str> =
        loaded.coverage.iter().map(|part| (part.reference.as_str(), part.entry.as_str())).collect();
    let parts = loaded.spec.parts.iter().filter(|part| !part.external);
    let known = parts.map(|part| {
        let id = entries.get(part.reference.as_str()).copied().unwrap_or_default();
        let head = loaded.library.head(id);
        // the figures of the entry count also where its model is missing or not compiled
        let mut params = loaded.library.entry(id).map_or_else(Map::new, library::Entry::defaults);
        params.extend(part.params.clone());
        let own = Known {
            model: part.model.clone(),
            category: head.map_or_else(String::new, |head| head.category.clone()),
            about: head.map_or_else(String::new, |head| head.description.clone()),
            params,
        };
        (part.reference.clone(), own)
    });
    known.collect()
}

fn class(part: &Part, pads: &[Pad], known: Option<&Known>) -> Class {
    let letters: String = part.reference.chars().take_while(char::is_ascii_alphabetic).collect();
    let footprint = part.footprint.to_uppercase();
    let (model, category) = known.map_or(("", ""), |known| (known.model.as_str(), known.category.as_str()));
    let is = |words: &[&str]| words.iter().any(|word| footprint.contains(word));
    let about = known.map_or("", |known| known.about.as_str());
    let text = format!("{} {} {about}", part.value, part.description).to_uppercase();
    let copper = pads.iter().filter(|pad| pad.layers != 0).count();
    match model {
        "Resistor" => return Class::Resistor,
        "Capacitor" => return Class::Capacitor,
        "Crystal" => return Class::Crystal,
        "Connector" | "UsbConnector" => return Class::Connector,
        "Switch" => return Class::Switch,
        "Ferrite" if letters == "FB" || text.contains("BEAD") || part.value.to_uppercase().contains("MHZ") => {
            return Class::Ferrite;
        }
        _ => {}
    }
    if category == "mcu" || category == "cores" {
        return Class::Processor;
    }
    let is_guard = [
        "ESD",
        "TVS",
        "ELECTROSTATIC",
        "TRANSIENT",
        "USBLC",
        "PRTR",
        "SRV05",
        "SP05",
        "TPD4",
        "TPD2",
        "TPD1",
        "RCLAMP",
        "PESD",
        "SMAJ",
        "SMBJ",
        "SMF",
    ];
    if is_guard.iter().any(|word| text.contains(word)) && copper >= 2 && !matches!(letters.as_str(), "J" | "P" | "R" | "C") {
        return Class::Protector;
    }
    if is(&["CONNECTOR", "USB_C", "USB-C", "USB_MICRO", "USB_MINI", "USB_A", "PINHEADER", "PINSOCKET"]) {
        return Class::Connector;
    }
    match letters.as_str() {
        "TP" => Class::TestPoint,
        "R" | "RN" | "RV" => Class::Resistor,
        "C" => Class::Capacitor,
        "FB" => Class::Ferrite,
        "L" if text.contains("FERRITE") || text.contains("BEAD") => Class::Ferrite,
        "L" => Class::Inductor,
        "X" | "Y" if is(&["CRYSTAL"]) || copper <= 4 => Class::Crystal,
        "D" | "LED" | "Z" => Class::Diode,
        "J" | "P" | "CN" | "CON" | "USB" | "X" | "JP" => Class::Connector,
        "SW" | "S" | "BTN" | "KEY" => Class::Switch,
        "U" | "IC" if copper > 2 => Class::Chip,
        _ if is(&["TESTPOINT"]) => Class::TestPoint,
        _ => Class::Other,
    }
}

/// Copper distance that a voltage asks for, in millimetres: IPC-2221, table 6-1, outside under a coating (B4)
/// and pads and pins without one (A6), with the numbers of the newest revision, as in `KiCad`'s calculator.
pub fn distance_for(volts: f64, is_bare: bool) -> f64 {
    const ROWS: [(&str, f64, f64); 8] = [
        ("0-15", 0.075, 0.13),
        ("15-30", 0.075, 0.25),
        ("30-50", 0.13, 0.4),
        ("50-100", 0.13, 0.5),
        ("100-150", 0.4, 0.8),
        ("150-250", 0.4, 0.8),
        ("250-300", 0.4, 0.8),
        ("300-500", 0.8, 1.5),
    ];
    let volts = volts.abs();
    let row = ROWS.iter().find(|(range, ..)| Range::parse(range).is_some_and(|range| range.holds(volts)));
    match row {
        Some((_, covered, bare)) => {
            if is_bare {
                *bare
            } else {
                *covered
            }
        }
        // each volt above 500 adds 3.05 um in both columns
        None => (if is_bare { 1.5 } else { 0.8 }) + (volts - 500.0) * 0.003_05,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_supplies() {
        let known =
            [("+3V3", 3.3), ("/power/+5V", 5.0), ("12V", 12.0), ("+1.8V", 1.8), ("VDD_1V2", 1.2), ("VBUS", 5.0), ("-12V", -12.0)];
        for (name, value) in known {
            assert!(volts(name).is_some_and(|own| (own - value).abs() < 1e-9), "{name}: {:?}", volts(name));
        }
        assert_eq!([volts("VCC"), volts("LEVEL"), volts("ADC_V_ESC"), volts("REV12")], [None; 4]);
        assert!(is_ground("GND") && is_ground("/adc/AGND") && is_ground("GND_USB") && is_ground("VSS") && !is_ground("SIGND"));
        assert!(is_supply_name("+BATT") && is_supply_name("-12V") && !is_supply_name("USB_D+") && !is_supply_name("D+"));
    }

    #[test]
    fn distances_for_voltages() {
        assert_eq!((distance_for(5.0, false), distance_for(24.0, true), distance_for(-48.0, true)), (0.075, 0.25, 0.4));
        assert_eq!((distance_for(120.0, false), distance_for(325.0, true)), (0.4, 1.5));
        assert!((distance_for(600.0, false) - 1.105).abs() < 1e-9);
    }
}

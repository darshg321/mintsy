//! Capacitors that data sheets ask for: at the output of a regulator, which may oscillate without one, at its input, at the pins
//! of a charge pump, at the core supply of a processor. What a part asks for stands in its entry (`[[capacitor]]`), what is there in
//! the netlist. How far away it is only the layout knows: that is for the review.
use crate::finding::{Kind, Story};
use crate::solver::NONE;
use crate::state::Core;
use crate::{BoardSpec, PartSpec, PinId, Severity};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Param in which the entry of a part hands over its list.
pub const PARAM: &str = "capacitors";
/// In place of a pin: the output of a converter that has no pin there, behind the coil at `SW`.
pub const BEHIND_COIL: &str = "coil";
const SWITCHED: &str = "SW";
/// Goes with the part and the net when such a capacitor is reported. The same part may have another trouble at the same net, a short
/// for example, and neither may hide the other.
pub const CAPACITOR: &str = "its capacitor";
/// How every finding about them ends, but for one word.
const SHEET: &str = "its data sheet a";
/// A resistor, closed jumper or shunt up to here is a piece of wire, in ohms.
const WIRE: f64 = 0.1;
/// Values are 10 to 20 % apart and have a tolerance of that size: 20 uF are 22 uF.
const ROUNDED: f64 = 0.8;
/// Less than this part of what is asked for is as good as nothing.
const NOTHING: f64 = 0.1;
/// Below this part of what is asked for nobody can say that it is nearly enough.
const SHORT: f64 = 0.5;
/// So much of its value a ceramic capacitor may have lost at the voltage it is used at: with less than half too much, nobody can tell.
const LEFT: f64 = 0.5;

/// What happens without the capacitor, by the words of the data sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Without {
    /// It is recommended.
    #[default]
    Worse,
    /// It is required.
    Fails,
    /// It is required for stability.
    Oscillates,
}

/// One capacitor that a data sheet asks for.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Need {
    /// Pin by its role, or `BEHIND_COIL`.
    pub at: String,
    /// Pin at its other end; the ground if there is none.
    #[serde(default)]
    pub to: String,
    /// The smallest that will do, in microfarads. 0: the data sheet says that none is needed.
    pub uf: f64,
    /// What has to be left of it under voltage and at all temperatures.
    #[serde(default)]
    pub left_uf: Option<f64>,
    /// The largest that it works with.
    #[serde(default)]
    pub uf_max: Option<f64>,
    /// Range of the series resistance, in ohms.
    #[serde(default)]
    pub ohms: Option<[f64; 2]>,
    /// How near it has to be, in millimetres.
    #[serde(default)]
    pub mm: Option<f64>,
    /// The page on which the data sheet asks for it to be close to the pin, if it gives no distance.
    #[serde(default)]
    pub close: Option<u32>,
    /// Smaller ones may do, says the data sheet, or it names this one only as its example.
    #[serde(default)]
    pub smaller: bool,
    #[serde(default)]
    pub without: Without,
}

impl Need {
    /// Everything that a part asks for.
    pub fn of(part: &PartSpec) -> Vec<Self> {
        let list = part.params.get(PARAM).and_then(|list| list.as_array());
        list.into_iter().flatten().filter_map(|own| Self::deserialize(own).ok()).collect()
    }
}

/// What stands where a part asks for a capacitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Has {
    Enough,
    /// Some, but less than the data sheet asks for.
    Less,
    Nothing,
    /// More than the part works with.
    TooMuch,
    /// Something is there that does not say how large it is.
    Unclear,
}

/// A capacitor that a part asks for, and what the board has there.
#[derive(Debug, Clone)]
pub struct Asked {
    pub part: String,
    pub value: String,
    /// Pads of the part that ask.
    pub pads: Vec<String>,
    /// Empty if the pin is not connected.
    pub net: String,
    /// The net of the other end, `None` for the ground.
    pub to: Option<String>,
    pub need: Need,
    /// Capacitors that are there, with their farads.
    pub there: Vec<(String, f64)>,
    /// Capacitors whose value nobody can read.
    pub unclear: Vec<String>,
}

impl Asked {
    pub fn microfarads(&self) -> f64 {
        self.there.iter().fold(0.0, |sum, (_, farads)| sum + farads * 1e6)
    }

    /// By the values in the schematic. `there` may be cut down to those that count.
    pub fn has(&self) -> Has {
        let own = self.microfarads();
        if self.need.uf_max.is_some_and(|most| own * LEFT > most) {
            Has::TooMuch
        } else if own >= self.need.uf * ROUNDED {
            Has::Enough
        } else if !self.unclear.is_empty() {
            Has::Unclear
        } else if own < self.need.uf * NOTHING {
            Has::Nothing
        } else {
            Has::Less
        }
    }

    /// "22 µF, without which it may oscillate"
    pub fn wants(&self) -> String {
        let amount = readable(self.need.uf);
        match self.need.without {
            Without::Oscillates => format!("{amount}, without which it may oscillate"),
            Without::Fails => format!("{amount}, required"),
            Without::Worse => format!("{amount}, recommended"),
        }
    }
}

/// Microfarads for people: "4.7 µF", "100 nF".
pub fn readable(uf: f64) -> String {
    let (value, unit) = if uf == 0.0 || uf >= 1.0 {
        (uf, "µF")
    } else if uf >= 1e-3 {
        (uf * 1e3, "nF")
    } else {
        (uf * 1e6, "pF")
    };
    format!("{} {unit}", (value * 100.0).round() / 100.0)
}

/// Whether a net is called like a ground.
fn is_ground(net: &str) -> bool {
    let name = net.rsplit('/').next().unwrap_or(net).to_uppercase();
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word.starts_with("GND") || word.ends_with("GND") || matches!(word, "VSS" | "VSSA" | "0V" | "EARTH"))
}

/// Nets that at least two parts have at their ground pins, whatever their names are. The lower end of an adjustable regulator is one of
/// a single part.
fn grounds(spec: &BoardSpec) -> BTreeSet<&str> {
    let mut users: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for part in &spec.parts {
        let pins = part.pins.iter().filter(|pin| pin.name.ends_with("GND") || pin.name.starts_with("VSS"));
        for net in pins.filter_map(|pin| pin.net.as_deref()) {
            users.entry(net).or_default().insert(&part.reference);
        }
    }
    users.into_iter().filter(|(_, parts)| parts.len() > 1).map(|(net, _)| net).collect()
}

/// Nets that are one piece of wire, by the name of one of them.
struct Wires<'a>(BTreeMap<&'a str, &'a str>);

impl<'a> Wires<'a> {
    fn new(spec: &'a BoardSpec) -> Self {
        let mut wires = Self(BTreeMap::new());
        for part in &spec.parts {
            let closed = part.params.get("closed").and_then(serde_json::Value::as_bool) == Some(true);
            let is_wire = match part.model.as_str() {
                "Resistor" => part.param_f64("ohms", f64::INFINITY) <= WIRE,
                "Switch" => closed && part.params.contains_key("latching"),
                _ => false,
            };
            let ends: BTreeSet<&str> = part.pins.iter().filter_map(|pin| pin.net.as_deref()).collect();
            if let (true, [a, b]) = (is_wire, ends.into_iter().collect::<Vec<_>>().as_slice()) {
                let (a, b) = (wires.name(a), wires.name(b));
                if a != b {
                    // never the ground behind another name
                    let (from, to) = if is_ground(a) { (b, a) } else { (a, b) };
                    wires.0.insert(from, to);
                }
            }
        }
        wires
    }
    fn name(&self, net: &'a str) -> &'a str {
        let mut name = net;
        while let Some(next) = self.0.get(name) {
            name = next;
        }
        name
    }
}

/// Everything that the data sheets of a board's parts ask for. What is inside of a module is the business of its maker, and plug-ins
/// have their capacitors with them.
pub fn asked(spec: &BoardSpec) -> Vec<Asked> {
    let wires = Wires::new(spec);
    let on = |part: &'_ PartSpec, role: &str| -> Vec<(String, Option<String>)> {
        let pins = part.pins.iter().filter(|pin| pin.name == role);
        pins.map(|pin| (pin.number.clone(), pin.net.clone())).collect()
    };
    let own = |part: &&PartSpec| !part.external && !part.reference.contains('/');
    let called = grounds(spec);
    let ground = |net: &str| is_ground(net) || is_ground(wires.name(net)) || called.contains(net);
    let mut list = Vec::new();
    for part in spec.parts.iter().filter(own) {
        for need in Need::of(part) {
            let mut pads: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let role = if need.at == BEHIND_COIL { SWITCHED } else { need.at.as_str() };
            for (number, net) in on(part, role) {
                let net = match net {
                    Some(net) if need.at == BEHIND_COIL => behind_coil(spec, &wires, &net),
                    net => net,
                };
                // a converter without its coil has other troubles
                if net.is_none() && need.at == BEHIND_COIL {
                    continue;
                }
                pads.entry(net.unwrap_or_default()).or_default().push(number);
            }
            // of several pins some may be left open
            if pads.len() > 1 {
                pads.remove("");
            }
            let to = (!need.to.is_empty()).then(|| on(part, &need.to).into_iter().find_map(|(_, net)| net).unwrap_or_default());
            for (net, pads) in pads {
                if ground(&net) {
                    continue;
                }
                let mut asked = Asked {
                    part: part.reference.clone(),
                    value: part.value.clone(),
                    pads,
                    net,
                    to: to.clone(),
                    need: need.clone(),
                    there: Vec::new(),
                    unclear: Vec::new(),
                };
                find(spec, &wires, &ground, &mut asked);
                list.push(asked);
            }
        }
    }
    list
}

/// For a bench on which a part stands alone: every capacitor that its data sheet asks for, as whoever tries the part would fit them.
pub fn fit(spec: &mut BoardSpec) {
    let Some(ground) = spec.nets.iter().find(|net| is_ground(net)).cloned() else { return };
    for (index, asked) in asked(spec).into_iter().enumerate() {
        let other = asked.to.clone().unwrap_or_else(|| ground.clone());
        if asked.has() == Has::Enough || asked.net.is_empty() || other.is_empty() {
            continue;
        }
        let pin = |(number, net): (&str, String)| crate::PinSpec { number: number.into(), name: number.into(), net: Some(net) };
        let mut part = PartSpec { reference: format!("Cfit{index}"), model: "Capacitor".into(), ..PartSpec::default() };
        part.params.insert("farads".into(), (asked.need.uf * 1e-6).into());
        part.pins = [("1", asked.net), ("2", other)].map(pin).into();
        spec.parts.push(part);
    }
}

/// The net on the other side of the coil at a switched pin.
fn behind_coil(spec: &BoardSpec, wires: &Wires, net: &str) -> Option<String> {
    let coils = spec.parts.iter().filter(|part| part.model == "Ferrite");
    let mut ends = coils.map(|part| part.pins.iter().filter_map(|pin| pin.net.as_deref()).collect::<BTreeSet<_>>());
    let ends = ends.find(|ends| ends.len() == 2 && ends.iter().any(|end| wires.name(end) == wires.name(net)))?;
    ends.into_iter().find(|end| wires.name(end) != wires.name(net)).map(str::to_owned)
}

/// The capacitors between the two ends.
fn find(spec: &BoardSpec, wires: &Wires, ground: &dyn Fn(&str) -> bool, asked: &mut Asked) {
    if asked.net.is_empty() {
        return;
    }
    let is_here = |net: &str| wires.name(net) == wires.name(&asked.net);
    let is_there = |net: &str| asked.to.as_ref().map_or_else(|| ground(net), |to| wires.name(net) == wires.name(to));
    for part in &spec.parts {
        let ends: BTreeSet<&str> = part.pins.iter().filter_map(|pin| pin.net.as_deref()).collect();
        if !ends.iter().any(|net| is_here(net)) || !ends.iter().any(|net| !is_here(net) && is_there(net)) {
            continue;
        }
        let farads = part.param_f64("farads", 0.0);
        let letters = part.reference.trim_end_matches(|c: char| c.is_ascii_digit());
        if part.model == "Capacitor" && farads > 0.0 {
            asked.there.push((part.reference.clone(), farads));
        } else if part.model == "Capacitor" || (part.model == "Unmodelled" && letters == "C") {
            asked.unclear.push(part.reference.clone());
        }
    }
}

/// Whether a finding is about such a capacitor. It holds for the board as it is drawn: no bad supply explains it, and it explains none.
pub fn is_about(finding: &crate::Finding) -> bool {
    finding.kind == Kind::Power && asks_for_one(&finding.message)
}
/// The same by the sentence alone, for whoever has no more than that.
pub fn asks_for_one(message: &str) -> bool {
    message.contains(SHEET)
}

impl Core {
    /// The net at a pin, or the pin itself if it is open: whoever tells the same trouble there names the same place.
    pub(crate) fn place_of(&self, pin: PinId) -> String {
        let net = self.net(pin);
        if net == NONE { self.label(pin) } else { self.net_name(net).to_owned() }
    }

    /// Parts without the capacitors that their data sheets ask for. That is how the board is built, so it is said before it is switched on,
    /// and stays while it runs.
    pub(crate) fn look_at_needs(&mut self) {
        for asked in std::mem::take(&mut self.asked) {
            let (severity, says) = match (asked.has(), asked.need.without) {
                (Has::Less, _) if asked.need.smaller => continue,
                (Has::Nothing, Without::Worse) => (Severity::Info, "has no capacitor"),
                (Has::Nothing, _) => (Severity::Error, "has no capacitor"),
                // what is only a little short is for the review: it knows what is left of each and how far away it is
                (Has::Less, Without::Oscillates | Without::Fails) if asked.microfarads() < asked.need.uf * SHORT => {
                    (Severity::Warning, "has less capacitance")
                }
                (Has::TooMuch, _) => (Severity::Warning, "has more capacitance"),
                (Has::Less | Has::Enough | Has::Unclear, _) => continue,
            };
            let own = self.part_info.iter().find(|part| part.reference == asked.part);
            let pads = own.into_iter().flat_map(|part| &part.pins);
            let Some(pin) = pads.copied().find(|pin| asked.pads.contains(&self.pin_info[pin.0 as usize].number)) else {
                continue;
            };
            let place = self.place_of(pin);
            self.report(severity, Kind::Power, &[&asked.part, &place, CAPACITOR], || {
                let than = match says {
                    "has no capacitor" => format!("though {SHEET}sks for one"),
                    "has less capacitance" => format!("than {SHEET}sks for"),
                    _ => format!("than {SHEET}llows"),
                };
                let limit = asked.need.uf_max.filter(|_| says == "has more capacitance");
                Story::new(format!("{} {says} at {place} {than}", asked.part))
                    .shows("asked for", limit.map_or_else(|| asked.wants(), |most| format!("at most {}", readable(most))))
                    .shows("there", readable(asked.microfarads()))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PinSpec;
    use serde_json::json;

    fn part(reference: &str, model: &str, params: serde_json::Value, pins: &[(&str, &str)]) -> PartSpec {
        let pin = |(index, (name, net)): (usize, &(&str, &str))| PinSpec {
            number: (index + 1).to_string(),
            name: (*name).to_owned(),
            net: (!net.is_empty()).then(|| (*net).to_owned()),
        };
        PartSpec {
            reference: reference.to_owned(),
            model: model.to_owned(),
            params: params.as_object().cloned().unwrap_or_default(),
            pins: pins.iter().enumerate().map(pin).collect(),
            ..PartSpec::default()
        }
    }
    fn capacitor(reference: &str, uf: f64, a: &str, b: &str) -> PartSpec {
        part(reference, "Capacitor", json!({ "farads": uf * 1e-6 }), &[("1", a), ("2", b)])
    }
    fn board(parts: Vec<PartSpec>) -> BoardSpec {
        BoardSpec { parts, ..BoardSpec::default() }
    }
    fn ldo(uf: f64) -> PartSpec {
        let need = json!({ PARAM: [{ "at": "OUT", "uf": uf, "without": "oscillates" }] });
        part("U1", "Ldo", need, &[("IN", "+5V"), ("OUT", "+3V3"), ("GND", "GND")])
    }

    #[test]
    fn what_counts_as_a_capacitor_at_a_pin() {
        let has = |more: Vec<PartSpec>| {
            let mut parts = vec![ldo(10.0)];
            parts.extend(more);
            let list = asked(&board(parts));
            assert_eq!(list.len(), 1);
            list[0].has()
        };
        assert_eq!(has(vec![]), Has::Nothing);
        assert_eq!(has(vec![capacitor("C1", 10.0, "+3V3", "GND")]), Has::Enough);
        assert_eq!(has(vec![capacitor("C1", 4.7, "AGND", "+3V3"), capacitor("C2", 4.7, "+3V3", "GND")]), Has::Enough);
        assert_eq!(has(vec![capacitor("C1", 2.2, "+3V3", "GND")]), Has::Less);
        assert_eq!(has(vec![capacitor("C1", 0.1, "+3V3", "GND")]), Has::Nothing);
        // at the input, or to a signal, it is none
        assert_eq!(has(vec![capacitor("C1", 10.0, "+5V", "GND"), capacitor("C2", 10.0, "+3V3", "RESET")]), Has::Nothing);
        // a ground by another name
        let common = || part("U2", "Logic", json!({}), &[("GND", "COM"), ("VCC", "+5V")]);
        let own = |need: PartSpec| PartSpec { pins: [&need.pins[..2], &common().pins[..1]].concat(), ..need };
        let list = asked(&board(vec![own(ldo(1.0)), common(), capacitor("C1", 1.0, "COM", "+3V3")]));
        assert_eq!(list[0].has(), Has::Enough);
        // a value that nobody can read
        assert_eq!(has(vec![part("C1", "Capacitor", json!({}), &[("1", "+3V3"), ("2", "GND")])]), Has::Unclear);
        // behind a piece of wire it counts, behind a bead not
        let far = || capacitor("C1", 10.0, "VDD", "GND");
        let link = |model: &str, ohms: f64| part("R1", model, json!({ "ohms": ohms }), &[("1", "+3V3"), ("2", "VDD")]);
        assert_eq!(has(vec![far(), link("Resistor", 0.0)]), Has::Enough);
        assert_eq!(has(vec![far(), link("Resistor", 4.7)]), Has::Nothing);
        assert_eq!(has(vec![far(), link("Ferrite", 0.1)]), Has::Nothing);
    }

    #[test]
    fn behind_a_coil_and_between_pins() {
        let need = json!({ PARAM: [{ "at": "coil", "uf": 20 }, { "at": "BST", "to": "SW", "uf": 0.1, "without": "fails" }] });
        let chip = part("U1", "BuckSw", need, &[("SW", "/sw"), ("BST", "/bst"), ("GND", "GND")]);
        let coil = part("L1", "Ferrite", json!({ "ohms": 0.1 }), &[("1", "+3V3"), ("2", "/sw")]);
        let list = asked(&board(vec![chip.clone(), coil.clone()]));
        assert_eq!((list[0].net.as_str(), list[0].has(), list[1].has()), ("+3V3", Has::Nothing, Has::Nothing));
        let more = vec![chip, coil, capacitor("C1", 22.0, "+3V3", "GND"), capacitor("C2", 0.1, "/sw", "/bst")];
        let list = asked(&board(more));
        assert_eq!([list[0].has(), list[1].has()], [Has::Enough; 2]);
    }

    #[test]
    fn a_bench_gets_what_is_asked_for_and_no_more() {
        let mut spec = board(vec![ldo(10.0)]);
        spec.nets = ["+5V", "+3V3", "GND"].map(str::to_owned).into();
        fit(&mut spec);
        assert_eq!((spec.parts.len(), asked(&spec)[0].has()), (2, Has::Enough));
        fit(&mut spec);
        assert_eq!(spec.parts.len(), 2);
    }

    #[test]
    fn an_open_pin_and_a_part_that_needs_none() {
        let need = json!({ PARAM: [{ "at": "VCAP", "uf": 2.2, "without": "fails" }] });
        let chip = part("U1", "STM32", need, &[("VCAP", "")]);
        assert_eq!(asked(&board(vec![chip]))[0].has(), Has::Nothing);
        assert_eq!(asked(&board(vec![ldo(0.0)]))[0].has(), Has::Enough);
        assert_eq!((readable(4.7), readable(0.1), readable(0.00001)), ("4.7 µF".into(), "100 nF".into(), "10 pF".into()));
    }
}

//! A board as it was built, and as it is now. Made on the thread that follows the board; the window only reads it.
use crate::controls::{Group, groups};
use crate::picture::Picture;
use crate::read::{list, number, text, texts};
use crate::schematic::Drawn;
use board::{BoardSpec, Ns, PartSpec, PinSpec, Screen};
use control::{Live, Terminal};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// Everything that stays the same until the board is built again.
#[derive(Debug, Default)]
pub struct Board {
    /// The session's name, which commands and other programs use.
    pub name: String,
    pub generation: u64,
    pub spec: Arc<BoardSpec>,
    pub picture: Arc<Picture>,
    /// `None` for a project that is only a board.
    pub schematic: Option<Arc<Drawn>>,
    /// Nets of the schematic as nets of the board: a fault can have joined two of them.
    pub sheet_nets: Vec<Option<usize>>,
    pub settings: BTreeMap<String, Vec<Setting>>,
    /// Those that a hand does not reach on the board itself, as they are shown together.
    pub groups: Vec<Group>,
    pub controls: Vec<Control>,
    pub plugs: Vec<Plug>,
    /// Nets, as in `spec.nets`.
    pub supplies: Vec<usize>,
    pub missing: Vec<Lack>,
    pub roughly: Vec<Lack>,
    /// "97 of 97"
    pub simulated: String,
    /// The copper of its layout is part of the circuit, so edges take time and wires radiate.
    pub laid: bool,
    /// The folder of its project. A board that is only looked at has none.
    pub project: Option<PathBuf>,
    /// Another program runs it: a terminal or an agent. It goes on without this window.
    pub is_elsewhere: bool,
    /// How it was looked at the last time, from its `view.toml`.
    pub view: Map<String, Value>,
    /// The file that each processor runs.
    pub programs: BTreeMap<String, String>,
    /// Parts that the library does not have.
    pub lacks: HashSet<String>,
    pub(crate) parts: HashMap<String, usize>,
    pub(crate) nets: HashMap<String, usize>,
    /// Pins on each net: places in `spec.parts` and in its pins.
    pub(crate) pins: Vec<Vec<(usize, usize)>>,
    /// Nets of the drawing as nets of the board: a fault can have joined two of them.
    pub(crate) copper: Vec<Option<usize>>,
    /// Nets of the pads of each drawn part.
    pub(crate) pads: Vec<Vec<Option<usize>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub key: String,
    pub name: String,
    pub kind: Kind,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Switch,
    Number { min: f64, max: f64, step: f64, unit: String },
    Vector { min: f64, max: f64, step: f64, unit: String },
    Color,
    Text,
}

/// Something that a hand can move on the board.
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    pub part: String,
    pub is: Grip,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Grip {
    Button,
    /// Its positions, as the command `switch` takes them.
    Switch(Vec<Value>),
    Knob,
    /// A knob without ends that clicks.
    Dial,
}

/// Something that is or can be plugged in, and the parts it goes into.
#[derive(Debug, Clone, PartialEq)]
pub struct Plug {
    pub name: String,
    pub is: String,
    pub model: String,
    pub at: Vec<String>,
    /// Somebody has put it on the board, so it can be taken off again. Others belong to their connector.
    pub is_removable: bool,
}

/// Parts that the library does not have, or only roughly.
#[derive(Debug, Clone, PartialEq)]
pub struct Lack {
    pub parts: Vec<String>,
    pub value: String,
    pub why: String,
}

impl Board {
    /// From the results of the commands `board`, `settings` and `controls`.
    pub fn new(
        name: &str,
        live: &Live,
        (picture, schematic): (Arc<Picture>, Option<Arc<Drawn>>),
        about: &Value,
        settings: &Value,
        controls: &Value,
    ) -> Self {
        let spec = live.spec.clone();
        let parts: HashMap<_, _> = spec.parts.iter().enumerate().map(|(i, part)| (part.reference.clone(), i)).collect();
        let nets: HashMap<_, _> = spec.nets.iter().enumerate().map(|(i, net)| (net.clone(), i)).collect();
        let mut pins = vec![Vec::new(); spec.nets.len()];
        for (i, part) in spec.parts.iter().enumerate() {
            for (k, pin) in part.pins.iter().enumerate() {
                if let Some(net) = pin.net.as_ref().and_then(|net| nets.get(net)) {
                    pins[*net].push((i, k));
                }
            }
        }
        let now = |net: &str| {
            let mut net = net;
            for _ in 0..50 {
                let Some(other) = live.drawn.merged_nets.get(net) else { break };
                net = other;
            }
            nets.get(net).copied()
        };
        let sheet_nets = schematic.iter().flat_map(|drawn| &drawn.nets).map(|net| now(net)).collect();
        let copper = picture.nets.iter().map(|net| now(net)).collect();
        let pads = picture.parts.iter().map(|drawn| {
            let part = parts.get(&drawn.name).map(|part| &spec.parts[*part]);
            let net = |number: &str| part?.pins.iter().find(|pin| pin.number == number)?.net.as_ref();
            drawn.pads.iter().map(|pad| net(&pad.number).and_then(|net| nets.get(net)).copied()).collect()
        });
        let pads = pads.collect();
        let lacks = |of: &str| {
            let list = list(&about["library_lacks"][of]);
            list.map(|lack| Lack { parts: texts(&lack["parts"]), value: text(&lack["value"]), why: text(&lack["why"]) }).collect()
        };
        let missing: Vec<Lack> = lacks("missing");
        let mut board = Self {
            name: name.to_owned(),
            lacks: missing.iter().flat_map(|lack| lack.parts.iter().cloned()).collect(),
            generation: live.generation,
            laid: live.laid,
            pads,
            copper,
            pins,
            settings: read_settings(&settings["settings"]),
            groups: Vec::new(),
            controls: list(&controls["controls"]).filter_map(read_control).collect(),
            plugs: list(&controls["plugs"]).map(read_plug).collect(),
            supplies: texts(&about["supplies"]).iter().filter_map(|net| nets.get(net)).copied().collect(),
            project: about["project"]["folder"].as_str().map(PathBuf::from),
            is_elsewhere: false,
            view: about["view"].as_object().cloned().unwrap_or_default(),
            missing,
            roughly: lacks("roughly"),
            simulated: text(&about["simulated"]["parts"]),
            programs: about["programs"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(chip, file)| (chip.clone(), text(file)))
                .collect(),
            parts,
            nets,
            spec,
            picture,
            schematic,
            sheet_nets,
        };
        board.groups = groups(&board);
        board
    }

    pub fn part(&self, name: &str) -> Option<&PartSpec> {
        self.parts.get(name).map(|part| &self.spec.parts[*part])
    }
    pub fn net(&self, name: &str) -> Option<usize> {
        self.nets.get(name).copied()
    }
    pub fn net_name(&self, net: usize) -> &str {
        self.spec.nets.get(net).map_or("", String::as_str)
    }
    /// Every pin on a net with its part.
    pub fn pins_on(&self, net: usize) -> impl ExactSizeIterator<Item = (&PartSpec, &PinSpec)> {
        let pins: &[(usize, usize)] = self.pins.get(net).map_or(&[], Vec::as_slice);
        pins.iter().map(|(part, pin)| (&self.spec.parts[*part], &self.spec.parts[*part].pins[*pin]))
    }
    /// The net of copper in the drawing, by its place in `Picture::nets`.
    pub fn net_of_copper(&self, net: usize) -> Option<usize> {
        self.copper.get(net).copied().flatten()
    }
    /// The net of a pad in the drawing.
    pub fn net_of_pad(&self, part: usize, pad: usize) -> Option<usize> {
        self.pads.get(part)?.get(pad).copied().flatten()
    }
    pub fn control(&self, part: &str) -> Option<&Control> {
        self.controls.iter().find(|control| control.part == part)
    }
    pub fn plug(&self, name: &str) -> Option<&Plug> {
        self.plugs.iter().find(|plug| plug.name == name)
    }
    /// The cables to a computer. A board without any is switched on by what feeds it.
    pub fn main_plugs(&self) -> Vec<&Plug> {
        let usb: Vec<&Plug> = self.plugs.iter().filter(|plug| plug.model == "UsbHost").collect();
        if !usb.is_empty() {
            return usb;
        }
        let feeds = |plug: &&Plug| ["Battery", "LiPo", "Supply"].iter().any(|kind| plug.model.contains(kind));
        self.plugs.iter().find(feeds).into_iter().collect()
    }
}

fn read_settings(all: &Value) -> BTreeMap<String, Vec<Setting>> {
    let setting = |value: &Value| {
        let number = |key: &str| value[key].as_f64();
        let range = || Some((number("min")?, number("max")?, number("step")?, text(&value["unit"])));
        let kind = match value["kind"].as_str()? {
            "switch" => Kind::Switch,
            "number" => range().map(|(min, max, step, unit)| Kind::Number { min, max, step, unit })?,
            "vector" => range().map(|(min, max, step, unit)| Kind::Vector { min, max, step, unit })?,
            "color" => Kind::Color,
            _ => Kind::Text,
        };
        Some(Setting { key: text(&value["key"]), name: text(&value["name"]), kind })
    };
    let list = |list: &Value| self::list(list).filter_map(setting).collect();
    all.as_object().into_iter().flatten().map(|(part, settings)| (part.clone(), list(settings))).collect()
}
fn read_control(value: &Value) -> Option<Control> {
    let is = match value["is"].as_str()? {
        "button" => Grip::Button,
        "knob" => Grip::Knob,
        "dial" => Grip::Dial,
        _ => Grip::Switch(value["positions"].as_array()?.clone()),
    };
    Some(Control { part: text(&value["part"]), is })
}
fn read_plug(value: &Value) -> Plug {
    let name = text(&value["plug"]);
    let is = Some(text(&value["is"])).filter(|is| !is.is_empty()).unwrap_or_else(|| name.clone());
    Plug { is, model: text(&value["model"]), at: texts(&value["at"]), is_removable: value["removable"] == true, name }
}

// ---- now ----------------------------------------------------------------------------------------------------------------
/// What changes while the board runs.
#[derive(Debug, Clone, Default)]
pub struct Now {
    /// Its USB devices are in this computer, where every program finds them.
    pub in_computer: bool,
    /// Why nothing of this board can be saved.
    pub unsaved: Option<String>,
    pub ns: Ns,
    pub running: bool,
    /// Simulated per real time that is aimed at; `None` is as fast as possible.
    pub speed: Option<f64>,
    pub ratio: f64,
    pub trouble: Option<String>,
    /// USB devices that wait outside of this computer, in one sentence.
    pub kept_out: Option<String>,
    /// By net, to a millivolt. `None`: nothing holds it.
    pub volts: Vec<Option<f32>>,
    pub problems: Vec<Problem>,
    pub lamps: BTreeMap<String, Vec<Lamp>>,
    pub screens: BTreeMap<String, Arc<Screen>>,
    pub ports: Vec<Terminal>,
    /// All of it, as the board tells it.
    live: Arc<Live>,
}

/// A finding, as the board reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    /// One of the kinds of findings, like "power".
    pub kind: String,
    pub weight: Weight,
    pub message: String,
    pub parts: Vec<String>,
    pub nets: Vec<String>,
    /// What tells it apart from others about the same parts and nets.
    pub about: Option<String>,
    /// What was measured where.
    pub evidence: Vec<(String, String)>,
    pub courses: Vec<Course>,
    /// Place in the list of the one that explains it.
    pub cause: Option<usize>,
    /// Somebody has looked at it and does not want it counted for this board. It is still shown, as ignored.
    pub ignored: bool,
    /// It was so until this time, in seconds: something was changed, and it has not come back since.
    pub until: Option<f64>,
}
impl Problem {
    /// About what boardsim cannot do, not about the board.
    pub fn is_limit(&self) -> bool {
        self.weight == Weight::Note && self.kind == "library" && self.until.is_none()
    }
    /// More than a note, and it is so now.
    pub fn is_open(&self) -> bool {
        self.weight > Weight::Note && self.until.is_none()
    }
}
/// A voltage over time.
#[derive(Debug, Clone, PartialEq)]
pub struct Course {
    /// The pin that sees it.
    pub at: String,
    pub step_ns: f64,
    pub volts: Vec<f32>,
}
impl Lack {
    /// What it is and why it is not there, without saying the value twice: "1N4004 (Diode:1N4004)".
    pub fn says(&self) -> String {
        let after = self.why.strip_prefix("no model for ").and_then(|why| why.strip_prefix(&self.value));
        match after {
            _ if self.why.is_empty() => self.value.clone(),
            Some(after) => format!("{}{after}", self.value),
            None => format!("{}. {}", self.value, crate::glance::sentence(&self.why)),
        }
    }
}
impl Problem {
    /// The same problem as before, though what was measured may be different by now. The part may have another one at the same net, and
    /// who ignores the one has not seen the other.
    pub fn is_still(&self, other: &Self) -> bool {
        (&self.kind, &self.parts, &self.nets, &self.about) == (&other.kind, &other.parts, &other.nets, &other.about)
    }
    /// For the list of those that are ignored.
    pub fn write(&self) -> Value {
        json!({ "kind": self.kind, "parts": self.parts, "nets": self.nets, "about": self.about.as_deref().unwrap_or_default(), "says": self.message })
    }
    pub fn is_written(&self, entry: &Value) -> bool {
        // before 0.2.2 nobody wrote down what it is about: then the sentence tells, whatever the numbers in it were
        let words = |says: &str| says.split(|c: char| c.is_ascii_digit() || ".-".contains(c)).collect::<String>();
        let is_the_same = entry["about"].as_str().map_or_else(
            || words(&text(&entry["says"])) == words(&self.message),
            |about| about == self.about.as_deref().unwrap_or_default(),
        );
        entry["kind"] == self.kind.as_str()
            && texts(&entry["parts"]) == self.parts
            && texts(&entry["nets"]) == self.nets
            && is_the_same
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Weight {
    Note,
    Warning,
    Error,
}

/// An LED: its colour, and the share of the time that it was lit.
#[derive(Debug, Clone, PartialEq)]
pub struct Lamp {
    pub colour: String,
    pub share: f32,
}

impl Now {
    pub fn volts(&self, net: usize) -> Option<f32> {
        self.volts.get(net).copied().flatten()
    }
    /// {state, powered, plugged}
    fn part(&self, name: &str) -> &Value {
        &self.live.describe["parts"][name]
    }
    /// What a part says about itself.
    pub fn state(&self, part: &str) -> &Value {
        &self.part(part)["state"]
    }
    /// What the program of a processor is doing.
    pub fn status(&self, part: &str) -> &Value {
        &self.live.status[part]
    }
    pub fn is_in(&self, plug: &str) -> bool {
        self.part(plug)["plugged"] != false
    }
    pub fn is_dead(&self, part: &str) -> bool {
        self.part(part)["powered"] == false || self.status(part)["state"] == "no power"
    }
    pub fn is_closed(&self, part: &str) -> bool {
        self.state(part)["closed"] == true
    }
    /// Findings that count: no small notes, and nothing that follows from another one.
    pub fn serious(&self) -> impl Iterator<Item = &Problem> {
        self.problems.iter().filter(|problem| problem.is_open() && problem.cause.is_none() && !problem.ignored)
    }
    /// Those about a part or a net.
    pub fn problems_at<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Problem> {
        let names = move |problem: &&Problem| problem.parts.iter().chain(&problem.nets).any(|other| other == name);
        self.problems.iter().filter(|problem| problem.is_open() && !problem.ignored).filter(names)
    }

    /// Whether a window that shows the part `open` looks the same with both. Counters that nobody sees do not count.
    pub fn looks_like(&self, other: &Self, open: Option<&str>) -> bool {
        let speed = |now: &Self| (now.running, now.speed.map(f64::to_bits), (now.ratio * 100.0).round() as i64);
        let port = |port: &Terminal| (port.received, port.baud, port.ready, port.taken, port.trouble.clone());
        let ports = |now: &Self| now.ports.iter().map(port).collect::<Vec<_>>();
        let screens = |now: &Self| now.screens.values().map(|screen| screen.version).collect::<Vec<_>>();
        let shown = |now: &Self| open.map(|name| (now.part(name).clone(), now.status(name).clone()));
        let clock = |now: &Self| if now.running { now.ns / 1_000_000_000 } else { now.ns };
        clock(self) == clock(other)
            && speed(self) == speed(other)
            && self.volts == other.volts
            && self.problems == other.problems
            && self.trouble == other.trouble
            && self.unsaved == other.unsaved
            && (self.in_computer, &self.kept_out) == (other.in_computer, &other.kept_out)
            && self.lamps == other.lamps
            && ports(self) == ports(other)
            && screens(self) == screens(other)
            && parts(&self.live).count() == parts(&other.live).count()
            && parts(&self.live).zip(parts(&other.live)).all(|((_, a), (_, b))| same_to_a_hand(a, b))
            && shown(self) == shown(other)
    }
}
/// What each part says about itself, by name.
fn parts(live: &Live) -> impl Iterator<Item = (&String, &Value)> {
    live.describe["parts"].as_object().into_iter().flatten()
}
/// The same as far as the board itself shows it.
fn same_to_a_hand(a: &Value, b: &Value) -> bool {
    a["powered"] == b["powered"]
        && a["plugged"] == b["plugged"]
        && ["closed", "position"].iter().all(|key| a["state"][key] == b["state"][key])
}

/// Puts together what is shown, and remembers what the brightness of LEDs needs.
#[derive(Debug, Default)]
pub struct Watcher {
    /// By LED: board time, and how long it had been lit until then.
    lit: HashMap<(String, usize), (Ns, u64)>,
    /// Problems that are not counted, as `Problem::write` puts them.
    pub ignored: Vec<Value>,
}

impl Watcher {
    pub fn new(ignored: Vec<Value>) -> Self {
        Self { ignored, ..Self::default() }
    }
    pub fn look(&mut self, live: &Arc<Live>) -> Now {
        let volts = |net: &String| {
            let volts = live.describe["nets"][net]["volts"].as_f64()?;
            Some(((volts * 1000.0).round() / 1000.0 + 0.0) as f32)
        };
        Now {
            ns: live.now,
            running: live.running,
            speed: live.speed,
            ratio: live.ratio,
            trouble: live.trouble.clone(),
            unsaved: live.unsaved.clone(),
            in_computer: live.in_computer,
            kept_out: live.kept_out.clone(),
            volts: live.spec.nets.iter().map(volts).collect(),
            problems: list(&live.describe["findings"]).map(|finding| self.problem(finding)).collect(),
            lamps: self.lamps(live),
            screens: live.screens.clone(),
            ports: live.terminals.clone(),
            live: live.clone(),
        }
    }

    fn problem(&self, finding: &Value) -> Problem {
        let mut problem = problem(finding);
        problem.ignored = self.ignored.iter().any(|entry| problem.is_written(entry));
        problem
    }

    /// Firmware dims LEDs by switching them, so their brightness is the share of the time since the last look.
    fn lamps(&mut self, live: &Live) -> BTreeMap<String, Vec<Lamp>> {
        let (now, mut found) = (live.now, BTreeMap::new());
        for (name, part) in parts(live) {
            let mut states = Vec::new();
            lamps_in(&part["state"], &mut states);
            if states.is_empty() {
                continue;
            }
            let lamps = states.iter().enumerate().map(|(index, lamp)| {
                let since = lamp["lit_since"].as_u64().map_or(0, |since| now.saturating_sub(since));
                let total = lamp["lit_ns"].as_u64().unwrap_or(0) + since;
                let before = self.lit.insert((name.clone(), index), (now, total));
                let share = match before {
                    Some((then, lit)) if now > then && total >= lit => (total - lit) as f32 / (now - then) as f32,
                    _ => f32::from(u8::from(lamp["lit"] == true)),
                };
                let colour = Some(text(&lamp["color"])).filter(|colour| !colour.is_empty()).unwrap_or_else(|| "red".into());
                Lamp { colour, share: (share.min(1.0) * 200.0).round() / 200.0 }
            });
            found.insert(name.clone(), lamps.collect());
        }
        found
    }
}
/// A plain LED is the state itself, a multicolour one lists several.
fn lamps_in<'a>(state: &'a Value, found: &mut Vec<&'a Value>) {
    match state {
        Value::Object(fields) if fields.contains_key("lit") && fields.contains_key("color") => found.push(state),
        Value::Object(fields) => fields.values().for_each(|value| lamps_in(value, found)),
        Value::Array(list) => list.iter().for_each(|value| lamps_in(value, found)),
        _ => {}
    }
}

fn course(curve: &Value) -> Option<Course> {
    let volts: Vec<f32> = list(&curve["volts"]).map(|volts| number(volts) as f32).collect();
    let step_ns = curve["step_ns"].as_f64().filter(|step| *step > 0.0)?;
    (volts.len() > 1).then(|| Course { at: text(&curve["at"]), step_ns, volts })
}
fn problem(finding: &Value) -> Problem {
    let weight = match finding["severity"].as_str() {
        Some("error") => Weight::Error,
        Some("warning") => Weight::Warning,
        _ => Weight::Note,
    };
    let evidence = list(&finding["evidence"]);
    Problem {
        kind: text(&finding["kind"]),
        weight,
        message: crate::glance::sentence(&text(&finding["message"])),
        parts: texts(&finding["parts"]),
        nets: texts(&finding["nets"]),
        about: finding["about"].as_str().map(str::to_owned),
        courses: evidence.clone().filter_map(|e| course(&e["curve"])).collect(),
        evidence: evidence.map(|e| (text(&e["what"]), text(&e["shows"]))).collect(),
        ignored: false,
        until: finding["over_ns"].as_f64().map(|ns| ns / 1e9),
        cause: finding["cause"].as_u64().and_then(|cause| usize::try_from(cause).ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(now: Ns, lamp: &Value) -> Arc<Live> {
        let spec = BoardSpec { nets: vec!["A".into(), "B".into()], ..BoardSpec::default() };
        let describe = json!({
            "nets": { "A": { "volts": 3.300_04 }, "B": { "volts": null } },
            "parts": { "D1": { "powered": true, "state": lamp } },
            "findings": [{ "severity": "warning", "message": "m", "parts": ["D1"], "evidence": [{ "what": "A", "shows": "3.3 V" }], "cause": null }],
        });
        Arc::new(Live { now, spec: Arc::new(spec), describe, running: true, ..Live::default() })
    }

    #[test]
    fn a_missing_part_is_named_once() {
        let lack = |value: &str, why: &str| Lack { parts: Vec::new(), value: value.into(), why: why.into() }.says();
        assert_eq!(lack("1N4004", "no model for 1N4004 (D:1N4004)"), "1N4004 (D:1N4004)");
        assert_eq!(lack("LM317", "its model has to be built"), "LM317. Its model has to be built");
        assert_eq!(lack("X", ""), "X");
    }

    #[test]
    fn an_led_that_blinks_fast_is_dim() {
        let mut watcher = Watcher::default();
        let lamp =
            |ns: u64, since: &Value| json!({ "lit": !since.is_null(), "color": "green", "lit_ns": ns, "lit_since": since });
        assert_eq!(watcher.look(&live(0, &lamp(0, &json!(0)))).lamps["D1"], [Lamp { colour: "green".into(), share: 1.0 }]);
        // lit for 20 of the 100 ms since
        assert_eq!(watcher.look(&live(100_000_000, &lamp(20_000_000, &Value::Null))).lamps["D1"][0].share, 0.2);
        // and for 50 of the next 100, the last 10 of them until now
        let now = watcher.look(&live(200_000_000, &lamp(60_000_000, &json!(190_000_000))));
        assert_eq!(now.lamps["D1"][0].share, 0.5);
    }

    #[test]
    fn only_what_can_be_seen_is_news() {
        let mut watcher = Watcher::default();
        let state = |count: u64| json!({ "bytes": count });
        let (a, b) = (watcher.look(&live(1_000, &state(1))), watcher.look(&live(100_000_000, &state(2))));
        assert!(b.looks_like(&a, None), "a counter in a part that nobody looks at");
        assert!(!b.looks_like(&a, Some("D1")));
        assert!(!watcher.look(&live(1_000_000_000, &state(2))).looks_like(&b, None), "the clock shows another second");
        assert_eq!((a.volts(0), a.volts(1), a.volts(2)), (Some(3.3), None, None));
        assert_eq!((a.serious().count(), a.problems_at("D1").count(), a.problems_at("D2").count()), (1, 1, 0));
        // a port that could not be opened says why, and nothing else about it changes
        let mut failed = Live::clone(&live(100_000_000, &state(2)));
        failed.terminals = vec![Terminal::default()];
        let waits = watcher.look(&Arc::new(failed.clone()));
        failed.terminals[0].trouble = Some("permission denied".into());
        assert!(!watcher.look(&Arc::new(failed)).looks_like(&waits, None));
        // one that somebody ignores is not counted, but it is still there
        watcher.ignored = vec![a.problems[0].write()];
        let ignored = watcher.look(&live(1_000_000_000, &state(2)));
        assert_eq!((ignored.serious().count(), ignored.problems.len()), (0, 1));
        assert!(ignored.problems[0].ignored && !ignored.looks_like(&a, None));
        // who ignores a missing capacitor has not seen the short at the same pin
        let at = |message: &str, about: Value| {
            let own = json!({ "kind": "power", "severity": "error", "parts": ["U1"], "nets": ["+3V3"], "message": message, "about": about });
            problem(&own)
        };
        let lacks = at("U1 has no capacitor at +3V3 though its data sheet asks for one", "capacitor".into());
        let (short, hot) = (at("+3V3 is shorted", Value::Null), at("U1 gives 1.2 A", "current".into()));
        let all = [&lacks, &short, &hot];
        for (a, b) in all.iter().flat_map(|a| all.iter().map(move |b| (a, b))) {
            assert_eq!((a.is_written(&b.write()), a.is_still(b)), (a.about == b.about, a.about == b.about), "{a:?} {b:?}");
        }
        // as it was kept before 0.2.2: the words tell, and nothing else gets ignored by it
        let old = |problem: &Problem| json!({ "kind": "power", "parts": ["U1"], "nets": ["+3V3"], "says": problem.message });
        for (a, b) in all.iter().flat_map(|a| all.iter().map(move |b| (a, b))) {
            assert_eq!(a.is_written(&old(b)), a.about == b.about, "{a:?} {b:?}");
        }
        assert!(at("U1 gives 1.4 A", "current".into()).is_written(&old(&hot)));
    }
}

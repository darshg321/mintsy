//! Mistakes that show without running anything.
use crate::finding;
use crate::netlist::natural_key;
use board::{BoardSpec, Finding, Kind, PartSpec, PinSpec, Severity};
use library::models::{self, Model};
use std::collections::{BTreeMap, BTreeSet};

mod backwards;

/// `kinds`: electrical type of pads from the schematic symbols, by (reference, pad number). `left_open`: nets that end at a part which is
/// left out on purpose, "do not populate".
pub fn run(spec: &BoardSpec, kinds: &BTreeMap<(String, String), String>, left_open: &BTreeSet<String>) -> Vec<Finding> {
    let board = Board::new(spec, kinds);
    let mut findings = Vec::new();
    board.supplies(&mut findings);
    board.outputs(&mut findings);
    board.capacitors(&mut findings);
    board.lonely_nets(left_open, &mut findings);
    board.lights(&mut findings);
    findings
}

pub const NOWHERE: &str = "it goes nowhere";

type Pins<'a> = Vec<(&'a PartSpec, &'a PinSpec)>;

struct Board<'a> {
    spec: &'a BoardSpec,
    kinds: &'a BTreeMap<(String, String), String>,
    nets: BTreeMap<&'a str, Pins<'a>>,
}

fn model(part: &PartSpec) -> Option<&'static Model> {
    models::find(&part.model)
}

fn pins<'a>(part: &'a PartSpec, role: &'a str) -> impl Iterator<Item = &'a PinSpec> {
    part.pins.iter().filter(move |pin| pin.name == role)
}

fn net_of<'a>(part: &'a PartSpec, role: &'a str) -> Option<&'a str> {
    pins(part, role).find_map(|pin| pin.net.as_deref())
}

impl<'a> Board<'a> {
    fn new(spec: &'a BoardSpec, kinds: &'a BTreeMap<(String, String), String>) -> Self {
        let mut nets: BTreeMap<&str, Pins> = BTreeMap::new();
        for part in &spec.parts {
            for pin in &part.pins {
                if let Some(net) = &pin.net {
                    nets.entry(net).or_default().push((part, pin));
                }
            }
        }
        Self { spec, kinds, nets }
    }

    fn kind(&self, part: &PartSpec, pin: &PinSpec) -> &str {
        self.kinds.get(&(part.reference.clone(), pin.number.clone())).map_or("", String::as_str)
    }

    fn supplies(&self, findings: &mut Vec<Finding>) {
        for part in &self.spec.parts {
            let pairs = model(part).map_or(&[][..], |model| model.supplies);
            let roles: BTreeSet<&str> = pairs.iter().flat_map(|(plus, minus)| [*plus, *minus]).collect();
            let alone = |pin: &PinSpec| pin.net.as_deref().is_none_or(|net| self.nets.get(net).is_none_or(|on| on.len() < 2));
            // symbols of sockets have supply pins too, but a socket needs no supply, and one for many uses leaves contacts open; the pads
            // of a module lead to parts that are asked themselves
            let is_socket = matches!(part.model.as_str(), "Connector" | "UsbConnector" | "TestPoint" | crate::inside::MODULE);
            let is_supply =
                |pin: &PinSpec| !is_socket && (roles.contains(pin.name.as_str()) || self.kind(part, pin) == "power_in");
            // a board with a supply of its own may take only the data from a USB cable
            let is_spare = |pin: &PinSpec| part.model == "UsbHost" && pin.name == "VBUS";
            for pin in part.pins.iter().filter(|pin| is_supply(pin) && alone(pin) && !is_spare(pin)) {
                // one of several pads for the same supply: the others keep the part running
                let others = pins(part, &pin.name).any(|other| !alone(other));
                let place = match (part.external, others) {
                    (true, _) => "is not connected",
                    (false, false) => &format!("(pad {}) is not connected", pin.number),
                    (false, true) => &format!("(pad {}) is not connected like its other pads", pin.number),
                };
                // the symbol alone may be wrong: outputs of regulators inside a chip are often drawn as supplies
                let is_certain = roles.contains(pin.name.as_str()) && !others;
                findings.push(finding(
                    if is_certain { Severity::Error } else { Severity::Warning },
                    Kind::Power,
                    &[&part.reference],
                    &[],
                    format!("{} supply pin {} {place}, so the part may not run", part.reference, pin.name),
                ));
            }
            for (plus, minus) in pairs {
                let (Some(high), Some(low)) = (net_of(part, plus), net_of(part, minus)) else { continue };
                if high == low {
                    let effect = if matches!(part.model.as_str(), "Battery" | "LiPo") {
                        "a dead short across the battery"
                    } else {
                        "it gets no power"
                    };
                    findings.push(finding(
                        Severity::Error,
                        Kind::Power,
                        &[&part.reference],
                        &[high],
                        format!("{} has {plus} and {minus} on the same net {high}: {effect}", part.reference),
                    ));
                }
            }
        }
    }

    fn outputs(&self, findings: &mut Vec<Finding>) {
        for (net, on_net) in &self.nets {
            let mut always: BTreeMap<&str, &str> = BTreeMap::new();
            // chip select net -> outputs it enables here
            let mut selected: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
            // outputs of parts that the library does not have, as they are drawn: open drains are often drawn so too
            let mut drawn = BTreeSet::new();
            for (part, pin) in on_net {
                let Some(model) = model(part) else { continue };
                let by_symbol = part.model == "Unmodelled" && matches!(self.kind(part, pin), "output" | "power_out");
                if by_symbol {
                    drawn.insert(part.reference.as_str());
                }
                if model.outputs.contains(&pin.name.as_str()) || by_symbol {
                    always.insert(&part.reference, &pin.name);
                }
                if let Some((output, select)) = model.shared_output
                    && let (true, Some(select)) = (pin.name == output, net_of(part, select))
                {
                    selected.entry(select).or_default().insert(&part.reference);
                }
            }
            if always.len() > 1 {
                let refs: Vec<&str> = always.keys().copied().collect();
                let names: Vec<_> = always.iter().map(|(part, pin)| format!("{part}.{pin}")).collect();
                let names = names.join(" and ");
                let (severity, message) = if drawn.is_empty() {
                    (Severity::Error, format!("{names} are outputs and all drive {net}: they fight each other"))
                } else {
                    let unknown = drawn.iter().copied().collect::<Vec<_>>().join(", ");
                    let verb = if drawn.len() > 1 { "are" } else { "is" };
                    let doubt = format!("whether they fight cannot be told, because {unknown} {verb} not in the library");
                    (Severity::Info, format!("{names} are drawn as outputs and all go to {net}: {doubt}"))
                };
                findings.push(finding(severity, Kind::Conflict, &refs, &[net], message));
            }
            for (select, parts) in selected.iter().filter(|(_, parts)| parts.len() > 1) {
                let refs: Vec<&str> = parts.iter().copied().collect();
                let message = format!("{} share {net} and the chip select {select}: both answer at once", refs.join(" and "));
                findings.push(finding(Severity::Error, Kind::Conflict, &refs, &[net], message));
            }
        }
    }

    fn capacitors(&self, findings: &mut Vec<Finding>) {
        let volts = self.rail_volts();
        for part in self.spec.parts.iter().filter(|part| part.model == "Capacitor") {
            let rating = part.param_f64("volts_max", f64::INFINITY);
            let (Some(a), Some(b)) = (net_of(part, "1"), net_of(part, "2")) else { continue };
            let (Some(va), Some(vb)) = (volts.get(a), volts.get(b)) else { continue };
            let across = (va - vb).abs();
            if across > rating {
                let rail = if va > vb { a } else { b };
                let message = format!(
                    "{} is rated {rating} V but has {across:.1} V across it on {rail}: it can fail as a short",
                    part.reference
                );
                findings.push(finding(Severity::Error, Kind::Limits, &[&part.reference], &[rail], message));
            }
        }
    }

    /// Highest DC voltage each supply net can reach, following power parts only. Signals are left out.
    fn rail_volts(&self) -> BTreeMap<&str, f64> {
        let mut volts: BTreeMap<&str, f64> = BTreeMap::new();
        let mut grounds: BTreeSet<&str> = BTreeSet::new();
        for part in &self.spec.parts {
            grounds.extend(net_of(part, "NEG").filter(|_| matches!(part.model.as_str(), "Battery" | "LiPo" | "Supply")));
            grounds.extend(net_of(part, "GND").filter(|_| matches!(part.model.as_str(), "UsbHost" | "Ldo" | "Buck" | "BuckSw")));
        }
        volts.extend(grounds.iter().map(|net| (*net, 0.0)));
        // every pass moves voltages at least one part further
        for _ in 0..self.spec.parts.len() {
            let mut changed = false;
            for part in &self.spec.parts {
                for (net, new) in self.feeds(part, &volts) {
                    if !grounds.contains(net) && volts.get(net).is_none_or(|old| new > old + 1e-6) {
                        volts.insert(net, new);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        volts
    }

    /// Nets a part puts a voltage on, given what is known so far.
    fn feeds(&self, part: &'a PartSpec, volts: &BTreeMap<&'a str, f64>) -> Vec<(&'a str, f64)> {
        let net = |role: &'static str| part.pins.iter().find(|pin| pin.name == role).and_then(|pin| pin.net.as_deref());
        let at = |role| net(role).and_then(|net| volts.get(net)).copied();
        let through = |from, to, drop: f64| net(to).zip(at(from)).map(|(net, v)| (net, v - drop)).filter(|(_, v)| *v > 0.0);
        let both = |a, b| [through(a, b, 0.0), through(b, a, 0.0)].into_iter().flatten().collect();
        match part.model.as_str() {
            "Battery" | "Supply" => net("POS").map(|net| (net, part.param_f64("volts", 0.0))).into_iter().collect(),
            "LiPo" => net("POS").map(|net| (net, 4.2)).into_iter().collect(),
            "PowerPathCharger" => {
                let limit = Some(part.param_f64("out_volts", 0.0)).filter(|volts| *volts > 0.0).unwrap_or(4.4);
                let out = net("OUT").zip(at("IN").or_else(|| at("BAT")).map(|v| v.min(limit)));
                let cell = net("BAT").zip(at("IN").map(|v| v.min(part.param_f64("volts", 4.2))));
                [out, cell].into_iter().flatten().collect()
            }
            "Boost" => {
                let target = self.divider_ratio(net("VOUT"), net("FB"), net("GND"));
                let target = target.map_or(part.param_f64("volts", 0.0), |ratio| part.param_f64("vref", 0.0) * ratio);
                let target = target.min(part.param_f64("out_max", f64::INFINITY));
                net("VOUT").zip(at("SW").or_else(|| at("VIN")).map(|v| v.max(target))).into_iter().collect()
            }
            "UsbHost" => net("VBUS").map(|net| (net, part.param_f64("volts", 5.0))).into_iter().collect(),
            "Ldo" => {
                let volts = at("IN").map(|v| v.min(part.param_f64("volts", 0.0)));
                net("OUT").zip(volts).into_iter().collect()
            }
            "Buck" => {
                let target = self.divider_ratio(net("VOUT"), net("FB"), net("GND"));
                let target = target.map(|ratio| part.param_f64("vref", 0.0) * ratio);
                net("VOUT").zip(at("VIN").zip(target).map(|(v, target)| v.min(target))).into_iter().collect()
            }
            // the inductor, a "Ferrite", carries it on to the output
            "BuckSw" => {
                let behind = net("SW").and_then(|switch| self.behind_inductor(switch));
                let ratio = if net("FB") == behind { Some(1.0) } else { self.divider_ratio(behind, net("FB"), net("GND")) };
                let target = ratio.map(|ratio| part.param_f64("vref", 0.0) * ratio);
                net("SW").zip(at("VIN").zip(target).map(|(v, target)| v.min(target))).into_iter().collect()
            }
            "Resistor" | "Ferrite" if part.param_f64("ohms", f64::INFINITY) <= 1.0 => both("1", "2"),
            "ResistorPack" if part.param_f64("ohms", f64::INFINITY) <= 1.0 => {
                let pairs = [("1.1", "1.2"), ("2.1", "2.2"), ("3.1", "3.2"), ("4.1", "4.2"), ("5.1", "5.2"), ("6.1", "6.2")];
                let more = [("7.1", "7.2"), ("8.1", "8.2"), ("9.1", "9.2")];
                let found = pairs.into_iter().chain(more).map(|(a, b)| -> Vec<(&str, f64)> { both(a, b) });
                found.flatten().collect()
            }
            "Switch" if part.params.get("closed").and_then(serde_json::Value::as_bool) == Some(true) => both("1", "2"),
            "PMosfet" => both("D", "S"),
            "Diode" => through("A", "K", part.param_f64("vf", 0.0)).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// The net on the other side of the inductor on a switch node.
    fn behind_inductor(&self, switch: &str) -> Option<&'a str> {
        let inductors = self.spec.parts.iter().filter(|part| part.model == "Ferrite");
        let mut ends = inductors.filter_map(|part| Some([net_of(part, "1")?, net_of(part, "2")?]));
        ends.find_map(|[a, b]| if a == switch { Some(b) } else { (b == switch).then_some(a) })
    }

    /// (Rtop + Rbottom) / Rbottom of the divider from `top` through `middle` to `bottom`.
    fn divider_ratio(&self, top: Option<&str>, middle: Option<&str>, bottom: Option<&str>) -> Option<f64> {
        let between = |a: &str, b: &str| {
            let conductance: f64 = self
                .spec
                .parts
                .iter()
                .filter(|part| part.model == "Resistor")
                .filter(|part| match (net_of(part, "1"), net_of(part, "2")) {
                    (Some(x), Some(y)) => (x == a && y == b) || (x == b && y == a),
                    _ => false,
                })
                .map(|part| 1.0 / part.param_f64("ohms", f64::INFINITY).max(1e-3))
                .sum();
            (conductance > 0.0).then_some(1.0 / conductance)
        };
        let (top, middle, bottom) = (top?, middle?, bottom?);
        Some(1.0 + between(top, middle)? / between(middle, bottom)?)
    }

    fn lonely_nets(&self, left_open: &BTreeSet<String>, findings: &mut Vec<Finding>) {
        let is_lonely = |(net, on_net): &(&&str, &Pins)| on_net.len() == 1 && !left_open.contains(**net);
        let mut lonely: Vec<_> = self.nets.iter().filter(is_lonely).collect();
        lonely.sort_by_cached_key(|(net, _)| natural_key(net));
        for (net, on_net) in lonely {
            let (part, pin) = on_net[0];
            // a pad of a module to which the board has connected nothing
            if crate::inside::is_within(net, &part.reference) {
                continue;
            }
            // a landing without a cable is normal, a chip pin on a named net that goes nowhere is not
            let severity = match part.model.as_str() {
                "Connector" | "TestPoint" | "UsbConnector" => Severity::Info,
                _ => Severity::Warning,
            };
            let message = format!("net {net} only reaches {}.{} ({}): {NOWHERE}", part.reference, pin.number, pin.name);
            findings.push(finding(severity, Kind::Signal, &[&part.reference], &[net], message));
        }
    }
}

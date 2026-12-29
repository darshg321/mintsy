//! Lights that can never light, because of where they sit: whatever happens on the board, their anode is never above their cathode.
use super::{Board, model, net_of};
use crate::finding;
use crate::pinout::is_ground;
use board::{Finding, Kind, PartSpec, PinSpec, Severity};
use std::collections::BTreeSet;

/// Where a net can get its voltage from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level<'a> {
    Ground,
    Supply(&'a str),
    /// A plug, or a part of which nobody knows what it can do.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// What can lift a net.
    Up,
    /// What can pull it down.
    Down,
}

impl Board<'_> {
    /// Diodes for everything else sit backwards most of the time and are meant to: they protect or they block.
    pub(super) fn lights(&self, findings: &mut Vec<Finding>) {
        let lights = self.spec.parts.iter().filter(|part| part.model == "Led");
        let ends = lights.filter_map(|part| Some((part, net_of(part, "A")?, net_of(part, "K")?)));
        let mut ends = ends.filter(|(_, anode, cathode)| anode != cathode).peekable();
        if ends.peek().is_none() {
            return;
        }
        let rails = Rails::of(self);
        for (part, anode, cathode) in ends {
            let from = |net, way| rails.from(net, way, &part.reference);
            let (lifts, sinks) = (from(anode, Way::Up), from(cathode, Way::Down));
            let never = !lifts.is_empty() && !sinks.is_empty();
            let never = never && lifts.iter().all(|high| sinks.iter().all(|low| rails.is_never_above(*high, *low)));
            // it is no light in the wrong place if there is never a voltage across it either
            let is_reversed = || {
                let highs = from(cathode, Way::Up).into_iter().filter(|high| matches!(high, Level::Supply(_)));
                let lows = from(anode, Way::Down);
                highs.into_iter().any(|high| lows.iter().any(|low| !rails.is_never_above(high, *low)))
            };
            if never && is_reversed() {
                let name = &part.reference;
                let sentence =
                    format!("{name} can never light as it sits: nothing brings its anode, {anode}, above its cathode, {cathode}");
                findings.push(finding(Severity::Warning, Kind::Silent, &[name], &[], sentence));
            }
        }
    }
}

struct Rails<'b, 'a> {
    board: &'b Board<'a>,
    grounds: BTreeSet<&'a str>,
    supplies: BTreeSet<&'a str>,
    volts: std::collections::BTreeMap<&'b str, f64>,
    /// Something on the board can be below ground.
    has_negative: bool,
}

/// "-12V", "VEE", "V-"
fn is_negative(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or_default().to_ascii_uppercase();
    let digit = |text: &str| text.starts_with(|c: char| c.is_ascii_digit());
    name.strip_prefix('-').is_some_and(|rest| digit(rest) || rest.starts_with('V'))
        || ["V-", "VS-", "V_NEG", "VNEG", "VEE"].iter().any(|own| name.starts_with(own))
}

impl<'b, 'a> Rails<'b, 'a> {
    fn of(board: &'b Board<'a>) -> Self {
        let (mut grounds, mut supplies) = (BTreeSet::new(), BTreeSet::new());
        let mut has_negative = board.nets.keys().any(|net| is_negative(net));
        for (net, on_net) in &board.nets {
            for (part, pin) in on_net {
                let pairs = model(part).map_or(&[][..], |model| model.supplies);
                let (plus, minus) =
                    (pairs.iter().any(|(plus, _)| *plus == pin.name), pairs.iter().any(|(_, minus)| *minus == pin.name));
                has_negative |= is_negative(&pin.name) && !is_ground(net);
                if is_ground(net) || minus && is_ground(&pin.name) {
                    grounds.insert(*net);
                } else if plus || matches!(board.kind(part, pin), "power_in" | "power_out") {
                    supplies.insert(*net);
                }
            }
        }
        let volts = board.rail_volts();
        let is_up = |net: &&str| volts.get(net).is_some_and(|volts| *volts > 0.5);
        supplies.extend(board.nets.keys().copied().filter(is_up));
        supplies.retain(|net| !grounds.contains(net));
        Self { board, grounds, supplies, volts, has_negative }
    }

    fn is_never_above(&self, high: Level, low: Level) -> bool {
        match (high, low) {
            (Level::Unknown, _) | (Level::Supply(_), Level::Unknown | Level::Ground) => false,
            (Level::Ground, Level::Unknown) => !self.has_negative,
            (Level::Ground, Level::Ground) => true,
            (Level::Ground, Level::Supply(low)) => !is_negative(low),
            (Level::Supply(high), Level::Supply(low)) => {
                high == low || self.volts.get(high).zip(self.volts.get(low)).is_some_and(|(high, low)| high <= low)
            }
        }
    }

    /// Follows the current from or to a net, not through `light`, as far as supplies, ground and the pins of chips.
    fn from(&self, net: &'a str, way: Way, light: &str) -> BTreeSet<Level<'a>> {
        let (mut levels, mut seen) = (BTreeSet::new(), vec![net]);
        let mut at = 0;
        while let Some(net) = seen.get(at).copied() {
            at += 1;
            if self.grounds.contains(net) {
                levels.insert(Level::Ground);
                continue;
            }
            if self.supplies.contains(net) {
                levels.insert(Level::Supply(net));
                continue;
            }
            for (part, pin) in self.board.nets.get(net).into_iter().flatten().filter(|(part, _)| part.reference != light) {
                for next in self.through(part, pin, way, &mut levels) {
                    if !seen.contains(&next) {
                        seen.push(next);
                    }
                }
            }
        }
        levels
    }

    /// The nets that a part joins to this pin, for a current this way. What it does by itself goes to `levels`.
    fn through(&self, part: &'a PartSpec, pin: &PinSpec, way: Way, levels: &mut BTreeSet<Level<'a>>) -> Vec<&'a str> {
        let role = pin.name.as_str();
        let to = |roles: &[&str]| -> Vec<&'a str> {
            let others = part.pins.iter().filter(|other| other.number != pin.number && roles.contains(&other.name.as_str()));
            others.filter_map(|other| other.net.as_deref()).collect()
        };
        match part.model.as_str() {
            "Resistor" | "Ferrite" | "Switch" => to(&["1", "2"]),
            // "3.1" and "3.2" are one resistor, unless one end of all is "COM"
            "ResistorPack" => {
                let number = role.split('.').next().unwrap_or_default();
                let ends = [format!("{number}.1"), format!("{number}.2")];
                let has_common = part.pins.iter().any(|pin| pin.name == "COM");
                if role == "COM" { vec![] } else { to(&[&ends[0], &ends[1], if has_common { "COM" } else { "" }]) }
            }
            "Capacitor" => {
                let is_steady = |net: &&str| self.grounds.contains(net) || self.supplies.contains(net);
                if !to(&["1", "2"]).iter().all(is_steady) {
                    levels.insert(Level::Unknown);
                }
                Vec::new()
            }
            "Diode" | "Led" if !part.params.contains_key("breakdown") => match (role, way) {
                ("K", Way::Up) => to(&["A"]),
                ("A", Way::Down) => to(&["K"]),
                _ => Vec::new(),
            },
            "PMosfet" | "NMosfet" if role == "G" => Vec::new(),
            "PMosfet" | "NMosfet" => to(&["D", "S"]),
            "Npn" | "Pnp" => to(&["B", "C", "E"]),
            "TestPoint" | "Crystal" => Vec::new(),
            _ => {
                let known = model(part).filter(|model| (model.processor || model.name == "Logic") && !part.external);
                let supplies = known.into_iter().flat_map(|model| model.supplies).filter_map(|(plus, _)| net_of(part, plus));
                let supplies: Vec<&str> = supplies.collect();
                match way {
                    _ if supplies.is_empty() => drop(levels.insert(Level::Unknown)),
                    Way::Up => levels.extend(supplies.into_iter().map(Level::Supply)),
                    Way::Down => drop(levels.insert(Level::Ground)),
                }
                Vec::new()
            }
        }
    }
}

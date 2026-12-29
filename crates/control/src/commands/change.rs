//! What is different on the board after a hand was at it.
use super::look::{lamps, listed, over, processors, rails, volts, without_supply};
use crate::world::World;
use board::Finding;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// A supply or a contact that moved by less than this did not change.
const VOLTS: f64 = 0.1;
/// Lines of text from each serial port in a result.
const LINES: usize = 6;

type Reading = (String, Option<f64>);

/// A chip with one of these pins talks on a bus, which moves all the time whether or not a hand is at the board.
const BUS: [&str; 9] = ["SCL", "SDA", "SCK", "SCLK", "MOSI", "MISO", "SDI", "SDO", "CLK"];

/// The nets of these parts, and those behind the gates, level shifters and transistors on them. What a processor does then is
/// told by its state and by what it prints.
fn around(world: &World, near: &[String], supplies: &[String]) -> Vec<String> {
    let spec = &world.loaded.spec;
    let is_signal = |net: &&String| !supplies.contains(net) && !net.to_uppercase().ends_with("GND");
    let of = |part: &board::PartSpec| part.pins.iter().filter_map(|pin| pin.net.clone()).collect::<Vec<_>>();
    let own: Vec<String> = spec.parts.iter().filter(|part| near.contains(&part.reference)).flat_map(&of).collect();
    let passes_on = |part: &&board::PartSpec| {
        !part.external
            && !spec.processors.contains(&part.reference)
            && !part.pins.iter().any(|pin| BUS.contains(&pin.name.to_uppercase().as_str()))
            && part.pins.iter().filter_map(|pin| pin.net.as_ref()).filter(is_signal).any(|net| own.contains(net))
    };
    let behind: Vec<String> = spec.parts.iter().filter(passes_on).flat_map(&of).collect();
    [own, behind].concat()
}

/// The board at one moment, as far as a person at the bench would notice.
pub struct Moment {
    /// By net, `None` for one that floats.
    volts: Vec<Reading>,
    lamps: Value,
    processors: Value,
    resets: Value,
    without_supply: BTreeSet<String>,
    devices: BTreeSet<String>,
    findings: Vec<Finding>,
    received: Vec<u64>,
}

impl Moment {
    /// Looks at the supplies, and at the nets around these parts.
    pub fn now(world: &mut World, near: &[String]) -> Self {
        let mut nets = rails(&world.loaded.spec);
        nets.extend(around(world, near, &nets));
        nets.sort();
        nets.dedup();
        let volts = nets.into_iter().map(|net| (world.volts(&net), net)).map(|(volts, net)| (net, volts)).collect();
        let describe = world.board().describe();
        let status = world.status();
        let resets = status.as_object().into_iter().flatten().map(|(name, status)| (name.clone(), status["resets"].clone()));
        Self {
            volts,
            lamps: lamps(&describe),
            processors: processors(&status),
            resets: resets.collect(),
            without_supply: without_supply(&describe).into_iter().collect(),
            devices: world.usb_devices().into_iter().collect(),
            findings: world.findings(),
            received: world.ports().iter().map(|port| port.received).collect(),
        }
    }

    /// Only what is different now, by the names that `state` uses.
    pub fn changes(&self, world: &mut World, near: &[String]) -> Value {
        let now = Self::now(world, near);
        let mut changes = Map::new();
        let mut add = |name: &str, value: Value| {
            let is_empty = value.as_object().is_some_and(Map::is_empty) || value.as_array().is_some_and(Vec::is_empty);
            if !is_empty {
                changes.insert(name.into(), value);
            }
        };
        let moved = |(was, is): (&Reading, &Reading)| {
            let same = match (was.1, is.1) {
                (Some(was), Some(is)) => (was - is).abs() < VOLTS,
                (was, is) => was.is_none() && is.is_none(),
            };
            (!same).then(|| (is.0.clone(), json!({ "was": volts(was.1), "is": volts(is.1) })))
        };
        add("volts", self.volts.iter().zip(&now.volts).filter_map(moved).collect());
        add("leds", differing(&self.lamps, &now.lamps));
        add("processors", differing(&self.processors, &now.processors));
        add("resets", differing(&self.resets, &now.resets));
        add("lost_supply", now.without_supply.difference(&self.without_supply).cloned().collect());
        add("got_supply", self.without_supply.difference(&now.without_supply).cloned().collect());
        add("usb_devices_gone", self.devices.difference(&now.devices).cloned().collect());
        add("usb_devices_new", now.devices.difference(&self.devices).cloned().collect());
        let is_new = |f: &&Finding| {
            let same = |old: &Finding| {
                (old.kind, &old.message, &old.parts, old.is_open()) == (f.kind, &f.message, &f.parts, f.is_open())
            };
            !self.findings.iter().any(same)
        };
        // their causes were places in the whole list
        let new: Vec<Finding> = now.findings.iter().filter(is_new).map(|f| Finding { cause: None, ..f.clone() }).collect();
        add("new_findings", listed(&new, false).into());
        add("over", over(&new, false).into());
        let ports = world.ports();
        let said = ports.iter().enumerate().filter_map(|(at, port)| {
            let text = String::from_utf8_lossy(port.after(self.received.get(at).copied().unwrap_or(0))).into_owned();
            let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|line| !line.is_empty()).collect();
            let last = &lines[lines.len().saturating_sub(LINES)..];
            (!last.is_empty()).then(|| (port.name.clone(), json!(last)))
        });
        add("printed", said.collect());
        if changes.is_empty() { json!("nothing") } else { changes.into() }
    }
}

/// Entries of a table that are not as before, with both values.
fn differing(was: &Value, is: &Value) -> Value {
    let entries = is.as_object().into_iter().flatten().filter(|(name, value)| was[name.as_str()] != **value);
    entries.map(|(name, value)| (name.clone(), json!({ "was": was[name.as_str()], "is": value }))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Plan;
    use kicad::{Changes, Plug};
    use std::collections::BTreeMap;

    /// A button with a pull-up at an inverter. The net behind the inverter is not at the button, but it changes with it.
    #[test]
    fn a_net_behind_a_gate_counts() {
        let part = |reference: &str, value: &str, footprint: &str, symbol: &str| {
            let (library, name) = symbol.split_once(':').unwrap();
            format!(
                "(comp (ref \"{reference}\") (value \"{value}\") (footprint \"{footprint}\") (libsource (lib \"{library}\") (part \
                 \"{name}\") (description \"\")))"
            )
        };
        let net = |name: &str, nodes: &[&str]| {
            let node = |node: &&str| {
                let (part, pin) = node.split_once('.').unwrap();
                let (pin, name) = pin.split_once(':').unwrap_or((pin, ""));
                format!("(node (ref \"{part}\") (pin \"{pin}\") (pinfunction \"{name}\") (pintype \"passive\"))")
            };
            format!("(net (code \"1\") (name \"{name}\") {})", nodes.iter().map(node).collect::<String>())
        };
        let parts = [
            part("U1", "SN74LVC1G04DBV", "Package_TO_SOT_SMD:SOT-23-5", "74xGxx:SN74LVC1G04DBV"),
            part("R1", "10k", "Resistor_SMD:R_0402_1005Metric", "Device:R"),
            part("SW1", "SW_Push", "Button_Switch_SMD:SW_SPST_B3U-1000P", "Switch:SW_Push"),
        ];
        let nets = [
            net("+3V3", &["U1.5:VCC", "R1.1"]),
            net("GND", &["U1.3:GND", "SW1.2"]),
            net("/IN", &["U1.2:A", "R1.2", "SW1.1"]),
            net("/OUT", &["U1.4:Y"]),
            net("unconnected-(U1-NC-Pad1)", &["U1.1:NC"]),
        ];
        let file = std::env::temp_dir().join(format!("boardsim-behind-{}.net", std::process::id()));
        std::fs::write(&file, format!("(export (version \"E\") (components {}) (nets {}))", parts.concat(), nets.concat()))
            .unwrap();
        let wires = [("POS", "+3V3"), ("NEG", "GND")].map(|(role, net)| (role.to_owned(), vec![net.to_owned()]));
        let battery = Plug {
            model: "Battery".into(),
            params: json!({ "volts": 3.3 }).as_object().unwrap().clone(),
            wires: BTreeMap::from(wires),
            ..Plug::default()
        };
        let changes = Changes { plugs: BTreeMap::from([("BAT1".to_owned(), Some(battery))]), ..Changes::default() };
        let mut world = World::new(Plan { path: file.clone(), changes, ..Plan::default() }).unwrap();
        std::fs::remove_file(&file).unwrap();
        world.advance(5_000_000);
        let near = ["SW1".to_owned()];
        let before = Moment::now(&mut world, &near);
        world.push("SW1", true).unwrap();
        for _ in 0..4 {
            world.advance(5_000_000); // the contact bounces
        }
        let changes = before.changes(&mut world, &near);
        let is = |net: &str| changes["volts"][net]["is"].as_f64().unwrap_or_else(|| panic!("{net}: {changes}"));
        assert!(is("/IN") < 0.1 && is("/OUT") > 3.0, "{changes}");
        assert!(changes["volts"].get("+3V3").is_none(), "{changes}");
    }
}

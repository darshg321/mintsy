//! What is different on the board after a hand was at it.
use super::look::{lamps, listed, processors, rails, volts, without_supply};
use crate::world::World;
use board::Finding;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// A supply or a contact that moved by less than this did not change.
const VOLTS: f64 = 0.1;
/// Lines of text from each serial port in a result.
const LINES: usize = 6;

type Reading = (String, Option<f64>);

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
    /// Looks at the supplies, and at the nets of these parts.
    pub fn now(world: &mut World, near: &[String]) -> Self {
        let mut nets = rails(&world.loaded.spec);
        for part in world.loaded.spec.parts.iter().filter(|part| near.contains(&part.reference)) {
            nets.extend(part.pins.iter().filter_map(|pin| pin.net.clone()));
        }
        nets.sort();
        nets.dedup();
        let volts = nets.into_iter().map(|net| (world.volts(&net), net)).map(|(volts, net)| (net, volts)).collect();
        let describe = world.board().describe();
        let status = world.machine.status();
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
            !self.findings.iter().any(|old| (old.kind, &old.message, &old.parts) == (f.kind, &f.message, &f.parts))
        };
        // their causes were places in the whole list
        let new: Vec<Finding> = now.findings.iter().filter(is_new).map(|f| Finding { cause: None, ..f.clone() }).collect();
        add("new_findings", listed(&new, false).into());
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

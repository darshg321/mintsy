//! The board as it is really wired: the netlist, plus injected faults, plus the modules on their cables.
use crate::bridges;
use crate::faults::{Fault, PadRef};
use crate::harness::Plug;
use crate::netlist::{Component, Netlist, natural_key};
use anyhow::{Context, Result, bail};
use board::{PartSpec, PinSpec};
use library::{Library, models};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default)]
pub struct Wiring {
    pub nets: Vec<String>,
    pub components: Vec<Component>,
    pub plugs: BTreeMap<String, Plug>,
    /// Net name -> the net it was merged into.
    pub aliases: BTreeMap<String, String>,
    /// Parts whose value a fault replaced.
    pub revalued: BTreeSet<String>,
    removed: BTreeSet<String>,
}

impl Wiring {
    pub fn new(netlist: Netlist, plugs: BTreeMap<String, Plug>) -> Self {
        Self { nets: netlist.nets, components: netlist.components, plugs, ..Self::default() }
    }

    pub fn apply(&mut self, fault: &Fault) -> Result<()> {
        match fault {
            Fault::Swap(a, b) if self.plugs.contains_key(&a.part) || self.plugs.contains_key(&b.part) => {
                let (first, second) = (self.wire(a)?.clone(), self.wire(b)?.clone());
                *self.wire(a)? = second;
                *self.wire(b)? = first;
            }
            Fault::Swap(a, b) => {
                let first = self.pad(a)?.clone();
                let second = std::mem::replace(self.pad(b)?, first);
                *self.pad(a)? = second;
            }
            Fault::Cut(pad) if self.plugs.contains_key(&pad.part) => self.wire(pad)?.clear(),
            Fault::Cut(pad) => *self.pad(pad)? = None,
            Fault::Short(a, b) => {
                let (a, b) = (self.land(a)?, self.land(b)?);
                self.merge(&a, &b);
            }
            Fault::Value(part, value) => {
                self.component(part)?.value.clone_from(value);
                self.revalued.insert(part.clone());
            }
            Fault::Remove(part) => {
                if self.plugs.remove(part).is_none() {
                    self.component(part)?;
                    self.components.retain(|component| component.reference != *part);
                }
                self.removed.insert(part.clone());
            }
            Fault::Move(wire, end) => {
                if !self.plugs.contains_key(&wire.part) {
                    bail!("{} is not a plug-in module. There are: {}", wire.part, self.plug_names());
                }
                self.check_end(end)?;
                *self.wire(wire)? = vec![end.clone()];
            }
        }
        Ok(())
    }

    fn plug_names(&self) -> String {
        self.plugs.keys().cloned().collect::<Vec<_>>().join(", ")
    }

    fn component(&mut self, reference: &str) -> Result<&mut Component> {
        if self.plugs.contains_key(reference) {
            bail!("{reference} is a plug-in module, not a part on the board");
        }
        self.components
            .iter_mut()
            .find(|component| component.reference == reference)
            .with_context(|| format!("there is no part {reference} on this board"))
    }

    /// The net slot of a pad.
    fn pad(&mut self, pad: &PadRef) -> Result<&mut Option<String>> {
        let component = self.component(&pad.part)?;
        let numbers = component.pins.iter().map(|pin| pin.number.as_str());
        let known = if component.pins.len() > 16 {
            format!("{} pads, named like {}", component.pins.len(), numbers.take(4).collect::<Vec<_>>().join(", "))
        } else {
            format!("pads {}", numbers.collect::<Vec<_>>().join(", "))
        };
        match component.pins.iter_mut().find(|pin| pin.number == pad.pad) {
            Some(pin) => Ok(&mut pin.net),
            None => bail!("{} has no pad {}: it has {known}", pad.part, pad.pad),
        }
    }

    /// Where a plug's wire goes.
    fn wire(&mut self, wire: &PadRef) -> Result<&mut Vec<String>> {
        let names = self.plug_names();
        let Some(plug) = self.plugs.get_mut(&wire.part) else {
            bail!("{} is not a plug-in module. There are: {names}", wire.part)
        };
        if let Some(model) = models::find(&plug.model)
            && !model.roles.contains(&wire.pad.as_str())
        {
            let roles = model.roles;
            bail!("{} has no wire {}: it has {}", wire.part, wire.pad, roles.join(", "));
        }
        Ok(plug.wires.entry(wire.pad.clone()).or_default())
    }

    /// Finds a net by name; "SCL" also finds "/SCL".
    pub fn net(&self, name: &str) -> Option<String> {
        let known = |name: &str| self.nets.iter().any(|net| net == name) || self.aliases.contains_key(name);
        let rooted = format!("/{name}");
        let found = [name, rooted.as_str()].into_iter().find(|name| known(name))?;
        let mut net = found;
        while let Some(target) = self.aliases.get(net) {
            net = target;
        }
        Some(net.to_owned())
    }

    /// Every vanished net name with the net it ended up in.
    pub fn merged_nets(&self) -> BTreeMap<String, String> {
        self.aliases.keys().filter_map(|name| Some((name.clone(), self.net(name)?))).collect()
    }

    fn is_plug_wire(&self, end: &str) -> bool {
        PadRef::parse(end).is_some_and(|pad| self.plugs.contains_key(&pad.part))
    }

    fn is_removed(&self, end: &str) -> bool {
        PadRef::parse(end).is_some_and(|pad| self.removed.contains(&pad.part))
    }

    /// The net at a pad or with a name. Soldering to a pad without a net gives it one.
    fn land(&mut self, end: &str) -> Result<String> {
        if let Some(net) = self.net(end) {
            return Ok(net);
        }
        let Some(pad) = PadRef::parse(end) else {
            let mut close: Vec<_> =
                self.nets.iter().filter(|net| net.to_lowercase().contains(&end.to_lowercase())).cloned().collect();
            close.truncate(5);
            let hint = if close.is_empty() { String::new() } else { format!(". Similar: {}", close.join(", ")) };
            bail!("there is no net or pad called '{end}'{hint}");
        };
        let slot = self.pad(&pad)?;
        if let Some(net) = slot {
            return Ok(net.clone());
        }
        *slot = Some(end.to_owned());
        self.nets.push(end.to_owned());
        Ok(end.to_owned())
    }

    fn check_end(&mut self, end: &str) -> Result<()> {
        if let Some(wire) = PadRef::parse(end).filter(|_| self.is_plug_wire(end)) {
            return self.wire(&wire).map(|_| ());
        }
        if self.net(end).is_some() {
            return Ok(());
        }
        match PadRef::parse(end) {
            Some(pad) => self.pad(&pad).map(|_| ()),
            None => self.land(end).map(|_| ()),
        }
    }

    /// Joins two nets under the name of the busier one, so shorting /SCL to GND leaves GND.
    pub fn merge(&mut self, a: &str, b: &str) -> String {
        if a == b {
            return a.to_owned();
        }
        let pins = |net: &str| {
            let on_net = |component: &Component| component.pins.iter().filter(|p| p.net.as_deref() == Some(net)).count();
            self.components.iter().map(on_net).sum::<usize>()
        };
        let (keep, drop) = if pins(b) > pins(a) { (b, a) } else { (a, b) };
        for pin in self.components.iter_mut().flat_map(|component| &mut component.pins) {
            if pin.net.as_deref() == Some(drop) {
                pin.net = Some(keep.to_owned());
            }
        }
        self.nets.retain(|net| net != drop);
        self.aliases.insert(drop.to_owned(), keep.to_owned());
        keep.to_owned()
    }

    /// Joins the nets at pads that a footprint joins with its copper, unless the model of the part does that itself.
    pub fn join_bridged(&mut self, library: &Library) {
        let is_other = |component: &&Component| !component.bridged.is_empty() && !bridges::is_jumper(library, component);
        let mut joints: Vec<(String, String)> = Vec::new();
        for component in self.components.iter().filter(is_other) {
            for pads in &component.bridged {
                let nets = component.pins.iter().filter(|pin| pads.contains(&pin.number)).filter_map(|pin| pin.net.clone());
                let nets: Vec<String> = nets.collect();
                joints.extend(nets.windows(2).map(|pair| (pair[0].clone(), pair[1].clone())));
            }
        }
        for (a, b) in joints {
            if let (Some(a), Some(b)) = (self.net(&a), self.net(&b)) {
                self.merge(&a, &b);
            }
        }
    }

    /// Lands every plug wire and returns the plugs as parts. Wires that share an end become one conductor.
    pub fn connect_plugs(&mut self) -> Result<Vec<PartSpec>> {
        let mut wires: Vec<(PadRef, Vec<String>)> = Vec::new();
        for (reference, plug) in &self.plugs {
            for (role, ends) in &plug.wires {
                wires.push((PadRef { part: reference.clone(), pad: role.clone() }, ends.clone()));
            }
        }
        let index: BTreeMap<String, usize> = wires.iter().enumerate().map(|(at, (wire, _))| (wire.to_string(), at)).collect();

        // conductor of each wire; wires soldered to other wires share one
        let mut conductor: Vec<usize> = (0..wires.len()).collect();
        let mut landings: Vec<(usize, String)> = Vec::new();
        for (at, (wire, ends)) in wires.iter().enumerate() {
            for end in ends {
                if self.is_plug_wire(end) {
                    self.check_end(end).with_context(|| format!("wire {wire}"))?;
                    // a wire that goes nowhere has no entry, and joins nothing
                    let Some(other) = index.get(end) else { continue };
                    let (from, to) = (conductor[at], conductor[*other]);
                    conductor.iter_mut().filter(|c| **c == from).for_each(|c| *c = to);
                } else if !self.is_removed(end) {
                    let net = self.land(end).with_context(|| format!("wire {wire}"))?;
                    landings.push((at, net));
                }
            }
        }
        let mut nets: BTreeMap<usize, String> = BTreeMap::new();
        for (at, net) in landings {
            let net = self.net(&net).unwrap_or(net);
            let merged = match nets.get(&conductor[at]).and_then(|name| self.net(name)) {
                Some(first) => self.merge(&first, &net),
                None => net,
            };
            nets.insert(conductor[at], merged);
        }
        // two modules wired to each other and to nothing on the board
        for (at, (wire, _)) in wires.iter().enumerate() {
            let shared = conductor.iter().filter(|c| **c == conductor[at]).count() > 1;
            if shared && !nets.contains_key(&conductor[at]) {
                self.nets.push(wire.to_string());
                nets.insert(conductor[at], wire.to_string());
            }
        }
        self.nets.sort_by_cached_key(|net| natural_key(net));

        let mut parts = Vec::new();
        for (reference, plug) in &self.plugs {
            // a model that cannot be used now is wired as somebody wrote it down: he knows it, and the board runs without it
            let wires = || plug.wires.keys().map(String::as_str).collect();
            let roles: Vec<&str> = models::find(&plug.model).map_or_else(wires, |model| model.roles.to_vec());
            let net = |role: &str| {
                let at = index.get(&format!("{reference}.{role}"))?;
                self.net(nets.get(&conductor[*at])?)
            };
            // a part that is made to be soldered has only the wires that somebody has soldered to it
            let known = models::known(&plug.model).filter(|model| !model.external);
            let is_supply = |role: &str| known.is_some_and(|model| model.supplies.iter().any(|(a, b)| [*a, *b].contains(&role)));
            let is_there = |role: &&&str| known.is_none() || plug.wires.contains_key(**role) || is_supply(role);
            let pins = roles.iter().filter(is_there).map(|role| PinSpec {
                number: (*role).into(),
                name: (*role).into(),
                net: net(role),
            });
            parts.push(PartSpec {
                reference: reference.clone(),
                value: if plug.value.is_empty() { plug.model.clone() } else { plug.value.clone() },
                model: plug.model.clone(),
                external: true,
                pulled_out: false,
                params: plug.params.clone(),
                pins: pins.collect(),
                gives: BTreeMap::new(),
                takes: Vec::new(),
            });
        }
        Ok(parts)
    }
}

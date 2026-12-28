//! A look at the board as a whole, now and then: supplies that leave parts without power, parts that get far too hot. And
//! what follows from a bad supply: it explains the silent chips behind it.
use crate::finding::{Kind, Story};
use crate::solver::NONE;
use crate::state::{Core, PartInfo};
use crate::{Fabric, Finding, Ns, PartId, Severity};
use std::collections::VecDeque;

/// A supply with less than this many volts is off.
const DEAD: f64 = 0.5;
/// Regulators, chargers and switches get this long to come up, or a supply to come back.
const PATIENCE: Ns = 500_000_000;
/// Switches and wires between a supply and whoever decides about it: a FET, the transistor at its gate, and two for good measure.
const SWITCHES: usize = 4;
/// No part of a board works at this temperature for long. The coolest that it can be has to be this hot.
const TOO_HOT: f64 = 175.0;

impl Fabric {
    /// Looks at the supplies and at the heat. Whoever runs the board calls it every 100 ms or so of board time, always at the
    /// same times, so that two runs stay the same.
    pub fn inspect(&mut self) {
        let lacking = self.core.lacking.iter().enumerate().filter(|(_, since)| since.is_some()).map(|(net, _)| net as u32);
        let on_purpose: Vec<u32> = lacking.filter(|net| self.is_switched_off(*net, SWITCHES)).collect();
        self.core.look_at_supplies(&on_purpose);
        self.look_for_heat();
    }
    /// A chip that works keeps this supply switched off. That is its business: boards give their sensors no power until the program wants
    /// them. A supply that is off because of how something is wired is another matter.
    fn is_switched_off(&self, net: u32, depth: usize) -> bool {
        self.core.electrical_on.of(net).iter().any(|part| {
            let pin = self.parts[*part as usize].as_ref().and_then(|part| part.held_off_by());
            let control = pin.map_or(NONE, |pin| self.core.net(pin));
            depth > 0 && control != NONE && control != net && self.is_decided(control, depth - 1)
        })
    }
    fn is_decided(&self, control: u32, depth: usize) -> bool {
        let decides = |net: u32| {
            self.core.solver.net_pins.of(net).iter().any(|pin| {
                let pin = &self.core.pins[*pin as usize];
                let part = &self.core.part_info[pin.part.0 as usize];
                let drives = || self.core.solver.is_driven_by_logic(net);
                part.powered && (pin.processor != NONE || !part.rails.is_empty() && drives())
            })
        };
        // the wire itself, what resistors join to it, and what switches these
        let near = self.core.solver.net_edges.of(control).iter().filter_map(|edge| {
            let edge = &self.core.solver.edges[*edge as usize];
            let other = if edge.a == control { edge.b } else { edge.a };
            (!edge.switched && !self.core.solver.is_stiff(other)).then_some(other)
        });
        near.chain([control]).any(|net| decides(net) || self.is_switched_off(net, depth))
    }
    fn look_for_heat(&mut self) {
        for index in 0..self.core.part_info.len() {
            let info = &self.core.part_info[index];
            if info.external || info.pins.len() > 100 {
                continue;
            }
            let Some(reading) = self.estimate(index).filter(|reading| reading.coolest() > TOO_HOT) else { continue };
            let name = self.core.part_info[index].reference.clone();
            self.core.report(Severity::Error, Kind::Limits, &[&name], || {
                Story::new(format!("{name} gets far too hot")).shows("power", format!("{:.2} W", reading.watts)).shows(
                    "temperature, estimated",
                    format!("{:.0} °C to {:.0} °C", reading.celsius_range[0], reading.celsius_range[1]),
                )
            });
        }
    }
}

impl Core {
    /// Distance of every net from what supplies the board, counted in parts that pass on power. Of two bad supplies the one
    /// nearer to the source is the cause.
    fn measure_depths(&mut self) {
        let mut depth = vec![u32::MAX; self.nets.len()];
        let mut queue: VecDeque<u32> = self.sources().into();
        for net in &queue {
            depth[*net as usize] = 0;
        }
        while let Some(net) = queue.pop_front() {
            for next in self.neighbours(net) {
                if depth[next as usize] == u32::MAX {
                    depth[next as usize] = depth[net as usize] + 1;
                    queue.push_back(next);
                }
            }
        }
        self.depths = depth;
    }
    /// Nets that batteries, USB hosts and other plug-ins hold at a voltage.
    fn sources(&self) -> Vec<u32> {
        let outside = |part: PartId| self.part_info[part.0 as usize].external;
        let pins = self.pins.iter().zip(&self.solver.drives);
        let driven = pins.filter(|(pin, drive)| outside(pin.part) && drive.siemens >= 1.0 && drive.volts.abs() > 0.5);
        let edges = self.solver.edges.iter().filter(|e| outside(e.part) && e.siemens > 0.0 && e.emf.abs() > 0.5);
        let mut nets: Vec<u32> = driven.map(|(pin, _)| pin.net).chain(edges.flat_map(|e| [e.a, e.b])).collect();
        nets.retain(|net| *net != NONE && !self.solver.is_ground(*net));
        nets.sort_unstable();
        nets.dedup();
        nets
    }
    /// Nets on the other side of the parts that carry power at this one.
    pub(crate) fn neighbours(&self, net: u32) -> Vec<u32> {
        let through = self.solver.net_edges.of(net).iter().map(|edge| {
            let edge = &self.solver.edges[*edge as usize];
            if edge.a == net { edge.b } else { edge.a }
        });
        let parts = self.electrical_on.of(net).iter().flat_map(|part| &self.part_info[*part as usize].pins);
        let mut nets: Vec<u32> = through.chain(parts.map(|pin| self.net(*pin))).collect();
        nets.retain(|other| *other != NONE && *other != net && !self.solver.is_ground(*other));
        nets.sort_unstable();
        nets.dedup();
        nets
    }

    /// Reports every net that leaves chips without the supply they need.
    fn look_at_supplies(&mut self, on_purpose: &[u32]) {
        for net in 0..self.nets.len() as u32 {
            let net_is_ground = self.solver.is_ground(net);
            let lacking =
                |part: &&u32| self.part_info[**part as usize].rails.iter().any(|r| self.net(r.supply) == net && !self.rail_ok(r));
            let mut parts: Vec<u32> = self.supplied_by.of(net).iter().filter(lacking).copied().collect();
            parts.sort_unstable();
            parts.dedup();
            let since = &mut self.lacking[net as usize];
            if parts.is_empty() || net_is_ground {
                *since = None;
                continue;
            }
            if self.now - *since.get_or_insert(self.now) < PATIENCE {
                continue;
            }
            // nothing to worry about are plug-ins without a supply and parts that were switched off after they had run
            let never_ran = |part: &u32| !self.part_info[*part as usize].external && !self.part_info[*part as usize].ran;
            let is_off = on_purpose.contains(&net);
            let severity = if !is_off && parts.iter().any(never_ran) { Severity::Warning } else { Severity::Info };
            let name = self.net_name(net).to_owned();
            if self.known(severity, Kind::Power, &[&name]) {
                continue;
            }
            let names: Vec<String> = parts.iter().map(|part| self.part_info[*part as usize].reference.clone()).collect();
            let what = if is_off { "is switched off and does not give" } else { "does not give" };
            let mut story =
                Story::new(format!("{name} {what} {} the supply they need", names.join(", "))).volts(&name, self.net_volts(net));
            for (part, label) in parts.iter().zip(&names) {
                let rails = self.part_info[*part as usize].rails.iter().filter(|rail| self.net(rail.supply) == net);
                for rail in rails {
                    let needs = (format!("{label} needs"), format!("{:.2} V to {:.2} V", rail.min, rail.max));
                    if story.evidence.last().is_none_or(|last| (&last.what, &last.shows) != (&needs.0, &needs.1)) {
                        story = story.shows(needs.0, needs.1);
                    }
                }
            }
            self.report(severity, Kind::Power, &[&name], || story);
            if let Some(finding) = self.findings.iter_mut().rfind(|finding| finding.nets == [name.as_str()]) {
                finding.parts = names;
            }
            self.find_causes();
        }
    }

    /// Links every finding to the bad supply that explains it. Only after something new was found.
    pub(crate) fn find_causes(&mut self) {
        if self.lacking.is_empty() {
            return; // the board is still being put together
        }
        self.measure_depths();
        let unknown = self.blamed_on_unknown();
        let causes: Vec<Option<usize>> =
            unknown.into_iter().enumerate().map(|(index, part)| part.or_else(|| self.cause_of(index))).collect();
        for (finding, cause) in self.findings.iter_mut().zip(causes) {
            finding.cause = cause;
        }
    }
    pub(crate) fn net_named(&self, name: &str) -> Option<u32> {
        self.nets.iter().position(|net| net.name == name).map(|net| net as u32)
    }
    /// This net and those that feed it, as far as the outside world.
    fn upstream(&self, nets: &[u32]) -> Vec<u32> {
        let mut found = nets.to_vec();
        let mut at = 0;
        while let Some(net) = found.get(at).copied() {
            at += 1;
            for next in self.neighbours(net) {
                if self.depths[next as usize] < self.depths[net as usize] && !found.contains(&next) {
                    found.push(next);
                }
            }
        }
        found
    }
    /// Nets that a bad supply is about; for a regulator that does not run those at its pins.
    fn nets_of(&self, finding: &Finding) -> Vec<u32> {
        if !finding.nets.is_empty() {
            return finding.nets.iter().filter_map(|name| self.net_named(name)).collect();
        }
        let parts = self.part_info.iter().filter(|part| finding.parts.contains(&part.reference));
        let nets = parts.flat_map(|part| &part.pins).map(|pin| self.net(*pin));
        nets.filter(|net| *net != NONE && !self.solver.is_ground(*net)).collect()
    }
    fn cause_of(&self, index: usize) -> Option<usize> {
        let effect = &self.findings[index];
        if effect.kind == Kind::Library {
            return None;
        }
        // how far out a bad supply is, then how bad, then which came first
        let rank = |index: usize| {
            let finding = &self.findings[index];
            let depth = self.nets_of(finding).iter().map(|net| self.depths[*net as usize]).min().unwrap_or(u32::MAX);
            (depth, std::cmp::Reverse(finding.severity), index)
        };
        let is_power = effect.kind == Kind::Power;
        let behind = |part: &&PartInfo| effect.parts.contains(&part.reference) && !part.rails.is_empty();
        let mut parts = self.part_info.iter().filter(behind).peekable();
        if !is_power && parts.peek().is_some() && parts.all(|part| part.ran && !part.lost) {
            return None; // they have had their supply all the time
        }
        let supplies = if is_power {
            self.nets_of(effect)
        } else {
            let parts = self.part_info.iter().filter(|part| effect.parts.contains(&part.reference));
            parts.flat_map(|part| &part.rails).map(|rail| self.net(rail.supply)).filter(|net| *net != NONE).collect()
        };
        let feeds = self.upstream(&supplies);
        // where no source is left, a battery or another plug-in in trouble is to blame
        let fed = feeds.iter().any(|net| self.depths[*net as usize] == 0);
        let is_plug =
            |finding: &Finding| self.part_info.iter().any(|part| part.external && finding.parts.contains(&part.reference));
        let lost = !fed && effect.severity < Severity::Error;
        // Something can be wrong with a charger or regulator that supplies its board all the same. It explains something only if a
        // supply at one of its pins is bad.
        let is_named = |net: u32| {
            let name = self.net_name(net);
            self.findings.iter().any(|finding| finding.kind == Kind::Power && finding.nets.iter().any(|other| other == name))
        };
        let is_bad = |net: u32| {
            self.lacking[net as usize].is_some() || is_named(net) || self.net_volts(net).is_none_or(|volts| volts.abs() < DEAD)
        };
        let hurts = |finding: &Finding, net: u32| !finding.nets.is_empty() || is_bad(net);
        let explains = |other: &usize| {
            let finding = &self.findings[*other];
            *other != index
                && finding.kind == Kind::Power
                && (lost && is_plug(finding) && finding.severity == Severity::Error
                    || self.nets_of(finding).iter().any(|net| feeds.contains(net) && hurts(finding, *net))
                        && (!is_power || rank(*other) < rank(index)))
        };
        (0..self.findings.len()).filter(explains).min_by_key(|other| rank(*other))
    }
}

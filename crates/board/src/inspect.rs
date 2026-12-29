//! A look at the board as a whole, now and then: supplies that leave parts without power, parts that get far too hot. And
//! what follows from a bad supply: it explains the silent chips behind it.
use crate::finding::{Kind, Story};
use crate::solver::NONE;
use crate::state::{Core, PartInfo};
use crate::takers::Roads;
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
        self.core.hand.asking = true;
        self.look_for_heat();
        self.core.hand.asking = false;
        self.look_for_supply();
        self.core.look_for_what_is_over();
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
            let (watts, heat) = self.estimate(index);
            let [coolest, hottest] = heat.range;
            if coolest <= TOO_HOT {
                continue;
            }
            let name = self.core.part_info[index].reference.clone();
            // no word of its own: that a part carries too much current, as its model may say already, is the same trouble
            self.core.report(Severity::Error, Kind::Limits, &[&name], || {
                Story::new(format!("{name} gets far too hot"))
                    .shows("power", format!("{watts:.2} W"))
                    .shows("temperature, estimated", format!("{coolest:.0} °C to {hottest:.0} °C"))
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
    pub(crate) fn sources(&self) -> Vec<u32> {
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
        let mut next = 0;
        for net in 0..self.nets.len() as u32 {
            let first = next;
            next += self.takers[first..].iter().take_while(|taker| taker.net == net).count();
            let net_is_ground = self.solver.is_ground(net);
            let lacking =
                |part: &&u32| self.part_info[**part as usize].rails.iter().any(|r| self.net(r.supply) == net && !self.rail_ok(r));
            let mut parts: Vec<u32> = self.supplied_by.of(net).iter().filter(lacking).copied().collect();
            // a supply that is only too low is judged by those who know what they need
            let is_dead = next > first && self.net_volts(net).is_none_or(|volts| volts.abs() < DEAD);
            if is_dead && !net_is_ground && (!parts.is_empty() || self.is_supply_for(net, &self.takers[first..next])) {
                parts.extend(self.takers[first..next].iter().map(|taker| taker.part));
            } else if !is_dead {
                self.takers[first..next].iter_mut().for_each(|taker| taker.fed = true);
            }
            parts.sort_unstable();
            parts.dedup();
            let since = &mut self.lacking[net as usize];
            if parts.is_empty() || net_is_ground {
                if since.take().is_some() {
                    let name = self.net_name(net).to_owned();
                    self.settled(Kind::Power, &[&name]);
                }
                continue;
            }
            if self.now - *since.get_or_insert(self.now) < PATIENCE {
                continue;
            }
            // nothing to worry about are plug-ins without a supply and parts that were switched off after they had run
            let was_fed = |part: &u32| self.takers[first..next].iter().any(|taker| taker.part == *part && taker.fed);
            let never_ran = |part: &u32| {
                let info = &self.part_info[*part as usize];
                // a part that names no supplies counts as running all the time
                !info.external && !was_fed(part) && (!info.ran || info.rails.is_empty())
            };
            let is_off = on_purpose.contains(&net);
            let severity = if !is_off && parts.iter().any(never_ran) { Severity::Warning } else { Severity::Info };
            let name = self.net_name(net).to_owned();
            if self.known(severity, Kind::Power, &[&name]) {
                continue;
            }
            let names: Vec<String> = parts.iter().map(|part| self.part_info[*part as usize].reference.clone()).collect();
            let (severity, sentence) = if is_off {
                (severity, format!("{name} is switched off and does not give {} the supply they need", names.join(", ")))
            } else {
                self.without_supply(net, &names, severity)
            };
            let mut story = Story::new(sentence).volts(&name, self.net_volts(net));
            for (part, label) in parts.iter().zip(&names) {
                let rails = self.part_info[*part as usize].rails.iter().filter(|rail| self.net(rail.supply) == net);
                for rail in rails {
                    let needs = (format!("{label} needs"), format!("{:.2} V to {:.2} V", rail.min, rail.max));
                    if story.evidence.last().is_none_or(|last| (&last.what, &last.shows) != (&needs.0, &needs.1)) {
                        story = story.shows(needs.0, needs.1);
                    }
                }
            }
            for (diode, cathode, volts) in self.blocked_by(net) {
                story = story.shows(format!("{diode} lets nothing through"), format!("{volts:.2} V at its cathode, {cathode}"));
            }
            self.report(severity, Kind::Power, &[&name], || story);
            if let Some(index) = self.index_of(Kind::Power, &[&name]) {
                self.findings[index].parts = names;
                self.watch(index);
            }
            self.find_causes();
        }
    }

    /// Diodes that keep a voltage away from this dead net: their cathode has it, their anode is here.
    fn blocked_by(&self, net: u32) -> Vec<(String, String, f64)> {
        if self.net_volts(net).is_some_and(|volts| volts.abs() >= DEAD) {
            return Vec::new();
        }
        let end = |part: &PartInfo, role: &str| {
            let mut pins = part.pins.iter().copied();
            pins.find(|pin| self.pin_info[pin.0 as usize].name == role).map(|pin| self.net(pin)).filter(|net| *net != NONE)
        };
        let diodes = self.part_info.iter().filter(|part| part.model == "Diode" && end(part, "A") == Some(net));
        let blocking = diodes.filter_map(|part| {
            let cathode = end(part, "K")?;
            let volts = self.net_volts(cathode).filter(|volts| *volts > DEAD)?;
            Some((part.reference.clone(), self.net_name(cathode).to_owned(), volts))
        });
        blocking.collect()
    }

    /// What to say about a net that leaves these parts without a supply. One that nothing leads to is a mistake of the board.
    fn without_supply(&mut self, net: u32, parts: &[String], severity: Severity) -> (Severity, String) {
        self.measure_depths();
        let (name, need) = (self.net_name(net), if parts.len() > 1 { "need" } else { "needs" });
        let parts = parts.join(", ");
        let is_fed = self.depths[net as usize] != u32::MAX;
        let is_dead = self.net_volts(net).is_none_or(|volts| volts.abs() < DEAD) && severity >= Severity::Warning;
        let roads = if is_dead { self.roads_to(net) } else { Roads::default() };
        if is_fed || !is_dead {
            let whose = if need == "need" { "they need" } else { "it needs" };
            let hint = match roads.plugs[..] {
                [] => String::new(),
                [_] => format!("; {} is not plugged in", roads.plugs[0]),
                _ => format!("; {} are not plugged in", roads.plugs.join(" and ")),
            };
            return (severity, format!("{name} does not give {parts} the supply {whose}{hint}"));
        }
        let sentence = format!("nothing supplies {name}, which {parts} {need}");
        match roads.plugs[..] {
            [] if roads.open => (severity, sentence),
            [] => (Severity::Error, format!("{sentence}: no source and no connector leads to it")),
            [_] => (severity, format!("{sentence}: {} would, but it is not plugged in", roads.plugs[0])),
            _ => (severity, format!("{sentence}: {} would, but none of them is plugged in", roads.plugs.join(" or "))),
        }
    }

    /// Links every finding to the bad supply that explains it. Only after something new was found.
    pub(crate) fn find_causes(&mut self) {
        if self.lacking.is_empty() {
            return; // the board is still being put together
        }
        self.measure_depths();
        let unknown = self.blamed_on_unknown();
        let causes: Vec<Option<usize>> = unknown
            .into_iter()
            .enumerate()
            .map(|(index, part)| part.or_else(|| self.cause_of(index)).or_else(|| self.maker_of(index)))
            .collect();
        for (finding, cause) in self.findings.iter_mut().zip(causes) {
            finding.cause = cause.filter(|_| !crate::needs::is_about(finding));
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
            if self.depths[net as usize] == u32::MAX {
                let more: Vec<u32> = self.behind_unknown(net).into_iter().filter(|next| !found.contains(next)).collect();
                found.extend(more);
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
        let is_bad = |net: u32| {
            self.lacking[net as usize].is_some()
                || self.is_supply_trouble(net)
                || self.net_volts(net).is_none_or(|volts| volts.abs() < DEAD)
        };
        let hurts = |finding: &Finding, net: u32| !finding.nets.is_empty() || is_bad(net);
        // behind a part that is not in the library there is no telling how far from the source a net is, only which comes first
        let own = self.nets_of(effect);
        let comes_first = |finding: &Finding| {
            let nets = self.nets_of(finding);
            own.iter().all(|net| self.depths[*net as usize] == u32::MAX)
                && !self.upstream(&nets).iter().any(|net| own.contains(net))
        };
        let explains = |other: &usize| {
            let finding = &self.findings[*other];
            *other != index
                && finding.kind == Kind::Power
                && finding.is_open()
                && !crate::needs::is_about(finding)
                && (lost && is_plug(finding) && finding.severity == Severity::Error
                    || self.nets_of(finding).iter().any(|net| feeds.contains(net) && hurts(finding, *net))
                        && (!is_power || rank(*other) < rank(index) || comes_first(finding)))
        };
        (0..self.findings.len()).filter(explains).min_by_key(|other| rank(*other))
    }
}

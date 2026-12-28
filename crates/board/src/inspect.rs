//! A look at the board as a whole, now and then: supplies that leave parts without power, parts that get far too hot. And
//! what follows from a bad supply: it explains the silent chips behind it.
use crate::finding::{Kind, Story};
use crate::solver::NONE;
use crate::state::Core;
use crate::{Fabric, Finding, Ns, Severity};
use std::collections::VecDeque;

/// Regulators, chargers and switches get this long to come up, or a supply to come back.
const PATIENCE: Ns = 500_000_000;
/// No part of a board works at this temperature for long. The estimate is good to a factor of two, so half of the warming
/// has to be enough to get there.
const TOO_HOT: f64 = 150.0;

impl Fabric {
    /// Looks at the supplies and at the heat. Whoever runs the board calls it every 100 ms or so of board time, always at the
    /// same times, so that two runs stay the same.
    pub fn inspect(&mut self) {
        self.core.look_at_supplies();
        self.look_for_heat();
    }
    fn look_for_heat(&mut self) {
        for index in 0..self.core.part_info.len() {
            let info = &self.core.part_info[index];
            if info.external || info.pins.len() > 100 {
                continue;
            }
            let Some(reading) = self.read_part(index).filter(|reading| reading.warming() / 2.0 > TOO_HOT) else { continue };
            let name = self.core.part_info[index].reference.clone();
            self.core.report(Severity::Error, Kind::Limits, &[&name], || {
                Story::new(format!("{name} gets far too hot"))
                    .shows("power", format!("{:.2} W", reading.watts))
                    .shows("temperature, estimated", format!("{:.0} °C", reading.celsius))
            });
        }
    }

    /// Distance of every net from the outside world, counted in parts that pass on power. Of two bad supplies the one
    /// further out is the cause.
    pub(crate) fn measure_depths(&mut self) {
        let core = &mut self.core;
        let mut depth = vec![u32::MAX; core.nets.len()];
        let outside = core.part_info.iter().filter(|part| part.external || part.model.ends_with("Connector"));
        let mut queue: VecDeque<u32> = outside.flat_map(|part| &part.pins).map(|pin| core.net(*pin)).collect();
        queue.retain(|net| *net != NONE && !core.solver.is_ground(*net));
        for net in &queue {
            depth[*net as usize] = 0;
        }
        while let Some(net) = queue.pop_front() {
            for next in core.neighbours(net) {
                if depth[next as usize] == u32::MAX {
                    depth[next as usize] = depth[net as usize] + 1;
                    queue.push_back(next);
                }
            }
        }
        core.depths = depth;
        core.lacking = vec![None; core.nets.len()];
    }
}

impl Core {
    /// Nets on the other side of the parts that carry power at this one.
    fn neighbours(&self, net: u32) -> Vec<u32> {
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
    fn look_at_supplies(&mut self) {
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
            let severity = if parts.iter().any(never_ran) { Severity::Warning } else { Severity::Info };
            let name = self.net_name(net).to_owned();
            if self.known(severity, Kind::Power, &[&name]) {
                continue;
            }
            let names: Vec<String> = parts.iter().map(|part| self.part_info[*part as usize].reference.clone()).collect();
            let mut story = Story::new(format!("{name} does not give {} the supply they need", names.join(", ")))
                .volts(&name, self.net_volts(net));
            for (part, label) in parts.iter().zip(&names) {
                let rails = self.part_info[*part as usize].rails.iter().filter(|rail| self.net(rail.supply) == net);
                for rail in rails {
                    story = story.shows(format!("{label} needs"), format!("{:.2} V to {:.2} V", rail.min, rail.max));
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
        let causes: Vec<Option<usize>> = (0..self.findings.len()).map(|index| self.cause_of(index)).collect();
        for (finding, cause) in self.findings.iter_mut().zip(causes) {
            finding.cause = cause;
        }
    }
    fn net_named(&self, name: &str) -> Option<u32> {
        self.nets.iter().position(|net| net.name == name).map(|net| net as u32)
    }
    fn cause_of(&self, index: usize) -> Option<usize> {
        let effect = &self.findings[index];
        if effect.kind == Kind::Library {
            return None;
        }
        let nets = |finding: &Finding| -> Vec<u32> { finding.nets.iter().filter_map(|name| self.net_named(name)).collect() };
        // how far out a bad supply is, then how bad, then which came first
        let rank = |index: usize, net: u32| {
            let finding = &self.findings[index];
            (self.depths.get(net as usize).copied().unwrap_or(u32::MAX), std::cmp::Reverse(finding.severity), index)
        };
        let bad = self.findings.iter().enumerate().filter(|(other, f)| *other != index && f.kind == Kind::Power);
        let bad = bad.flat_map(|(other, finding)| nets(finding).into_iter().map(move |net| (other, net)));
        if effect.kind == Kind::Power {
            let own = nets(effect);
            let reaches = |net: u32| own.contains(&net) || own.iter().any(|own| self.neighbours(*own).contains(&net));
            let worst = own.iter().map(|net| rank(index, *net)).min()?;
            let causes = bad.filter(|(other, net)| rank(*other, *net) < worst && reaches(*net));
            return causes.min_by_key(|(other, net)| rank(*other, *net)).map(|(other, _)| other);
        }
        let parts = self.part_info.iter().filter(|part| effect.parts.contains(&part.reference));
        let supplies: Vec<u32> = parts.flat_map(|part| &part.rails).map(|rail| self.net(rail.supply)).collect();
        bad.filter(|(_, net)| supplies.contains(net)).min_by_key(|(other, net)| rank(*other, *net)).map(|(other, _)| other)
    }
}

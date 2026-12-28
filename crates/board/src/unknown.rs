//! Parts that the library does not have. What such a part would do is not known, so a supply that it may make, or a pin that it may
//! hold, is no mistake of the board: findings about those follow from the gap in the library.
use crate::solver::NONE;
use crate::spec::Gives;
use crate::state::Core;
use crate::{Finding, Kind, PartId};

/// A net with less than this gives a part nothing to work with.
const ALIVE_VOLTS: f64 = 0.5;

/// A part without a model, and the nets that it may drive.
#[derive(Debug)]
pub(crate) struct Unknown {
    pub part: PartId,
    pub gives: Vec<(Gives, u32)>,
}

impl Core {
    /// The unknown part that would give each net its voltage, directly or through other parts, for nets that are dead now. Outputs
    /// of supplies come first, then pins that nobody knows anything about. A signal supplies nothing.
    fn could_supply(&self) -> Vec<Option<usize>> {
        let mut by = vec![None; self.nets.len()];
        let mut alive: Vec<bool> = self.solver.volts[..self.nets.len()].iter().map(|volts| volts.abs() > ALIVE_VOLTS).collect();
        // what is at the output of an unknown supply now comes from leaks
        for (gives, net) in self.unknown.iter().flat_map(|unknown| &unknown.gives) {
            if *gives == Gives::Power && *net != NONE {
                alive[*net as usize] = false;
            }
        }
        let mut waiting: Vec<(Gives, usize)> =
            [Gives::Power, Gives::Perhaps].iter().flat_map(|gives| (0..self.unknown.len()).map(|at| (*gives, at))).collect();
        loop {
            let runs = |(_, at): &(Gives, usize)| {
                let part = &self.part_info[self.unknown[*at].part.0 as usize];
                part.pins.iter().map(|pin| self.net(*pin)).any(|net| net != NONE && alive[net as usize])
            };
            let Some(place) = waiting.iter().position(runs) else { return by };
            let (gives, index) = waiting.remove(place);
            let nets = self.unknown[index].gives.iter().filter(|(how, _)| *how == gives).map(|(_, net)| *net);
            let mut reached: Vec<u32> = nets.collect();
            while let Some(net) = reached.pop() {
                if net == NONE || self.solver.is_ground(net) || std::mem::replace(&mut alive[net as usize], true) {
                    continue;
                }
                by[net as usize] = Some(index);
                reached.extend(self.neighbours(net));
            }
        }
    }

    /// For each finding the one that says which part is not in the library, if that explains it.
    pub(crate) fn blamed_on_unknown(&self) -> Vec<Option<usize>> {
        if self.unknown.is_empty() {
            return vec![None; self.findings.len()];
        }
        let supplied_by = self.could_supply();
        let note_of = |unknown: usize| {
            let name = &self.part_info[self.unknown[unknown].part.0 as usize].reference;
            self.findings.iter().position(|finding| finding.kind == Kind::Library && finding.parts == [name.as_str()])
        };
        let explain = |(index, finding): (usize, &Finding)| {
            let pins = self.found_at.get(index).cloned().unwrap_or_default();
            let nets = self.supplies_in(finding, pins.clone());
            let by_supply = nets.iter().find_map(|net| supplied_by[*net as usize]);
            if finding.kind == Kind::Limits {
                // currents that leak into a supply lift it only until somebody takes them, and what this part takes is not known
                let taker = || nets.iter().filter(|net| !self.solver.is_stiff(**net)).find_map(|net| self.unknown_taker_on(*net));
                return by_supply.or_else(taker).and_then(note_of);
            }
            if !matches!(finding.kind, Kind::Power | Kind::Level | Kind::Silent | Kind::Program) {
                return None;
            }
            // whoever is most likely to hold the pin
            let holds = pins.iter().flat_map(|net| {
                let gives = move |(_, given): &&(Gives, u32)| given == net;
                let all = self.unknown.iter().enumerate();
                all.filter_map(move |(at, unknown)| Some((unknown.gives.iter().filter(gives).map(|(how, _)| *how).min()?, at)))
            });
            let at_pin = holds.min().map(|(_, at)| at);
            at_pin.or(by_supply).and_then(note_of)
        };
        self.findings.iter().enumerate().map(explain).collect()
    }
    fn unknown_taker_on(&self, net: u32) -> Option<usize> {
        let taker = self.takers.iter().find(|taker| taker.net == net && !taker.certain)?;
        self.unknown.iter().position(|unknown| unknown.part.0 == taker.part)
    }
    /// For a supply that is missing, without another reason: the unknown part with an output on it. It may be one of several in a row, of
    /// which none is known, but the first of them has its supply.
    pub(crate) fn maker_of(&self, index: usize) -> Option<usize> {
        let finding = &self.findings[index];
        if finding.kind != Kind::Power || finding.severity > crate::Severity::Warning {
            return None;
        }
        let nets = finding.nets.iter().filter_map(|name| self.net_named(name));
        let maker = nets.filter(|net| self.is_dead(*net)).find_map(|net| self.maker_on(net, &mut Vec::new()))?;
        let maker = &self.part_info[maker as usize].reference;
        self.findings.iter().position(|finding| finding.kind == Kind::Library && finding.parts == [maker.as_str()])
    }
    fn is_dead(&self, net: u32) -> bool {
        self.net_volts(net).is_none_or(|volts| volts.abs() < ALIVE_VOLTS)
    }
    /// An unknown part that gives something on a net, and that runs or may run because of another one.
    fn maker_on(&self, net: u32, asked: &mut Vec<u32>) -> Option<u32> {
        if asked.contains(&net) {
            return None;
        }
        asked.push(net);
        let mut makers = self.unknown.iter().filter(|unknown| unknown.gives.iter().any(|(_, given)| *given == net));
        let maker = makers.find(|unknown| {
            let pins = self.part_info[unknown.part.0 as usize].pins.iter().map(|pin| self.net(*pin));
            let nets: Vec<u32> = pins.filter(|own| *own != NONE && *own != net && !self.solver.is_ground(*own)).collect();
            nets.iter().any(|own| !self.is_dead(*own)) || nets.iter().any(|own| self.maker_on(*own, asked).is_some())
        });
        maker.map(|unknown| unknown.part.0)
    }
    /// Nets of the single pins among the things that a report is about, as in "U2 pin 13 (SCLK)".
    pub(crate) fn nets_at_pins(&self, refs: &[&str]) -> Vec<u32> {
        let labels = refs.iter().filter_map(|text| text.split_once(" pin "));
        let pin = |(part, rest): (&str, &str)| {
            let number = rest.split(' ').next()?;
            let pins = &self.part_info.iter().find(|info| info.reference == part)?.pins;
            let pin = pins.iter().find(|pin| self.pin_info[pin.0 as usize].number == number)?;
            Some(self.net(*pin)).filter(|net| *net != NONE)
        };
        labels.filter_map(pin).collect()
    }
    /// The nets a finding is about, or else those that supply its parts.
    fn supplies_in(&self, finding: &Finding, mut nets: Vec<u32>) -> Vec<u32> {
        nets.extend(finding.nets.iter().filter_map(|name| self.net_named(name)));
        if nets.is_empty() {
            for part in self.part_info.iter().filter(|part| finding.parts.contains(&part.reference)) {
                let rails = part.rails.iter().map(|rail| rail.supply);
                // a processor watches its supplies itself
                let supplies = part.pins.iter().copied().filter(|pin| self.pin_info[pin.0 as usize].name.starts_with('V'));
                let pins: Vec<_> = if part.rails.is_empty() { supplies.collect() } else { rails.collect() };
                nets.extend(pins.into_iter().map(|pin| self.net(pin)).filter(|net| *net != NONE));
            }
        }
        nets
    }
}

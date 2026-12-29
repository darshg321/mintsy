//! Parts that need a supply and do not say so themselves: those that the library does not have, and processors, which watch their
//! supplies in their own way. And whether there is anything at all that could feed a net.
use crate::solver::NONE;
use crate::spec::PartSpec;
use crate::state::Core;
use crate::{Kind, PinId};

/// Plug-ins that supply a board.
const SOURCES: [&str; 4] = ["Battery", "LiPo", "UsbHost", "Supply"];

/// One of them on one net.
#[derive(Debug)]
pub(crate) struct Taker {
    pub net: u32,
    pub part: u32,
    /// The library knows that it is a supply pin, not only the symbol.
    pub certain: bool,
    /// The net has had a voltage since the board is on.
    pub fed: bool,
}

/// What stands between a net and its next source.
#[derive(Debug, Default)]
pub(crate) struct Roads {
    /// Plugs that are pulled out and would feed it.
    pub plugs: Vec<String>,
    /// It ends at a connector, or at a part that nobody knows: something may come from there.
    pub open: bool,
}

impl Core {
    pub(crate) fn note_takers(&mut self, part: u32, spec: &PartSpec, pins: &[PinId]) {
        let pads = spec.pins.iter().zip(pins).filter(|(pad, _)| spec.takes.contains(&pad.number));
        let nets: Vec<u32> = pads.map(|(_, pin)| self.net(*pin)).filter(|net| *net != NONE).collect();
        for net in nets {
            if !self.takers.iter().any(|taker| (taker.net, taker.part) == (net, part)) {
                self.takers.push(Taker { net, part, certain: spec.model != "Unmodelled", fed: false });
            }
        }
    }

    /// Whether a net that only such parts are on is meant to have a supply at all. The symbols of many chips call the pin of a
    /// regulator inside an input too, and there is only a capacitor on it.
    pub(crate) fn is_supply_for(&self, net: u32, takers: &[Taker]) -> bool {
        let named = !self.net_name(net).starts_with("Net-(");
        let is_connector = |pin: &u32| self.info(PinId(*pin)).model == "Connector";
        let comes_from_outside = || self.solver.net_pins.of(net).iter().any(is_connector) || !self.roads_to(net).plugs.is_empty();
        takers.iter().any(|taker| taker.certain) || named && (takers.len() > 1 || !takers.is_empty() && comes_from_outside())
    }

    /// Goes through everything that passes on power, away from a net without any.
    pub(crate) fn roads_to(&self, net: u32) -> Roads {
        let mut roads = Roads::default();
        let mut found = vec![net];
        let mut at = 0;
        while let Some(net) = found.get(at).copied() {
            at += 1;
            roads.open |= self.unknown.iter().flat_map(|unknown| &unknown.gives).any(|(_, given)| *given == net);
            for pin in self.solver.net_pins.of(net) {
                roads.open |= self.info(PinId(*pin)).model == "Connector";
            }
            for next in self.neighbours(net) {
                if !found.contains(&next) {
                    found.push(next);
                }
            }
        }
        // a battery or supply that is not plugged in is a branch that is open
        for edge in self.solver.edges.iter().filter(|edge| edge.siemens == 0.0) {
            let info = &self.part_info[edge.part.0 as usize];
            if SOURCES.contains(&info.model.as_str()) && [edge.a, edge.b].iter().any(|net| found.contains(net)) {
                roads.plugs.push(info.reference.clone());
            }
        }
        roads.plugs.sort_unstable();
        roads.plugs.dedup();
        roads
    }

    /// For a net that an unknown part would feed: the nets that this part itself is fed from.
    pub(crate) fn behind_unknown(&self, net: u32) -> Vec<u32> {
        let gives = |given: &(crate::Gives, u32)| given.1 == net && given.0 != crate::Gives::Signal;
        let is_feeder = |part: u32| self.unknown.iter().any(|unknown| unknown.part.0 == part && unknown.gives.iter().any(gives));
        let taken = self.takers.iter().filter(|taker| taker.net != net && is_feeder(taker.part));
        taken.map(|taker| taker.net).collect()
    }

    /// A part that the library does not have on both of these signals. One without a supply pin, like a rotary encoder, is no chip.
    pub(crate) fn has_unknown_chip_on(&self, signals: [u32; 2]) -> bool {
        let is_on = |part: u32, signal: u32| {
            signal != NONE && self.part_info[part as usize].pins.iter().any(|pin| self.signal(*pin) == signal)
        };
        let chips = self.takers.iter().filter(|taker| !taker.certain).map(|taker| taker.part);
        chips.into_iter().any(|part| signals.iter().all(|signal| is_on(part, *signal)))
    }

    pub(crate) fn is_supply_trouble(&self, net: u32) -> bool {
        let name = self.net_name(net);
        let is_bad = |own: &crate::Finding| own.is_open() && own.kind == Kind::Power && !crate::needs::is_about(own);
        self.findings.iter().any(|finding| is_bad(finding) && finding.nets.iter().any(|other| other == name))
    }
}

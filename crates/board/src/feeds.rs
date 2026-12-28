//! Outputs that pass on what their chip gets.
//!
//! A high output does not make current: what flows out of it flows into the supply pin of its chip. So no chip can keep its own
//! dead supply up, and the current of an LED at an output is part of the current of the rail. There are two cases:
//!
//! - The supply is held by something strong (it is stiff). Then the pin is a source at the level that this supply gives it, a
//!   wire between chips stays as cheap as ever, and the supply is told about the current afterwards, if there is any.
//! - Nothing strong holds the supply: it is dead, or fed through many ohms. Then pin and supply are solved together.
use crate::solver::{Drive, EXACT_AMPS, Lists, NONE, RAIL_SHARE, STIFF, Solver};
use crate::state::Core;
use crate::{PartId, PinId};

/// An output and the supply that it is fed from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Feed {
    pub pin: u32,
    pub supply: u32,
    pub net: u32,
    pub part: PartId,
    /// Conductance while the pin is high, otherwise zero.
    pub siemens: f64,
    /// Its high level as a share of the supply voltage: less than one for an output that drops something, for an analog one, and
    /// for one that stands for the average of a fast PWM.
    pub share: f64,
    /// The voltage that its owner asked for.
    asked: f64,
    /// What it is for its supply: a conductance to a voltage, given as the current at zero volts. Both are zero while no current
    /// flows, for the pin then follows its supply wherever that goes.
    told: (f64, f64),
}

/// Less current than this is rounding.
const NO_AMPS: f64 = 1e-12;

impl Solver {
    /// What `pin` drives high comes from the net `supply`. Takes effect with `list_feeds`.
    pub fn feed(&mut self, pin: u32, supply: u32, net: u32, part: PartId) {
        if self.feed_of.len() <= pin as usize {
            self.feed_of.resize(pin as usize + 1, NONE);
        }
        if self.feed_of[pin as usize] == NONE {
            self.feed_of[pin as usize] = self.feeds.len() as u32;
            self.feeds.push(Feed { pin, supply, net, part, siemens: 0.0, share: 1.0, asked: 0.0, told: (0.0, 0.0) });
        }
    }
    pub fn is_fed(&self, pin: usize) -> bool {
        self.feed_of.get(pin).is_some_and(|feed| *feed != NONE)
    }
    /// After the last `feed`: who is fed from which net.
    pub fn list_feeds(&mut self) {
        let nets = self.volts.len();
        self.feeds_on = Lists::new(nets, self.feeds.iter().enumerate().map(|(at, feed)| (feed.net, at as u32)));
        self.feeds_from = Lists::new(nets, self.feeds.iter().enumerate().map(|(at, feed)| (feed.supply, at as u32)));
        self.drawn.resize(nets, (0.0, 0.0));
        self.draws.resize(nets, false);
        self.gives.resize(nets, false);
        self.feeds_pins.resize(nets, false);
        for feed in &self.feeds {
            self.feeds_pins[feed.supply as usize] = true;
            self.signal_only[feed.supply as usize] = false;
        }
        self.find_plain();
    }
    /// A wire with an output on it whose supply is weak is part of a circuit, and so is every supply of outputs.
    pub(crate) fn find_plain(&mut self) {
        for feed in &self.feeds {
            self.plain[feed.net as usize] = self.is_bare(feed.net);
        }
        for feed in &self.feeds {
            self.plain[feed.net as usize] &= self.stiff[feed.supply as usize];
            self.plain[feed.supply as usize] = false;
        }
    }

    /// Works out what a fed pin does when its owner asks for `drive`. False if it does that already.
    pub(crate) fn ask(&mut self, index: usize, drive: &mut Drive) -> bool {
        let feed = &mut self.feeds[index];
        let (pin, supply) = (feed.pin as usize, feed.supply as usize);
        let old = &self.drives[pin];
        let rest = |drive: &Drive| (drive.siemens, drive.load, drive.amps);
        if feed.asked == drive.volts && rest(old) == rest(drive) {
            return false;
        }
        feed.asked = drive.volts;
        let high = drive.volts > 0.0 && drive.siemens < STIFF;
        let siemens = if high { drive.siemens * self.bends[pin] } else { 0.0 };
        let was = std::mem::replace(&mut feed.siemens, siemens);
        if high {
            self.gives[feed.net as usize] = true;
            let volts = if self.stiff[supply] { self.published[supply] } else { self.volts[supply] };
            feed.share = if volts > drive.volts { drive.volts / volts } else { 1.0 };
            drive.volts = if volts.is_nan() { 0.0 } else { feed.share * volts };
            if feed.supply == feed.net {
                drive.siemens = 0.0; // tied to its own supply: nothing can flow
                feed.siemens = 0.0;
            }
        }
        if was != siemens && !self.stiff[supply] {
            self.touch(supply as u32); // solved together with the pin until now, or from now on
        }
        true
    }
    /// What the owner of a pin asked it to do, whatever its supply makes of it.
    pub fn asked(&self, pin: usize) -> Drive {
        let volts = self.feeds.get(self.feed_of[pin] as usize).map(|feed| feed.asked);
        Drive { volts: volts.unwrap_or(self.drives[pin].volts), ..self.drives[pin] }
    }
    /// The pin is high and solved together with its supply.
    pub(crate) fn passes_on(&self, pin: usize) -> bool {
        self.feeds.get(self.feed_of[pin] as usize).is_some_and(|feed| feed.siemens > 0.0 && !self.stiff[feed.supply as usize])
    }
    /// Current from the supply into the net of the pin.
    pub fn feed_amps(&self, index: usize) -> f64 {
        let feed = &self.feeds[index];
        let amps = feed.siemens * (self.drives[feed.pin as usize].volts - self.volts[feed.net as usize]);
        if amps.is_nan() { 0.0 } else { amps }
    }

    /// The voltage of a wire, or what drives it, has changed: strong supplies hear about the current that they give now.
    pub(crate) fn tell(&mut self, net: u32) {
        let mut draws = false;
        for index in self.feeds_on.range(net) {
            let index = self.feeds_on.at(index) as usize;
            let supply = self.feeds[index].supply;
            if !self.stiff[supply as usize] {
                continue;
            }
            let flows = self.feed_amps(index).abs() > NO_AMPS;
            draws |= flows;
            let feed = &mut self.feeds[index];
            let now = if flows { (feed.siemens * feed.share, feed.siemens * self.volts[net as usize]) } else { (0.0, 0.0) };
            let old = std::mem::replace(&mut feed.told, now);
            if now != old {
                let (siemens, amps) = (now.0 - old.0, now.1 - old.1);
                let drawn = &mut self.drawn[supply as usize];
                *drawn = (drawn.0 + siemens, drawn.1 + amps);
                let volts = self.volts[supply as usize];
                self.ask_for(supply, if volts.is_nan() { 0.0 } else { amps - siemens * volts });
            }
        }
        self.draws[net as usize] = draws;
    }
    /// More current into a stiff net. It is solved again when enough has come together.
    pub(crate) fn ask_for(&mut self, net: u32, amps: f64) {
        let pending = self.pending[net as usize] + amps;
        self.pending[net as usize] = pending;
        let limit = if self.exact { EXACT_AMPS } else { self.tolerance * RAIL_SHARE / self.source_ohms[net as usize] };
        if pending.abs() > limit {
            self.touch(net);
        } else {
            self.leftover |= !self.exact && pending.abs() > EXACT_AMPS;
        }
    }

    /// The voltage of a net has moved from `old` to `new`: pins that it feeds follow, and weak supplies behind outputs on it.
    pub(crate) fn publish_feeds(&mut self, net: u32, old: f64, new: f64) {
        let stiff = self.stiff[net as usize];
        for index in self.feeds_from.range(net) {
            let Feed { pin, net: wire, siemens, share, .. } = self.feeds[self.feeds_from.at(index) as usize];
            if siemens == 0.0 {
                continue;
            }
            self.drives[pin as usize].volts = if new.is_nan() { 0.0 } else { share * new };
            if stiff {
                self.touch(wire);
            } else if self.stiff[wire as usize] {
                // a floating supply gives nothing, like one at which no current flows
                let still = self.volts[wire as usize];
                let level = |volts: f64| if volts.is_nan() { still } else { share * volts };
                let more = siemens * (level(new) - level(old));
                if !more.is_nan() {
                    self.ask_for(wire, more);
                }
            }
        }
        if stiff && self.gives[net as usize] {
            for index in self.feeds_on.range(net) {
                let feed = self.feeds[self.feeds_on.at(index) as usize];
                if feed.siemens > 0.0 && !self.stiff[feed.supply as usize] {
                    self.touch(feed.supply);
                }
            }
        }
    }
    /// A supply became strong or weak, so its pins are now solved in the other way.
    pub(crate) fn change_sides(&mut self, supply: u32) {
        self.drawn[supply as usize] = (0.0, 0.0);
        for index in self.feeds_from.range(supply) {
            let feed = &mut self.feeds[self.feeds_from.at(index) as usize];
            feed.told = (0.0, 0.0);
            let net = feed.net;
            self.touch(net);
        }
    }

    /// Outputs join their wires with their weak supplies: adds those to the nets that are solved together.
    pub(crate) fn join_fed(&mut self, net: u32) {
        for (list, wires) in [(self.feeds_from.range(net), true), (self.feeds_on.range(net), false)] {
            for index in list {
                let feed = &self.feeds[if wires { self.feeds_from.at(index) } else { self.feeds_on.at(index) } as usize];
                let other = if wires { feed.net } else { feed.supply } as usize;
                if feed.siemens > 0.0 && other as u32 != self.ground && !self.stiff[other] && self.slot[other] == NONE {
                    self.slot[other] = self.block.len() as u32;
                    self.block.push(other as u32);
                }
            }
        }
    }
    /// The part that outputs have in the equation of a net, in row `row` of the matrix: conductance and current at zero volts.
    /// The third value is true if a net with a known voltage is at the other end.
    pub(crate) fn fed_terms(&mut self, net: u32, row: usize) -> (f64, f64, bool) {
        let size = self.block.len();
        let (mut total, mut current, mut anchored) = (0.0, 0.0, false);
        if self.stiff[net as usize] {
            (total, current) = self.drawn[net as usize];
        } else {
            for index in self.feeds_from.range(net) {
                let Feed { net: wire, siemens, share, .. } = self.feeds[self.feeds_from.at(index) as usize];
                let (column, volts) = (self.slot[wire as usize], self.volts[wire as usize]);
                if siemens == 0.0 || column == NONE && volts.is_nan() {
                    continue;
                }
                total += siemens * share;
                if column == NONE {
                    anchored = true;
                    current += siemens * volts;
                } else {
                    self.matrix[row * size + column as usize] -= siemens;
                }
            }
        }
        for index in self.feeds_on.range(net) {
            let Feed { supply, siemens, share, .. } = self.feeds[self.feeds_on.at(index) as usize];
            let (column, volts) = (self.slot[supply as usize], self.volts[supply as usize]);
            if siemens == 0.0 || self.stiff[supply as usize] || column == NONE && volts.is_nan() {
                continue;
            }
            total += siemens;
            if column == NONE {
                anchored = true;
                current += siemens * share * volts;
            } else {
                self.matrix[row * size + column as usize] -= siemens * share;
            }
        }
        (total, current, anchored)
    }
}

impl Core {
    pub fn feed(&mut self, pin: PinId, supply: PinId) {
        let (net, rail) = (self.net(pin), self.net(supply));
        if net != NONE && rail != NONE {
            self.solver.feed(pin.0, rail, net, self.pins[pin.0 as usize].part);
        }
    }
    /// A chip with a single supply net gets everything from there, unless it said otherwise in `start`.
    pub fn feed_from_rails(&mut self) {
        for index in 0..self.part_info.len() {
            let info = &self.part_info[index];
            let Some(supply) = info.rails.first().map(|rail| rail.supply) else { continue };
            let is_rail = |pin: PinId| info.rails.iter().any(|rail| [rail.supply, rail.ground].contains(&pin));
            let outputs: Vec<PinId> = info.pins.iter().copied().filter(|pin| !is_rail(*pin)).collect();
            let single = info.rails.iter().all(|rail| self.net(rail.supply) == self.net(supply));
            if single && !outputs.iter().any(|pin| self.solver.is_fed(pin.0 as usize)) {
                for pin in outputs {
                    self.feed(pin, supply);
                }
            }
        }
    }
}

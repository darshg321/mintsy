//! Electrical abuse: outputs fighting, shorts and voltages that would destroy a chip. Runs on the settled
//! board and only for nets that `Fabric::raise_levels` marked as suspect.
use crate::solver::NONE;
use crate::state::Core;
use crate::{Fabric, Kind, Ns, PartId, PinId, Severity, Story};

/// Outputs may disagree this long without harm. Firmware that configures a pin as an output before it makes it open
/// drain drives the line for a microsecond or so on every healthy board.
const FIGHT_NS: Ns = 20_000;
/// Owner of the timers after which a voltage that came through a resistor is looked at again; the token is the net.
pub(crate) const STRAY_TIMERS: PartId = PartId(u32::MAX - 6);
/// What only a resistor feeds has to stay beyond a rating for so long. A supply that has not started yet, for example, gets a little through
/// the pull-ups of others, and its capacitors would need longer than it takes to start to rise by that.
const STRAY_NS: Ns = 20_000_000;
/// What an output of a logic chip bears for long: 20 to 25 mA are the usual absolute maximum rating (74HC: 25 mA, STM32F405 and
/// `ATmega328P`: 25 and 40 mA).
const SURVIVED_AMPS: f64 = 0.02;
/// Ground pins sit at 0 V, give or take a diode drop.
const GROUND_LIMITS: (f64, f64) = (-0.3, 0.3);

impl Fabric {
    pub(crate) fn check_suspects(&mut self) {
        let mut suspects = std::mem::take(&mut self.core.suspects);
        self.core.hand.asking = true;
        for net in &suspects {
            self.core.check_window(*net);
            for index in self.core.solver.net_pins.range(*net) {
                let pin = PinId(self.core.solver.net_pins.at(index));
                if self.core.solver.drives[pin.0 as usize].siemens > 0.0 {
                    let amps = self.core.solver.pin_amps(pin.0 as usize);
                    if amps.abs() <= self.amps_limit(pin) && !self.core.solver.is_bent(pin.0 as usize) {
                        continue;
                    }
                    if self.core.solver.drives[pin.0 as usize].siemens >= 1.0 {
                        self.core.overcurrent(pin, amps); // a shorted supply
                    } else if !self.core.fights.contains(net) {
                        self.core.fights.push(*net);
                        self.core.schedule(self.core.now + FIGHT_NS, PartId(NONE), *net);
                    }
                }
            }
        }
        // each part once, in order
        self.check_parts_on(&suspects);
        self.core.hand.asking = false;
        suspects.clear();
        if self.core.suspects.is_empty() {
            self.core.suspects = suspects; // keep the storage
        }
    }
    /// Two outputs fought on this net a moment ago. Report it if they still do.
    pub(crate) fn judge_fight(&mut self, net: u32) {
        self.core.fights.retain(|n| *n != net);
        self.core.hand.asking = true;
        for index in self.core.solver.net_pins.range(net) {
            let pin = PinId(self.core.solver.net_pins.at(index));
            let amps = self.core.solver.pin_amps(pin.0 as usize);
            let fights = amps.abs() > self.amps_limit(pin) || self.core.solver.is_bent(pin.0 as usize);
            if self.core.solver.drives[pin.0 as usize].siemens > 0.0 && fights {
                self.core.overcurrent(pin, amps);
            }
        }
        self.core.hand.asking = false;
    }
    fn check_parts_on(&mut self, nets: &[u32]) {
        let mut parts: Vec<u32> = nets.iter().flat_map(|n| self.core.electrical_on.of(*n)).copied().collect();
        parts.sort_unstable();
        parts.dedup();
        for part in parts {
            self.call(part as usize, |part, ctx| part.check(ctx));
        }
    }
}

impl Core {
    pub fn suspect(&mut self, net: u32) {
        if net != NONE && !self.suspects.contains(&net) {
            self.suspects.push(net);
        }
    }
    /// Work out the voltage window of every net from the ratings of its pins.
    pub fn set_windows(&mut self) {
        for net in 0..self.nets.len() as u32 {
            self.set_window(net);
        }
    }
    fn set_window(&mut self, net: u32) {
        let pins = self.solver.net_pins.of(net).iter().filter_map(|pin| self.survives(PinId(*pin)));
        let window = pins.fold((f64::NEG_INFINITY, f64::INFINITY), |(low, high), (min, max)| (low.max(min), high.min(max)));
        self.nets[net as usize].window = window;
    }
    /// Ratings may follow a supply, so they can change at any time.
    pub fn limit_volts(&mut self, pin: PinId, min: f64, max: f64) {
        let old = self.pin_info[pin.0 as usize].survives.replace((min, max));
        let net = self.net(pin);
        // before the board is wired up there are no windows yet
        if old != Some((min, max)) && net != NONE && !self.solver.volts.is_empty() {
            self.set_window(net);
            self.suspect(net);
        }
    }

    /// Declared ratings, or what is typical for a chip with these supplies.
    fn survives(&self, pin: PinId) -> Option<(f64, f64)> {
        let info = &self.pin_info[pin.0 as usize];
        if info.survives.is_some() {
            return info.survives;
        }
        let part = self.info(pin);
        if part.rails.iter().any(|r| r.ground == pin) {
            return Some(GROUND_LIMITS);
        }
        // recommended maximum plus ten percent: 3.6 V parts are usually rated for 4.0 V
        if let Some(rail) = part.rails.iter().find(|r| r.supply == pin) {
            return Some((-0.3, rail.max * 1.1));
        }
        let highest = part.rails.iter().map(|r| r.max).reduce(f64::max)?;
        Some((-0.5, highest + 0.5))
    }

    fn check_window(&mut self, net: u32) {
        let (low, high) = self.nets[net as usize].window;
        // what a capacitor still has when its supply is gone runs off through the protection of the pins and does them no harm
        let Some(volts) = self.aims.get(&net).copied().or_else(|| self.net_volts(net)).filter(|v| *v < low || *v > high) else {
            return;
        };
        let strong = self.solver.is_pushed_beyond(net, low, high);
        if !strong && !self.has_lasted(net) {
            return;
        }
        for index in self.solver.net_pins.range(net) {
            let pin = PinId(self.solver.net_pins.at(index));
            let is_beyond = |(min, max): &(f64, f64)| volts < *min || volts > *max;
            let Some((min, max)) = self.survives(pin).filter(is_beyond) else { continue };
            if self.net(pin) != net {
                continue; // of a plug-in that is pulled out
            }
            let (name, label, net_name) = (self.reference(pin).to_string(), self.label(pin), self.net_name(net).to_string());
            // through a resistor the protection diode of the pin copes, though nobody should count on that
            let severity = if strong { Severity::Error } else { Severity::Warning };
            self.report(severity, Kind::Limits, &[&name, &net_name], || {
                Story::new(format!("{net_name} is outside of what {label} survives"))
                    .volts(&net_name, Some(volts))
                    .shows("rated for", format!("{min:.1} V to {max:.1} V"))
            });
        }
    }

    /// Whether the voltage of a net has been out of range for a while, or again and again. Otherwise it is looked at later.
    fn has_lasted(&mut self, net: u32) -> bool {
        if let Some((_, again)) = self.strays.iter().find(|(stray, _)| *stray == net) {
            return *again;
        }
        self.strays.push((net, false));
        self.schedule(self.now + STRAY_NS, STRAY_TIMERS, net);
        false
    }
    /// It was out of range a while ago. If it still is, or whenever it is once more, that is a fault.
    pub(crate) fn judge_stray(&mut self, net: u32) {
        if let Some((_, again)) = self.strays.iter_mut().find(|(stray, _)| *stray == net) {
            *again = true;
        }
        self.hand.asking = true;
        self.check_window(net);
        self.hand.asking = false;
    }

    /// More current through a driver than it can take.
    fn overcurrent(&mut self, pin: PinId, amps: f64) {
        let net = self.net(pin);
        let drive = self.solver.drives[pin.0 as usize];
        let volts = self.net_volts(net);
        let (name, label, net_name) = (self.reference(pin).to_string(), self.label(pin), self.net_name(net).to_string());
        if drive.siemens >= 1.0 {
            let cause = self.where_current_goes(net, pin);
            self.report(Severity::Error, Kind::Power, &[&name, &net_name], || {
                Story::new(format!("{net_name} is overloaded: far more current flows than {label} can supply{cause}"))
                    .volts(&net_name, volts)
                    .amps(&label, amps)
            });
            return;
        }
        let fight = |story: Story| story.volts(&net_name, volts).amps(&label, amps);
        match self.rival(net, pin, amps) {
            Some(other) if self.solver.drives[other.0 as usize].siemens < 1.0 => {
                let (first, second) = if other.0 < pin.0 { (other, pin) } else { (pin, other) };
                let names = [first, second].map(|p| self.reference(p).to_string());
                let labels = [first, second].map(|p| self.label(p));
                let place = self.net_name(self.net(first)).to_string(); // the same from both ends
                let high = [first, second].map(|p| self.solver.drives[p.0 as usize].volts).into_iter().fold(0.0, f64::max);
                let is_level = volts.is_some_and(|volts| volts < 0.3 * high || volts > 0.7 * high);
                // some programs hold a shared wire high with their weakest output while they listen, and the sender wins
                let (severity, effect) = if is_level && amps.abs() <= SURVIVED_AMPS {
                    (Severity::Warning, "; the stronger one wins")
                } else {
                    (Severity::Error, "")
                };
                self.report(severity, Kind::Conflict, &[&names[0], &names[1], &place], || {
                    let sentence = format!("{} and {} drive {net_name} in opposite directions{effect}", labels[0], labels[1]);
                    fight(Story::new(sentence))
                });
            }
            _ if self.solver.is_stiff(net) => {
                self.report(Severity::Error, Kind::Conflict, &[&name, &net_name], || {
                    fight(Story::new(format!("{label} drives {net_name}, but a supply or ground holds it")))
                });
            }
            _ => {
                let cause = self.where_current_goes(net, pin);
                self.report(Severity::Error, Kind::Limits, &[&name, &net_name, "current"], || {
                    fight(Story::new(format!("{label} has to deliver more current than a logic output can{cause}")))
                });
            }
        }
    }

    /// The other driver on the wire that takes most of the current, perhaps beyond a jumper or a small resistor.
    fn rival(&self, net: u32, pin: PinId, amps: f64) -> Option<PinId> {
        let (near, wire) = (self.solver.net_pins.of(net), self.paths.signal_pins.of(self.paths.signal_of(net)));
        let far = wire.iter().filter(|p| !near.contains(p));
        let pins = near.iter().chain(far).copied().filter(|p| *p != pin.0);
        let opposing = pins.map(|p| (p, -self.solver.pin_amps(p as usize) * amps.signum()));
        opposing.filter(|(_, a)| *a > amps.abs() * 0.3).max_by(|a, b| a.1.total_cmp(&b.1)).map(|(p, _)| PinId(p))
    }

    /// ", through R99 into GND": the biggest consumer on a net, for people hunting a short.
    pub fn where_current_goes(&self, net: u32, source: PinId) -> String {
        let mut worst = (0.0_f64, String::new());
        for index in self.solver.net_edges.range(net) {
            let index = self.solver.net_edges.at(index) as usize;
            let edge = &self.solver.edges[index];
            if edge.part == self.pins[source.0 as usize].part {
                continue;
            }
            let (out, far) =
                if edge.a == net { (self.solver.edge_amps(index), edge.b) } else { (-self.solver.edge_amps(index), edge.a) };
            if out > worst.0 {
                let part = &self.part_info[edge.part.0 as usize].reference;
                worst = (out, format!(", through {part} into {}", self.net_name(far)));
            }
        }
        for feed in self.solver.feeds_from.of(net) {
            let out = self.solver.feed_amps(*feed as usize);
            if out > worst.0 {
                worst = (out, format!(", through {}", self.label(PinId(self.solver.feeds[*feed as usize].pin))));
            }
        }
        for pin in self.solver.net_pins.of(net).iter().filter(|p| **p != source.0) {
            let taken = -self.solver.pin_amps(*pin as usize);
            if taken > worst.0 {
                worst = (taken, format!(", through {}", self.label(PinId(*pin))));
            }
        }
        worst.1
    }
}

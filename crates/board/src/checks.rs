//! Electrical abuse: outputs fighting, shorts and voltages that would destroy a chip. Runs on the settled
//! board and only for nets that `Fabric::raise_levels` marked as suspect.
use crate::solver::NONE;
use crate::state::{Core, show_amps, show_volts};
use crate::{Fabric, Ns, PartId, PinId, Severity};

/// Outputs may disagree this long without harm. Firmware that configures a pin as an output before it makes it open
/// drain drives the line for a microsecond or so on every healthy board.
const FIGHT_NS: Ns = 20_000;
/// Ground pins sit at 0 V, give or take a diode drop.
const GROUND_LIMITS: (f64, f64) = (-0.3, 0.3);

impl Fabric {
    pub(crate) fn check_suspects(&mut self) {
        let mut suspects = std::mem::take(&mut self.core.suspects);
        for net in &suspects {
            self.core.check_window(*net);
            for index in self.core.solver.net_pins.range(*net) {
                let pin = PinId(self.core.solver.net_pins.at(index));
                if self.core.solver.drives[pin.0 as usize].siemens > 0.0 {
                    let amps = self.core.solver.pin_amps(pin.0 as usize);
                    if amps.abs() <= self.amps_limit(pin) {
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
        suspects.clear();
        if self.core.suspects.is_empty() {
            self.core.suspects = suspects; // keep the storage
        }
    }
    /// Two outputs fought on this net a moment ago. Report it if they still do.
    pub(crate) fn judge_fight(&mut self, net: u32) {
        self.core.fights.retain(|n| *n != net);
        for index in self.core.solver.net_pins.range(net) {
            let pin = PinId(self.core.solver.net_pins.at(index));
            let amps = self.core.solver.pin_amps(pin.0 as usize);
            if self.core.solver.drives[pin.0 as usize].siemens > 0.0 && amps.abs() > self.amps_limit(pin) {
                self.core.overcurrent(pin, amps);
            }
        }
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
        if Some(self.pins[pin.0 as usize].part) == self.mcu {
            // STM32F405 datasheet table 11: VDD 4.0 V, 5 V tolerant pins VDD + 4 V but in practice 5.5 V, BOOT0 9 V
            return Some(match info.name.as_str() {
                name if name.starts_with("VSS") => GROUND_LIMITS,
                name if name.starts_with("VDD") || name == "VBAT" => (-0.3, 4.0),
                name if name.starts_with("VCAP") => return None,
                "BOOT0" => (-0.3, 9.0),
                _ => (-0.3, 5.5),
            });
        }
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
        let Some(volts) = self.net_volts(net).filter(|v| *v < low || *v > high) else { return };
        // through a big resistor the input's protection diode copes
        let strong = self.solver.is_stiff(net)
            || self.solver.net_pins.of(net).iter().any(|p| {
                let drive = &self.solver.drives[*p as usize];
                drive.siemens > 1e-3 && (drive.volts < low || drive.volts > high)
            });
        for index in self.solver.net_pins.range(net) {
            let pin = PinId(self.solver.net_pins.at(index));
            let Some((min, max)) = self.survives(pin).filter(|(min, max)| volts < *min || volts > *max) else { continue };
            let (name, label, net_name) = (self.reference(pin).to_string(), self.label(pin), self.net_name(net).to_string());
            let refs = [name.as_str(), net_name.as_str()];
            if !strong {
                self.report(Severity::Warning, "over-voltage-weak", &refs, || {
                    format!(
                        "{net_name} would sit at {volts:.2} V but {label} is rated for {min:.1} to {max:.1} V. A resistor \
                         limits the current, so its protection diode clamps it; do not rely on that"
                    )
                });
                continue;
            }
            self.report(Severity::Error, "over-voltage", &refs, || {
                if volts < min {
                    format!("{net_name} is at {volts:.2} V, below ground: {label} is rated for {min:.1} V at worst and {name} would be destroyed")
                } else {
                    format!("{net_name} is at {volts:.2} V but {label} is rated for {max:.1} V: {name} would be destroyed")
                }
            });
        }
    }

    /// More current through a driver than it can take.
    fn overcurrent(&mut self, pin: PinId, amps: f64) {
        let net = self.net(pin);
        let drive = self.solver.drives[pin.0 as usize];
        let supply = drive.siemens >= 1.0;
        let volts = show_volts(self.net_volts(net));
        let (name, label, net_name) = (self.reference(pin).to_string(), self.label(pin), self.net_name(net).to_string());
        let current = show_amps(amps);
        if supply {
            let cause = self.where_current_goes(net, pin);
            self.report(Severity::Error, "supply-short", &[&name, &net_name], || {
                format!("{label} feeds {current} into a short: {net_name} is dragged from {:.2} V to {volts}{cause}", drive.volts)
            });
            return;
        }
        let rival = self.rival(net, pin, amps);
        let word = |high: bool| if high { "high" } else { "low" };
        let high = amps > 0.0;
        match rival {
            Some(other) if self.solver.drives[other.0 as usize].siemens < 1.0 => {
                let (first, second) = if other.0 < pin.0 { (other, pin) } else { (pin, other) };
                let high = high == (first == pin);
                let names = [first, second].map(|p| self.reference(p).to_string());
                let labels = [first, second].map(|p| self.label(p));
                self.report(Severity::Error, "output-conflict", &[&names[0], &names[1], &net_name], || {
                    format!(
                        "{} drives {net_name} {} while {} drives it {}: the line sits at {volts} and {current} flows \
                         from one output into the other. The signal is unreadable and both chips can be damaged",
                        labels[0],
                        word(high),
                        labels[1],
                        word(!high)
                    )
                });
            }
            _ if self.solver.is_stiff(net) => {
                self.report(Severity::Error, "output-conflict", &[&name, &net_name], || {
                    format!(
                        "{label} tries to drive {net_name} {} but a supply or ground holds it at {volts}: {current} flows \
                         through the output, which can destroy it",
                        word(high)
                    )
                });
            }
            _ => {
                let cause = self.where_current_goes(net, pin);
                self.report(Severity::Error, "output-overload", &[&name, &net_name], || {
                    format!("{label} has to deliver {current} on {net_name}, more than a logic output can{cause}")
                });
            }
        }
    }

    /// The other driver on the net that takes most of the current.
    fn rival(&self, net: u32, pin: PinId, amps: f64) -> Option<PinId> {
        let pins = self.solver.net_pins.of(net).iter().copied().filter(|p| *p != pin.0);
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
        for pin in self.solver.net_pins.of(net).iter().filter(|p| **p != source.0) {
            let taken = -self.solver.pin_amps(*pin as usize);
            if taken > worst.0 {
                worst = (taken, format!(", through {}", self.label(PinId(*pin))));
            }
        }
        worst.1
    }
}

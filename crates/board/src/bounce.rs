//! Ground bounce: many outputs of one chip that switch at the same moment lift the chip's own ground, and its outputs that should rest low
//! make a pulse that nobody sent. Only chips whose ground is weak enough for that are counted at all.
use crate::finding::Story;
use crate::solver::NONE;
use crate::{Fabric, Kind, Level, Ns, PinId, Severity};

pub(crate) struct WeakGround {
    part: u32,
    /// Volts for each output that switches.
    each: f64,
    at: Ns,
    count: u32,
    pub(crate) told: bool,
}

/// How long the ground stays up: about an edge.
const LASTS: Ns = 2;

impl Fabric {
    /// Asks once which chips have a weak ground.
    pub(crate) fn open_grounds(&mut self) {
        let weak = self.core.wires.bounces();
        let part = |pin: PinId| self.core.pins[pin.0 as usize].part.0;
        let weak = weak.into_iter().map(|(pin, each)| WeakGround { part: part(pin), each, at: 0, count: 0, told: false });
        self.core.wires.grounds = Some(weak.collect());
    }
    /// An edge has gone out on this net.
    pub(crate) fn count_bounce(&mut self, net: u32) {
        let Some(mover) = self.core.solver.mover_of(net) else { return };
        let (part, now) = (self.core.pins[mover.pin as usize].part, self.core.at);
        let grounds = self.core.wires.grounds.iter_mut().flatten();
        let Some(ground) = grounds.into_iter().find(|ground| ground.part == part.0) else { return };
        (ground.at, ground.count) = (now, if ground.at == now { ground.count + 1 } else { 1 });
        let (before, volts) = (ground.each * f64::from(ground.count - 1), ground.each * f64::from(ground.count));
        if volts < 0.5 {
            return;
        }
        for at in 0..self.core.part_info[part.0 as usize].pins.len() {
            let pin = self.core.part_info[part.0 as usize].pins[at];
            let drive = self.core.solver.drives[pin.0 as usize];
            let signal = self.core.signal(pin);
            if drive.siemens <= 0.0 || drive.volts > 0.1 || signal == NONE || self.core.net(pin) == net {
                continue;
            }
            for listener in self.core.paths.signal_pins.range(signal) {
                let listener = PinId(self.core.paths.signal_pins.at(listener));
                let limit = self.core.input(listener).rises_at;
                if listener == pin || !(before..volts).contains(&limit) || self.core.level(listener) != Level::Low {
                    continue;
                }
                let grounds = self.core.wires.grounds.iter_mut().flatten();
                let ground = grounds.into_iter().find(|ground| ground.part == part.0);
                if ground.is_some_and(|ground| !std::mem::replace(&mut ground.told, true)) {
                    self.tell_of_bounce(pin, listener, volts);
                }
                self.hear_all(listener, [(0, true), (LASTS, false)].into_iter());
            }
        }
    }
    fn tell_of_bounce(&mut self, pin: PinId, listener: PinId, volts: f64) {
        let (from, at) = (self.core.label(pin), self.core.label(listener));
        let net = self.core.net_name(self.core.net(pin)).to_owned();
        let part = self.core.reference(pin).to_owned();
        self.core.report(Severity::Error, Kind::Signal, &[&at, &net, &part], || {
            Story::new(format!(
                "so many outputs of {part} switch at once that its ground jumps, and {at} sees a pulse from {from}"
            ))
            .volts("ground of the chip", Some(volts))
        });
    }
}

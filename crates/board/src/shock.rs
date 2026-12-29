//! What comes to the board from outside through the air and through a finger: a field that its wires pick up, and a discharge into a
//! contact. Both go the same ways as the board's own edges.
use crate::copper::{Reply, Source};
use crate::finding::Story;
use crate::solver::NONE;
use crate::{Fabric, Kind, Level, NetId, Ns, PinId, Severity};

/// The generator of IEC 61000-4-2: 330 Ω, and a current that rises within 0.8 ns.
const GENERATOR_OHMS: f64 = 330.0;
const GENERATOR_RISE: f64 = 0.8e-9;
const FALLS_AFTER: f64 = 5e-9;
/// Volts that a protection diode lets through at tens of amperes. Data sheets give 10 to 20 V (USBLC6-2: 17 V at 5 A of 8/20 µs).
const CLAMPED: f64 = 15.0;
/// What a pin of a chip survives by itself: 2 kV of the human body model, which almost all data sheets promise. The current of a contact
/// discharge is about five times that of the body model at the same voltage.
const PIN_KILOVOLTS: f64 = 2.0 / 5.0;

/// Goes with the pin and the net of a finding of this file.
const DISCHARGE: &str = "discharge";

/// A field around the board: megahertz-steady, like that of a phone or a transmitter nearby.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Air {
    pub hertz: f64,
    pub volts_per_metre: f64,
}

/// What a discharge did at one pin.
#[derive(Debug, Clone, PartialEq)]
pub struct Struck {
    pub pin: PinId,
    /// Highest voltage there.
    pub volts: f64,
    /// The input saw this many changes that nobody sent.
    pub changes: usize,
    /// It is more than such a pin survives.
    pub breaks: bool,
}

impl Fabric {
    /// The field that the board is in from now on, or none.
    pub fn surround(&mut self, air: Option<Air>) {
        self.core.wires.air = air;
        self.core.wires.picked_up.clear();
    }
    pub fn surroundings(&self) -> Option<Air> {
        self.core.wires.air
    }
    /// Volts at the peak that a wire picks up from the field around the board.
    pub fn picked_up(&mut self, net: NetId) -> f64 {
        let Some(air) = self.core.wires.air else { return 0.0 };
        if let Some((_, volts)) = self.core.wires.picked_up.iter().find(|(known, _)| *known == net) {
            return *volts;
        }
        let held = self.core.holds_of(net.0);
        let pin = held.iter().min_by(|a, b| a.1.total_cmp(&b.1)).map(|(pin, _)| *pin);
        let pin = pin.or_else(|| self.core.solver.net_pins.of(net.0).first().map(|pin| PinId(*pin)));
        let volts = pin.and_then(|pin| self.core.wires.picks_up(pin, air)).unwrap_or(0.0);
        self.core.wires.picked_up.push((net, volts));
        volts
    }

    /// A discharge of so many kilovolts into the wire at this pin, as a charged finger or the test generator of IEC 61000-4-2 makes it.
    pub fn strike(&mut self, pin: PinId, kilovolts: f64) -> Result<Vec<Struck>, String> {
        let net = self.core.net(pin);
        if net == NONE {
            return Err(format!("{} is not connected to anything", self.core.label(pin)));
        }
        let signal = self.core.signal(pin);
        // supplies and the ground have so much copper and so many capacitors that a pulse of 100 ns does little to them
        if signal == NONE {
            return Ok(Vec::new());
        }
        let protected = self.core.solver.net_pins.of(net).iter().any(|pin| self.core.info(PinId(*pin)).model == "DiodeArray");
        let sign = kilovolts.signum();
        let kilovolts = kilovolts.abs();
        let volts = if protected { CLAMPED.min(kilovolts * 1e3) } else { kilovolts * 1e3 };
        let held = self.core.holds_beside(signal);
        let source = Source { pin, ohms: GENERATOR_OHMS, rise: Some(GENERATOR_RISE), held: &held, loose: &[] };
        let reply = self.core.wires.ask(&source).unwrap_or_default();
        let mut struck = Vec::new();
        for id in self.core.paths.signal_pins.of(signal).to_vec() {
            let at = PinId(id);
            // the contact itself and the protection are not in danger
            if self.core.info(at).external || self.core.info(at).model == "DiodeArray" {
                continue;
            }
            let breaks = !protected && kilovolts > PIN_KILOVOLTS;
            struck.push(Struck { pin: at, volts, changes: 0, breaks });
            if breaks {
                let (label, net) = (self.core.label(at), self.core.net_name(self.core.net(at)).to_owned());
                self.core.report(Severity::Error, Kind::Limits, &[&label, &net, DISCHARGE], || {
                    Story::new(format!("a discharge at {net} gets to {label} without anything that limits it"))
                        .shows("discharge", format!("{kilovolts:.0} kV"))
                        .shows("survives about", format!("{PIN_KILOVOLTS:.1} kV of a contact discharge"))
                });
            }
        }
        self.pulse_neighbours(&reply, sign * volts, &mut struck);
        self.settle();
        Ok(struck)
    }
    fn pulse_neighbours(&mut self, reply: &Reply, swing: f64, struck: &mut Vec<Struck>) {
        for arrival in &reply.neighbours {
            let pin = arrival.pin;
            if !self.core.paths.signal_pins.of(self.core.signal(pin)).contains(&pin.0) {
                continue;
            }
            let rest = self.core.volts(pin).unwrap_or(0.0);
            // the current has fallen to about half a few nanoseconds after its peak (figure 2 of the standard)
            let falls = (FALLS_AFTER / reply.step) as usize;
            let before = |index: usize| index.checked_sub(falls).map_or(0.0, |index| f64::from(arrival.volts[index]));
            let pulse: Vec<f64> =
                arrival.volts.iter().enumerate().map(|(n, volts)| swing * (f64::from(*volts) - before(n) / 2.0)).collect();
            let highest = pulse.iter().fold(0.0_f64, |most, volts| most.max(volts.abs()));
            let course = pulse.iter().map(|volts| rest + volts);
            let mut changes: Vec<(Ns, bool)> =
                self.core.input(pin).changes(reply.step, course).iter().map(|(at, high)| ((at * 1e9) as Ns, *high)).collect();
            // it comes back sooner or later: the charge flows off
            if changes.len() % 2 == 1 {
                changes.push(((arrival.volts.len() as f64 * reply.step * 1e9) as Ns, rest > self.core.input(pin).rises_at));
            }
            if changes.is_empty() || self.core.level(pin) == Level::Floating {
                continue;
            }
            struck.push(Struck { pin, volts: rest + highest, changes: changes.len(), breaks: false });
            let (label, net) = (self.core.label(pin), self.core.net_name(self.core.net(pin)).to_owned());
            self.core.report(Severity::Warning, Kind::Signal, &[&label, &net, DISCHARGE], || {
                Story::new(format!("a discharge beside {net} looks like a signal to {label}"))
                    .shows(label.clone(), format!("{} changes, up to {highest:.1} V", changes.len()))
            });
            self.hear_all(pin, changes.into_iter());
        }
    }
}

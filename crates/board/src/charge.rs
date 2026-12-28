//! Capacitors on signal wires. One from a wire to ground or to a supply keeps the voltage it has: a reset pin rises slowly through its
//! pull-up, a button that bounces is not heard, and a pin that lets go of its wire leaves it as it was for a while. Capacitors between
//! supplies, and the shape of fast edges, are not the business of this file.
//!
//! The solver knows voltages at rest and no time. So the capacitor stands in the circuit as a voltage behind a resistor, and this
//! voltage is moved along. From the current at two voltages follows what everything else on the wire looks like from here, a voltage
//! behind a resistance, and with that the way to it is an exponential. Something that is not linear, like a diode, is measured again
//! at every step. A wire at rest costs nothing.
//!
//! A driver of a hundred ohms or less counts as strong: the wire follows it at once, as if there was no capacitor. The current that
//! flows for microseconds then is left out.
use crate::spec::BoardSpec;
use crate::state::Core;
use crate::{Branch, Ctx, Ns, Part, PartId, PinId};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Smaller ones only round the edges of a signal.
pub const CHARGES_FROM: f64 = 1e-9;

/// Between the wire and the voltage that stands for the charge. High, so that measuring disturbs nobody.
const SERIES: f64 = 1e3;
const STRONG_OHMS: f64 = 100.0;
/// Shorter than this is at once.
const AT_ONCE: f64 = 2e-6;
/// More than this is nothing at all. Together with the capacitor it also says how long a charge is still known that nothing holds.
const NOTHING_OHMS: f64 = 10e6;
/// Volts that the capacitor is moved by to measure.
const PROBE: f64 = 5e-3;
/// Close enough to the end.
const NEAR: f64 = 1e-3;
/// A step goes this far, or this share of the way that is left.
const STEP: f64 = 0.1;
const SHARE: f64 = 0.3;

const MOVE: u32 = 0;

/// The rest of the circuit, seen from the capacitor.
#[derive(Debug, Clone, Copy)]
struct Source {
    volts: f64,
    ohms: f64,
}

#[derive(Debug, Clone, Copy)]
enum State {
    /// Nothing has ever charged it, or so long ago that nobody knows: the wire floats.
    Unknown,
    /// The voltage was moved a little, from this one and with this current: what flows now?
    Measuring { emf: f64, amps: f64 },
    /// At rest or on its way since that time, with this current if nothing else has changed.
    Known { source: Source, since: Ns, amps: f64 },
}

pub(crate) struct Charge {
    farads: f64,
    wire: PinId,
    rail: PinId,
    branch: Option<Branch>,
    /// On the plates.
    volts: f64,
    /// What stands in the circuit for it.
    emf: f64,
    state: State,
}

impl Charge {
    /// The part that acts for all capacitors of a wire, for every wire that has some.
    pub fn all(core: &Core, spec: &BoardSpec, is_supply: &[bool]) -> Vec<(PartId, Self)> {
        let supply = |net: u32| is_supply.get(net as usize).copied();
        let mut wires: BTreeMap<u32, (PartId, Self)> = BTreeMap::new();
        for (index, part) in spec.parts.iter().enumerate().filter(|(_, part)| part.model == "Capacitor") {
            let [a, b] = core.part_info[index].pins[..] else { continue };
            let (wire, rail) = match (supply(core.net(a)), supply(core.net(b))) {
                (Some(false), Some(true)) => (a, b),
                (Some(true), Some(false)) => (b, a),
                _ => continue,
            };
            let farads = part.param_f64("farads", 0.0);
            let new = Self { farads: 0.0, wire, rail, branch: None, volts: 0.0, emf: 0.0, state: State::Unknown };
            wires.entry(core.net(wire)).or_insert((PartId(index as u32), new)).1.farads += farads;
        }
        for (a, b, _) in &core.crystals {
            wires.remove(a);
            wires.remove(b);
        }
        wires.into_values().filter(|(_, charge)| charge.farads >= CHARGES_FROM).collect()
    }

    fn put(&mut self, ctx: &mut Ctx, emf: f64) {
        self.emf = emf;
        if let Some(branch) = self.branch {
            ctx.close_branch(branch, SERIES, emf);
        }
    }
    /// The wire has the voltage of the plates, and the current flows that this source gives then.
    fn stand(&mut self, ctx: &mut Ctx, source: Source, at: Ns) {
        let amps = (source.volts - self.volts) / source.ohms;
        self.state = State::Known { source, since: at, amps };
        self.put(ctx, self.volts - amps * SERIES);
    }
    /// The wire is where it wants to go.
    fn rest(&mut self, ctx: &mut Ctx, volts: f64, ohms: f64, at: Ns) {
        self.volts = volts;
        ctx.cancel(MOVE);
        self.stand(ctx, Source { volts, ohms }, at);
    }

    /// The source is another one, and the last current was not measured with the voltage that the capacitor has now.
    fn look_again(&mut self, ctx: &mut Ctx, amps: f64, at: Ns) {
        if (self.volts - self.emf).abs() < 1e-6 {
            self.measure(ctx, amps);
        } else {
            // the current that flows then brings us back here
            self.state = State::Known { source: Source { volts: self.volts, ohms: NOTHING_OHMS }, since: at, amps: 0.0 };
            self.put(ctx, self.volts);
        }
    }
    fn measure(&mut self, ctx: &mut Ctx, amps: f64) {
        self.state = State::Measuring { emf: self.emf, amps };
        let step = if amps < 0.0 { -PROBE } else { PROBE };
        self.put(ctx, self.emf + step);
    }

    /// Goes on from here, now that the source is known.
    fn go(&mut self, ctx: &mut Ctx, source: Source, at: Ns) {
        let left = source.volts - self.volts;
        if source.ohms >= NOTHING_OHMS {
            // nothing but insulation: it stays, until it is anybody's guess
            self.rest(ctx, self.volts, NOTHING_OHMS, at);
            self.wake(ctx, at, self.farads * NOTHING_OHMS);
            return;
        }
        let time = source.ohms * self.farads;
        if left.abs() < NEAR || source.ohms < STRONG_OHMS || time < AT_ONCE {
            self.rest(ctx, source.volts, source.ohms.max(1.0), at);
            return;
        }
        let share = (STEP / left.abs()).min(SHARE);
        self.stand(ctx, source, at);
        self.wake(ctx, at, -(1.0 - share).ln() * time);
    }
    /// Counted from when something happened, which may be before the time that all others have reached.
    fn wake(&self, ctx: &mut Ctx, at: Ns, seconds: f64) {
        ctx.cancel(MOVE);
        let due = at.saturating_add((seconds * 1e9).max(1.0) as Ns);
        ctx.core.schedule(due.max(ctx.core.now), ctx.part, MOVE);
    }

    fn look(&mut self, ctx: &mut Ctx) {
        let Some(branch) = self.branch else { return };
        let (at, amps) = (ctx.at(), ctx.branch_amps(branch));
        let across = |ctx: &Ctx, from: PinId, to: PinId| Some(ctx.volts(from)? - ctx.volts(to).unwrap_or(0.0));
        // a supply or a strong output needs no measuring, and would not move for it
        if let (true, Some(volts)) = (ctx.core.solver.is_stiff(ctx.core.net(self.wire)), across(ctx, self.wire, self.rail)) {
            let rests = matches!(self.state, State::Known { amps, .. } if amps == 0.0);
            if !rests || (volts - self.volts).abs() > 1e-6 {
                self.rest(ctx, volts, 1.0, at);
            }
            return;
        }
        match self.state {
            State::Unknown => {
                if ctx.volts(self.wire).is_some() {
                    // first with the charge it has, which moves the wire and brings us back here
                    self.state = State::Known { source: Source { volts: self.volts, ohms: NOTHING_OHMS }, since: at, amps: 0.0 };
                    self.put(ctx, self.volts);
                }
            }
            State::Measuring { emf, amps: before } => {
                let total = (self.emf - emf) / (before - amps);
                let ohms = if total.is_finite() && total > 0.0 { (total - SERIES).max(1.0) } else { NOTHING_OHMS };
                let volts = if ohms >= NOTHING_OHMS { self.volts } else { self.emf + amps * total };
                self.go(ctx, Source { volts, ohms }, at);
            }
            State::Known { source, since, amps: expected } => {
                // what it wants has moved by this much against what was thought
                let change = (amps - expected) * (SERIES + source.ohms.min(NOTHING_OHMS));
                if at > since && expected != 0.0 {
                    self.advance(source, at - since);
                    if change.abs() > NEAR {
                        self.look_again(ctx, amps, at);
                    } else {
                        self.go(ctx, source, at);
                    }
                } else if change.abs() > NEAR {
                    self.look_again(ctx, amps, at);
                }
            }
        }
    }
    fn advance(&mut self, source: Source, time: Ns) {
        let left = source.volts - self.volts;
        self.volts = source.volts - left * (-(time as f64) / 1e9 / (source.ohms * self.farads)).exp();
    }
}

impl Part for Charge {
    fn start(&mut self, ctx: &mut Ctx) {
        self.branch = Some(ctx.branch(self.wire, self.rail));
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.look(ctx);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        match (self.state, self.branch) {
            (State::Known { source, .. }, Some(branch)) if source.ohms >= NOTHING_OHMS => {
                self.state = State::Unknown;
                ctx.open_branch(branch);
            }
            _ => self.look(ctx),
        }
    }
    fn describe(&self) -> Value {
        json!({ "volts": (self.volts * 1e3).round() / 1e3 })
    }
}

//! Capacitors on signal wires. One from a wire to ground or to a supply keeps the voltage it has: a reset pin rises slowly through its
//! pull-up, a button that bounces is not heard, and a pin that lets go of its wire leaves it as it was for a while. Capacitors between
//! supplies, and the shape of fast edges, are not the business of this file.
//!
//! The solver knows voltages at rest and no time. So the capacitor stands in the circuit as a voltage behind a resistor, and this
//! voltage is moved along. From the current at two voltages follows what everything else on the wire looks like from here, a voltage
//! behind a resistance, and with that the way to it is an exponential. Something that is not linear, like a diode, is measured again
//! at every step. A wire at rest costs nothing.
//!
//! There is one rule, the one of physics: the voltage of a capacitor never jumps. From the first current on it stands in the circuit, with
//! or without power, whoever hangs on its wire and whatever they do. If it were taken out at times, a wire would jump, and an enable pin
//! on it could switch the very thing off and on that decides about this.
//!
//! A charge does not feed a board either: the capacitors of a supply are a thousand times larger, and what a signal gives is lost in them. The
//! solver sees to that (`solve_equations`). A supply without a source is at 0 V at once, since its own capacitors are not simulated, and
//! the charge runs off into it through whatever joins them.
//!
//! A driver of a hundred ohms or less counts as strong: the wire follows it at once, as if there was no capacitor. The current that
//! flows for microseconds then is left out. What counts is who drives the wire when everything has settled: on the way there regulators
//! try voltages that never were, and none of it may stay on the plates.
use crate::spec::BoardSpec;
use crate::state::Core;
use crate::{Branch, Ctx, Ns, Part, PartId, PinId};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Smaller ones only round the edges of a signal.
pub const CHARGES_FROM: f64 = 1e-9;

/// Between the wire and the voltage that stands for the charge. Low, because when something moves at the other end of a resistor the wire
/// follows by this share until the voltage is corrected. Not as low as that of an output.
const SERIES: f64 = 100.0;
const STRONG_OHMS: f64 = 100.0;
/// Shorter than this is at once.
const AT_ONCE: f64 = 2e-6;
/// More than this is nothing but insulation. The charge runs off through that too, in minutes.
const NOTHING_OHMS: f64 = 100e6;
/// From this size on, what a regulator feeds is a supply: no business of this file.
const SUPPLY_FARADS: f64 = 1e-6;
/// Volts that the capacitor is moved by to measure. Less than `NEAR`, or two on neighbouring wires would answer each other for ever.
const PROBE: f64 = 0.5e-3;
/// Close enough to the end, and as good as no change.
const NEAR: f64 = 1e-3;
/// A step goes this far, or this share of the way that is left.
const STEP: f64 = 0.1;
const SHARE: f64 = 0.3;
/// Below ground the protection diodes of the pins conduct.
const DIODE: f64 = 0.5;
/// Measurements within one instant. Two are usual; where the rest of the circuit bends just here, each could ask for the next one for ever.
const MEASUREMENTS: u32 = 10;
/// The wire goes on for this time with what was measured last then, or for a share of the time that it needs.
const LEFT_ALONE: f64 = 100e-6;

const MOVE: u32 = 0;
/// For `settle_down`: everybody has reacted by now, does that still hold which was taken on at once?
pub(crate) const CONFIRM: u32 = 1;

/// The rest of the circuit, seen from the capacitor.
#[derive(Debug, Clone, Copy)]
struct Source {
    volts: f64,
    ohms: f64,
}

#[derive(Debug, Clone, Copy)]
enum State {
    /// Nothing has ever been on this wire that could charge it: it floats, and that is worth a finding.
    Empty,
    /// The voltage was moved a little, from this one and with this current: what flows now?
    Measuring { emf: f64, amps: f64 },
    /// A supply is on the wire.
    Retired,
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
    /// What it was when this instant began. All that happens within it starts from there.
    began: (Ns, f64),
    /// What stands in the circuit for it.
    emf: f64,
    state: State,
    /// Measurements at this time.
    measured: (Ns, u32),
    /// The voltage that it took on at once and that is looked at again.
    doubted: Option<f64>,
}

impl Charge {
    /// The part that acts for all capacitors of a wire, for every wire that has some. `is_supply` includes ground.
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
            let new = Self {
                farads: 0.0,
                wire,
                rail,
                branch: None,
                volts: 0.0,
                began: (0, 0.0),
                emf: 0.0,
                state: State::Empty,
                measured: (0, 0),
                doubted: None,
            };
            wires.entry(core.net(wire)).or_insert((PartId(index as u32), new)).1.farads += farads;
        }
        for (a, b, _) in &core.crystals {
            wires.remove(a);
            wires.remove(b);
        }
        wires.into_values().filter(|(_, charge)| charge.farads >= CHARGES_FROM).collect()
    }
    /// Those that it has to hear about.
    pub fn nets(&self, core: &Core) -> [u32; 2] {
        [core.net(self.wire), core.net(self.rail)]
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
        let aim = if source.ohms < NOTHING_OHMS { source.volts + ctx.volts(self.rail).unwrap_or(0.0) } else { f64::NAN };
        ctx.core.aims.insert(ctx.core.net(self.wire), aim);
    }
    /// The wire is where it wants to go.
    fn rest(&mut self, ctx: &mut Ctx, volts: f64, ohms: f64, at: Ns) {
        self.volts = volts;
        ctx.cancel(MOVE);
        self.stand(ctx, Source { volts, ohms }, at);
    }

    /// The source is not this one any more: what is it?
    fn measure(&mut self, ctx: &mut Ctx, source: Source, amps: f64, at: Ns) {
        if self.measured.0 != at {
            self.measured = (at, 0);
        }
        self.measured.1 += 1;
        if self.measured.1 > MEASUREMENTS {
            self.state = State::Known { source, since: at, amps };
            self.wake(ctx, at, (source.ohms * self.farads * SHARE).max(LEFT_ALONE));
            return;
        }
        self.state = State::Measuring { emf: self.emf, amps };
        let step = if amps < 0.0 { -PROBE } else { PROBE };
        self.put(ctx, self.emf + step);
    }

    /// Goes on from here, now that the source is known.
    fn go(&mut self, ctx: &mut Ctx, source: Source, at: Ns) {
        self.volts = self.began.1;
        // a supply at the other side that fell has taken the wire along
        let low = -DIODE - ctx.volts(self.rail).unwrap_or(0.0);
        if self.volts < low && source.volts > self.volts {
            self.volts = low;
        }
        let left = source.volts - self.volts;
        let time = source.ohms * self.farads;
        if left.abs() < NEAR || source.ohms < STRONG_OHMS || time < AT_ONCE {
            let was = self.doubted.take().unwrap_or(self.volts);
            if (source.volts - was).abs() > NEAR {
                ctx.core.hasty.push(ctx.part.0);
            }
            self.rest(ctx, source.volts, source.ohms.max(1.0), at);
            return;
        }
        self.doubted = None;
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

    /// Regulators that look for their place try voltages that never were. So it begins again with what it had and sees who drives the
    /// wire now.
    fn confirm(&mut self, ctx: &mut Ctx) {
        if self.began.0 != ctx.at()
            || ctx.core.solver.is_stiff(ctx.core.net(self.wire))
            || !matches!(self.state, State::Known { .. })
        {
            return;
        }
        self.doubted = Some(self.volts);
        self.volts = self.began.1;
        self.state = State::Known { source: Source { volts: self.volts, ohms: NOTHING_OHMS }, since: self.began.0, amps: 0.0 };
        self.put(ctx, self.volts);
    }

    fn look(&mut self, ctx: &mut Ctx) {
        let Some(branch) = self.branch else { return };
        let (at, amps) = (ctx.at(), ctx.branch_amps(branch));
        let net = ctx.core.net(self.wire);
        if matches!(self.state, State::Retired) {
            return;
        }
        if self.began.0 != at {
            if let State::Known { source, since, amps } = self.state
                && amps != 0.0
                && at > since
            {
                let left = source.volts - self.volts;
                self.volts = source.volts - left * (-((at - since) as f64) / 1e9 / (source.ohms * self.farads)).exp();
            }
            self.began = (at, self.volts);
        }
        // a supply or a strong output needs no measuring, and would not move for it
        if let (true, Some(volts)) = (ctx.core.solver.is_stiff(net), ctx.volts(self.wire)) {
            let volts = volts - ctx.volts(self.rail).unwrap_or(0.0);
            let rests = matches!(self.state, State::Known { amps, .. } if amps == 0.0);
            if rests && (volts - self.volts).abs() <= 1e-6 {
                return;
            }
            if self.farads >= SUPPLY_FARADS && ctx.core.solver.is_supplied(net) {
                self.state = State::Retired;
                ctx.cancel(MOVE);
                ctx.open_branch(branch);
                ctx.core.aims.remove(&net);
                return;
            }
            self.rest(ctx, volts, 1.0, at);
            return;
        }
        match self.state {
            State::Retired => {}
            State::Empty => {
                if ctx.volts(self.wire).is_some() {
                    // with the charge it has, which moves the wire and brings us back here
                    self.rest(ctx, self.volts, NOTHING_OHMS, at);
                }
            }
            State::Measuring { emf, amps: before } => {
                let total = (self.emf - emf) / (before - amps);
                let source = if before == amps {
                    Source { volts: self.began.1, ohms: NOTHING_OHMS }
                } else if total > SERIES {
                    Source { volts: self.emf + amps * total, ohms: (total - SERIES).max(1.0) }
                } else {
                    // no resistor does that: a current that stays the same for the next volt
                    Source { volts: self.began.1 + amps.signum(), ohms: 1.0 / amps.abs().max(1.0 / NOTHING_OHMS) }
                };
                self.go(ctx, source, at);
            }
            State::Known { source, since, amps: expected } => {
                // what it wants has moved by this much against what was thought
                let change = (amps - expected) * (SERIES + source.ohms);
                if change.abs() > NEAR {
                    self.measure(ctx, source, amps, at);
                } else if at > since && expected != 0.0 {
                    self.go(ctx, source, at);
                }
            }
        }
    }
}

impl Part for Charge {
    fn start(&mut self, ctx: &mut Ctx) {
        self.branch = Some(ctx.charge_branch(self.wire, self.rail));
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.look(ctx);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == CONFIRM {
            self.confirm(ctx);
        } else {
            self.look(ctx);
        }
    }
    fn describe(&self) -> Value {
        json!({ "volts": (self.volts * 1e3).round() / 1e3 })
    }
}

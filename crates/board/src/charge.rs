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
//!
//! A charge never feeds a board. When the supply behind a pull-up goes away, or a chip on the wire loses its power, what is in the
//! capacitor runs off through it, and the capacitor stands out of the circuit until it is charged anew.
use crate::spec::BoardSpec;
use crate::state::Core;
use crate::{Branch, Ctx, Ns, Part, PartId, PinId};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Smaller ones only round the edges of a signal.
pub const CHARGES_FROM: f64 = 1e-9;

/// Between the wire and the voltage that stands for the charge. Low, because when something moves at the other end of a resistor the wire
/// follows by this share until the voltage is corrected, and other electrical parts may look in between. Not as low as that of an output.
const SERIES: f64 = 100.0;
const STRONG_OHMS: f64 = 100.0;
/// Shorter than this is at once.
const AT_ONCE: f64 = 2e-6;
/// More than this is nothing at all.
const NOTHING_OHMS: f64 = 100e6;
/// What such a source feeds is a supply, if there is a capacitor for one: no business of this file.
const SUPPLY_OHMS: f64 = 1.0;
const SUPPLY_FARADS: f64 = 1e-6;
const SUPPLY_VOLTS: f64 = 0.1;
/// Volts that the capacitor is moved by to measure. Less than `NEAR`, or two on neighbouring wires would answer each other for ever.
const PROBE: f64 = 0.5e-3;
/// Close enough to the end, and as good as no change.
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
    /// Nothing has charged it since there was power: the wire floats.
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
    /// What stands in the circuit for it.
    emf: f64,
    state: State,
    /// Supplies at the other end of resistors on this wire and of the chips there, and its own if that is not ground.
    pub supplies: Vec<u32>,
    /// Parts on this wire that want power.
    pub chips: Vec<u32>,
}

impl Charge {
    /// The part that acts for all capacitors of a wire, for every wire that has some.
    pub fn all(
        core: &Core,
        spec: &BoardSpec,
        is_supply: &[bool],
        ground: Option<u32>,
        has_model: impl Fn(u32) -> bool,
    ) -> Vec<(PartId, Self)> {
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
                emf: 0.0,
                state: State::Empty,
                supplies: vec![],
                chips: vec![],
            };
            wires.entry(core.net(wire)).or_insert((PartId(index as u32), new)).1.farads += farads;
        }
        for (a, b, _) in &core.crystals {
            wires.remove(a);
            wires.remove(b);
        }
        let mut charges: Vec<(PartId, Self)> = wires.into_values().filter(|(_, charge)| charge.farads >= CHARGES_FROM).collect();
        for (_, charge) in &mut charges {
            // everything that resistors join to this wire, up to the supplies
            let mut wires = vec![core.net(charge.wire)];
            charge.supplies.push(core.net(charge.rail));
            let mut at = 0;
            while let Some(wire) = wires.get(at).copied() {
                at += 1;
                for edge in core.solver.edges.iter().filter(|edge| !edge.switched && (edge.a == wire || edge.b == wire)) {
                    let far = if edge.a == wire { edge.b } else { edge.a };
                    match supply(far) {
                        Some(true) => charge.supplies.push(far),
                        Some(false) if !wires.contains(&far) => wires.push(far),
                        _ => {}
                    }
                }
            }
            // a chip has pull-ups and protection diodes to its own supply; a plug and a socket have not
            let mut parts: Vec<u32> = core.pins.iter().filter(|pin| wires.contains(&pin.net)).map(|pin| pin.part.0).collect();
            parts.dedup();
            for part in parts.into_iter().filter(|part| has_model(*part)) {
                let info = &core.part_info[part as usize];
                charge.supplies.extend(info.pins.iter().map(|pin| core.net(*pin)));
                if !info.rails.is_empty() {
                    charge.chips.push(part);
                }
            }
            charge.supplies.retain(|net| supply(*net) == Some(true) && Some(*net) != ground);
            charge.supplies.sort_unstable();
            charge.supplies.dedup();
        }
        charges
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

    /// The source is another one: what is it?
    fn measure(&mut self, ctx: &mut Ctx, amps: f64) {
        self.state = State::Measuring { emf: self.emf, amps };
        let step = if amps < 0.0 { -PROBE } else { PROBE };
        self.put(ctx, self.emf + step);
    }

    /// Goes on from here, now that the source is known.
    fn go(&mut self, ctx: &mut Ctx, source: Source, at: Ns) {
        let left = source.volts - self.volts;
        if source.ohms >= NOTHING_OHMS {
            self.rest(ctx, self.volts, NOTHING_OHMS, at); // nothing but insulation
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
        let net = ctx.core.net(self.wire);
        if matches!(self.state, State::Retired) {
            return;
        }
        // what comes from other capacitors while the board is dark, or from a chip that is just going out, charges nothing
        let is_fed = self.supplies.iter().all(|net| ctx.core.solver.is_stiff(*net))
            && self.chips.iter().all(|part| ctx.core.part_info[*part as usize].powered);
        if matches!(self.state, State::Empty) && !is_fed {
            return;
        }
        // a supply or a strong output needs no measuring, and would not move for it
        if let (true, Some(volts)) = (ctx.core.solver.is_stiff(net), across(ctx, self.wire, self.rail)) {
            let is_supply = ctx.core.solver.source_ohms(net) < SUPPLY_OHMS;
            if is_supply && self.farads >= SUPPLY_FARADS && volts.abs() > SUPPLY_VOLTS {
                self.state = State::Retired;
                ctx.cancel(MOVE);
                ctx.open_branch(branch);
                return;
            }
            let rests = matches!(self.state, State::Known { amps, .. } if amps == 0.0);
            if !rests || (volts - self.volts).abs() > 1e-6 {
                self.rest(ctx, volts, 1.0, at);
            }
            return;
        }
        match self.state {
            State::Retired => {}
            State::Empty => {
                if ctx.volts(self.wire).is_some() {
                    // with the charge it has, which moves the wire and brings us back here
                    self.state = State::Known { source: Source { volts: self.volts, ohms: NOTHING_OHMS }, since: at, amps: 0.0 };
                    self.put(ctx, self.volts);
                }
            }
            State::Measuring { emf, amps: before } => {
                let total = (self.emf - emf) / (before - amps);
                let source = if before == amps {
                    Source { volts: self.volts, ohms: NOTHING_OHMS }
                } else if total > SERIES {
                    Source { volts: self.emf + amps * total, ohms: (total - SERIES).max(1.0) }
                } else {
                    // no resistor does that: a current that stays the same for the next volt
                    Source { volts: self.volts + amps.signum(), ohms: 1.0 / amps.abs().max(1.0 / NOTHING_OHMS) }
                };
                self.go(ctx, source, at);
            }
            State::Known { source, since, amps: expected } => {
                // what it wants has moved by this much against what was thought
                let change = (amps - expected) * (SERIES + source.ohms);
                if at > since && expected != 0.0 {
                    self.advance(source, at - since);
                    if change.abs() > NEAR {
                        self.measure(ctx, amps);
                    } else {
                        self.go(ctx, source, at);
                    }
                } else if change.abs() > NEAR {
                    self.measure(ctx, amps);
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
    /// A supply behind the wire is gone, or a chip on it has lost its power or has it back.
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        if on {
            self.look(ctx);
        }
        if let (false, Some(branch), State::Known { .. } | State::Measuring { .. }) = (on, self.branch, self.state) {
            (self.state, self.volts) = (State::Empty, 0.0);
            ctx.cancel(MOVE);
            ctx.open_branch(branch);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.look(ctx);
    }
    fn describe(&self) -> Value {
        json!({ "volts": (self.volts * 1e3).round() / 1e3 })
    }
}

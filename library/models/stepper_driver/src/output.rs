//! The two bridges of a stepper driver: they push a current through whatever lies between their outputs, as far as the supply
//! allows. What is there, a motor, nothing or a short, they find out from the voltage, as the real ones do.
//!
//! A chopper switches many thousand times a second. What is simulated is its average: both outputs sit around half the supply, as
//! far apart as the current needs. For the solver an output is a current source with a weak hold at half the supply, so that no
//! change of the current makes a net stiff or lets go of it.
use board::{Ctx, Ns, PinId};
use kit::electrical::wired;

/// Resistance of that hold. It takes a few milliamperes from the current at most, and lets a missing coil show.
const HOLD_OHMS: f64 = 10e3;
/// Less than this between the outputs is no motor: the smallest have half an ohm.
const SHORT_OHMS: f64 = 0.12;
/// A pair of outputs that sits this share of the supply away from the middle is held by something else.
const ASKEW: f64 = 0.15;
/// How fast the current is tried again after the supply was too low for it, per update.
const RECOVER: f64 = 1.05;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Short {
    /// Something holds the coil near ground.
    Ground,
    /// Something holds it near the supply.
    Supply,
    /// The two outputs of a bridge touch.
    Across,
}

struct Bridge {
    pins: [PinId; 2],
    /// Asked for, and the share of it that the supply manages.
    wanted: f64,
    share: f64,
}

/// Averages since they were last taken.
#[derive(Debug, Clone, Copy, Default)]
pub struct Work {
    /// Into the coils, and squares of the currents, which heat the transistors.
    pub watts: f64,
    pub amps_squared: f64,
    /// Voltage over each coil in the direction of the current, and ahead of it by a quarter turn: what the resistance and the load
    /// need, and what the inductance and the turning magnet do.
    pub along: f64,
    pub ahead: f64,
}

pub struct Output {
    supply: Option<PinId>,
    bridges: [Option<Bridge>; 2],
    /// Of the two transistors that conduct and the sense resistor.
    pub ohms: f64,
    on: bool,
    since: Ns,
    sum: Work,
    seconds: f64,
}

impl Output {
    pub fn new(ctx: &Ctx, supply: Option<PinId>, coils: [[&str; 2]; 2], ohms: f64) -> Self {
        let bridge = |[one, two]: [&str; 2]| Some(Bridge { pins: [wired(ctx, one)?, wired(ctx, two)?], wanted: 0.0, share: 1.0 });
        Self { supply, bridges: coils.map(bridge), ohms, on: false, since: 0, sum: Work::default(), seconds: 0.0 }
    }
    pub fn pins(&self) -> impl Iterator<Item = PinId> {
        self.bridges.iter().flatten().flat_map(|bridge| bridge.pins)
    }
    pub fn supply_volts(&self, ctx: &Ctx) -> f64 {
        self.supply.and_then(|pin| ctx.volts(pin)).unwrap_or(0.0)
    }
    pub fn is_on(&self) -> bool {
        self.on
    }
    /// Current that flows, by phase.
    pub fn amps(&self) -> [f64; 2] {
        [0, 1].map(|phase: usize| self.bridges[phase].as_ref().map_or(0.0, |bridge| bridge.wanted * bridge.share))
    }
    /// Share of the current that each phase gets.
    pub fn shares(&self) -> [f64; 2] {
        [0, 1].map(|phase: usize| self.bridges[phase].as_ref().map_or(0.0, |bridge| bridge.share))
    }

    /// All transistors off.
    pub fn off(&mut self, ctx: &mut Ctx) {
        self.count(ctx);
        if std::mem::take(&mut self.on) {
            for pin in self.pins().collect::<Vec<_>>() {
                ctx.release(pin);
            }
        }
        for bridge in self.bridges.iter_mut().flatten() {
            (bridge.wanted, bridge.share) = (0.0, 1.0);
        }
    }
    /// The chip has lost its supply, and the fabric has let go of the pins.
    pub fn forget(&mut self) {
        self.on = false;
        for bridge in self.bridges.iter_mut().flatten() {
            (bridge.wanted, bridge.share) = (0.0, 1.0);
        }
    }

    pub fn set(&mut self, ctx: &mut Ctx, amps: [f64; 2]) {
        self.count(ctx);
        self.on = true;
        let middle = self.supply_volts(ctx) / 2.0;
        for (bridge, amps) in self.bridges.iter_mut().zip(amps) {
            let Some(bridge) = bridge else { continue };
            bridge.wanted = amps;
            bridge.share = (bridge.share * RECOVER).min(1.0);
            push(ctx, bridge, middle);
        }
    }

    /// Averages of the time since the last change: the voltages that belong to these currents are known now.
    fn count(&mut self, ctx: &Ctx) {
        let now = ctx.now();
        let seconds = (now - std::mem::replace(&mut self.since, now)) as f64 * 1e-9;
        if !self.on || seconds == 0.0 {
            return;
        }
        let amps = self.amps();
        let volts = [0, 1].map(|phase: usize| {
            let across = self.bridges[phase].as_ref().and_then(|bridge| across(ctx, bridge));
            across.map_or(0.0, |[one, two]| one - two)
        });
        let size = amps[0].hypot(amps[1]);
        self.seconds += seconds;
        self.sum.watts += (volts[0] * amps[0] + volts[1] * amps[1]) * seconds;
        self.sum.amps_squared += size * size * seconds;
        if size > 1e-3 {
            self.sum.along += (volts[0] * amps[0] + volts[1] * amps[1]) / size * seconds;
            self.sum.ahead += (volts[1] * amps[0] - volts[0] * amps[1]) / size * seconds;
        }
    }
    /// The averages since the last call, `None` if no time has passed with the bridges on.
    pub fn take_work(&mut self, ctx: &Ctx) -> Option<Work> {
        self.count(ctx);
        let (sum, seconds) = (std::mem::take(&mut self.sum), std::mem::take(&mut self.seconds));
        let share = |value: f64| value / seconds;
        (seconds > 0.0).then(|| Work {
            watts: share(sum.watts),
            amps_squared: share(sum.amps_squared),
            along: share(sum.along),
            ahead: share(sum.ahead),
        })
    }

    /// The voltages have moved: less current where the supply does not manage it.
    pub fn settle(&mut self, ctx: &mut Ctx) {
        if !self.on {
            return;
        }
        let supply = self.supply_volts(ctx);
        for bridge in self.bridges.iter_mut().flatten() {
            let Some([one, two]) = across(ctx, bridge) else { continue };
            let apart = (one - two).abs();
            let limit = (supply - (bridge.wanted * bridge.share).abs() * self.ohms).max(0.0);
            if apart > limit * 1.001 + 1e-3 {
                bridge.share = (bridge.share * limit / apart).clamp(1e-7, 1.0);
                push(ctx, bridge, supply / 2.0);
            }
        }
    }
    /// A phase whose outputs are held by something that is no motor.
    pub fn short(&self, ctx: &Ctx) -> Option<(usize, Short)> {
        let supply = self.supply_volts(ctx);
        let of = |(phase, bridge): (usize, &Option<Bridge>)| {
            let bridge = bridge.as_ref()?;
            let [one, two] = across(ctx, bridge)?;
            let amps = (bridge.wanted * bridge.share).abs();
            let askew = f64::midpoint(one, two) - supply / 2.0;
            let short = if askew < -ASKEW * supply {
                Short::Ground
            } else if askew > ASKEW * supply {
                Short::Supply
            } else if amps > 0.1 && (one - two).abs() < amps * SHORT_OHMS {
                Short::Across
            } else {
                return None;
            };
            Some((phase, short))
        };
        self.bridges.iter().enumerate().filter(|_| self.on).find_map(of)
    }
}

fn across(ctx: &Ctx, bridge: &Bridge) -> Option<[f64; 2]> {
    Some([ctx.volts(bridge.pins[0])?, ctx.volts(bridge.pins[1])?])
}

fn push(ctx: &mut Ctx, bridge: &Bridge, middle: f64) {
    let volts = bridge.wanted * bridge.share * HOLD_OHMS;
    ctx.drive(bridge.pins[0], middle + volts, HOLD_OHMS);
    ctx.drive(bridge.pins[1], middle - volts, HOLD_OHMS);
}

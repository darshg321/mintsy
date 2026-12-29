//! MOSFETs as switches: channel, body diode, gate limits.
use crate::passive::Junction;
use board::{Branch, Ctx, Kind, Ns, Part, PartSpec, PinId, Severity};
use serde_json::{Value, json};

/// A gate floats until the firmware has set up its pins, and passes every voltage on its way up behind a capacitor. Only what lasts is worth
/// a word.
const PATIENCE: Ns = 1_000_000_000;
const LOOK_AGAIN: u32 = 0;

/// What is wrong with the voltage at the gate, if it stays like that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doubt {
    Floats,
    /// Only just switched on.
    Weak,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    Off,
    /// Source follower: the source sits one threshold from the gate, as far as the current goes the right way.
    /// This is where a level shifter without pull-up or a FET feeding a load from its source ends up.
    Following,
    On,
}

struct Pins {
    gate: PinId,
    source: PinId,
    drain: PinId,
}

pub(crate) struct Mosfet {
    p_channel: bool,
    vgs_th: f64,
    rds_on: f64,
    vgs_max: f64,
    /// The same limit the other way round, against the direction that switches the FET on: a `SiSS05DN` stands 20 V below its
    /// source but only 16 V above it, an FDV301N 8 V and 0.3 V.
    vgs_max_off: f64,
    amps_max: f64,
    /// Every single transistor has a diode from source to drain; those inside a level translator have none.
    has_body: bool,
    wiring: Option<(Pins, Branch, Option<Junction>)>,
    channel: Channel,
    /// Voltage from drain to source while following.
    drop: f64,
    vgs: Option<f64>,
    amps: f64,
    doubt: Option<Doubt>,
}

impl Mosfet {
    pub fn new(spec: &PartSpec, p_channel: bool) -> Self {
        Self {
            p_channel,
            // logic-level parts: AO3401A 0.9 V, 50 mOhm, 12 V
            vgs_th: spec.param_f64("vgs_th", 1.0).abs(),
            has_body: spec.params.get("body_diode").and_then(Value::as_bool).unwrap_or(true),
            rds_on: spec.param_f64("rds_on", 0.05).max(0.001),
            vgs_max: spec.param_f64("vgs_max", 12.0).abs(),
            vgs_max_off: spec.param_f64("vgs_max_off", spec.param_f64("vgs_max", 12.0)).abs(),
            amps_max: spec.param_f64("amps_max", f64::INFINITY),
            wiring: None,
            channel: Channel::Off,
            drop: 0.0,
            vgs: None,
            amps: 0.0,
            doubt: None,
        }
    }
    /// Gate drive in the direction that switches the FET on. `None` when the gate floats.
    fn overdrive(&self, ctx: &Ctx) -> Option<f64> {
        let (pins, ..) = self.wiring.as_ref()?;
        let vgs = ctx.volts(pins.gate)? - ctx.volts(pins.source).unwrap_or(0.0);
        Some(if self.p_channel { -vgs } else { vgs })
    }
}

impl Part for Mosfet {
    fn start(&mut self, ctx: &mut Ctx) {
        let (Some(gate), Some(source), Some(drain)) = (ctx.soldered_pin("G"), ctx.soldered_pin("S"), ctx.soldered_pin("D"))
        else {
            return;
        };
        let channel = ctx.branch(source, drain);
        let (anode, cathode) = if self.p_channel { (drain, source) } else { (source, drain) };
        // AO3401A: 0.7 V at 1 A
        let body = self.has_body.then(|| Junction::new(ctx, anode, cathode, 0.65, 0.05));
        self.wiring = Some((Pins { gate, source, drain }, channel, body));
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn held_off_by(&self) -> Option<PinId> {
        self.wiring.as_ref().filter(|_| self.channel == Channel::Off).map(|(pins, ..)| pins.gate)
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let overdrive = self.overdrive(ctx);
        let Some((pins, channel, body)) = &mut self.wiring else { return };
        // measured in the direction in which an N-channel FET works, from drain to source
        let sign = if self.p_channel { -1.0 } else { 1.0 };
        let volts = |pin| ctx.volts(pin).map_or(0.0, |v| v * sign);
        let follow = volts(pins.gate) - self.vgs_th; // where the source ends up
        let amps = -ctx.branch_amps(*channel) * sign;
        // the ten percent between on and off keep a gate that follows the source from chattering
        let before = self.channel;
        self.channel = match (before, overdrive) {
            (_, None) => Channel::Off,
            (Channel::Off, Some(v)) if v <= self.vgs_th => Channel::Off,
            (Channel::Off, Some(_)) => Channel::On,
            (Channel::On, Some(v)) if v > self.vgs_th * 0.9 => Channel::On,
            (Channel::Following, Some(_)) if amps <= 0.0 => Channel::Off,
            (Channel::Following, Some(_)) if volts(pins.drain) < follow => Channel::On,
            _ => Channel::Following,
        };
        match self.channel {
            Channel::Off => ctx.open_branch(*channel),
            Channel::On => ctx.close_branch(*channel, self.rds_on, 0.0),
            Channel::Following => {
                let drop = (follow - volts(pins.drain)).min(0.0) * sign;
                // the drain moves a little with every correction; chasing the last bit would never end
                if before != Channel::Following || (drop - self.drop).abs() > 1e-6 {
                    self.drop = drop;
                    ctx.close_branch(*channel, self.rds_on, drop);
                }
            }
        }
        if let Some(body) = body {
            body.settle(ctx);
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        self.vgs = self.overdrive(ctx).map(|v| if self.p_channel { -v } else { v });
        let Some((pins, channel, body)) = &self.wiring else { return };
        self.amps = (ctx.branch_amps(*channel).abs() + body.as_ref().map_or(0.0, |body| body.amps(ctx))).abs();
        let name = ctx.reference();
        let in_use = ctx.volts(pins.source).is_some() && ctx.volts(pins.drain).is_some();
        let backwards = self.vgs.is_some_and(|vgs| (vgs < 0.0) != self.p_channel);
        let limit = if backwards { self.vgs_max_off } else { self.vgs_max };
        let doubt = match self.vgs {
            None if in_use => Some(Doubt::Floats),
            Some(vgs) if vgs.abs() > limit => {
                // not to be taken for the same as too much current
                ctx.report(Severity::Error, Kind::Limits, &[&name, "its gate"], || {
                    format!(
                        "{name} has {:.1} V between gate and source but is rated for {limit} V: the gate breaks down",
                        vgs.abs()
                    )
                });
                None
            }
            Some(vgs) if self.channel != Channel::Off && self.amps > 1e-3 && vgs.abs() < self.vgs_th * 1.5 => Some(Doubt::Weak),
            _ => None,
        };
        if doubt != self.doubt {
            self.doubt = doubt;
            ctx.cancel(LOOK_AGAIN);
            if doubt.is_some() {
                ctx.after(PATIENCE, LOOK_AGAIN);
            }
        }
        if self.amps > self.amps_max {
            let (amps, limit) = (self.amps, self.amps_max);
            ctx.report(Severity::Error, Kind::Limits, &[&name], || {
                format!("{name} carries {amps:.1} A but is rated for {limit:.1} A: it would overheat")
            });
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        let (Some((pins, ..)), Some(doubt)) = (&self.wiring, self.doubt) else { return };
        let (name, gate, vgs) = (ctx.reference(), ctx.net_name(pins.gate), self.vgs.unwrap_or(0.0).abs());
        let what = if doubt == Doubt::Floats { "its open gate" } else { "its weak gate" };
        ctx.report(Severity::Warning, Kind::Level, &[&name, what], || match doubt {
            Doubt::Floats => format!("the gate of {name} ({gate}) floats, so nothing decides whether the FET is on or off"),
            Doubt::Weak => {
                format!("{name} is only just switched on ({vgs:.1} V gate drive): expect high resistance and heat")
            }
        });
    }
    fn describe(&self) -> Value {
        let body = self.wiring.as_ref().is_some_and(|(_, _, body)| body.as_ref().is_some_and(|body| body.on));
        json!({ "on": self.channel != Channel::Off, "body_diode": body, "vgs": self.vgs, "amps": (self.amps * 1e3).round() / 1e3 })
    }
}

//! Operational amplifiers and comparators as ideal parts between two rails.
use board::{Ctx, Kind, Ns, Part, PartSpec, PinId, Severity};
use serde_json::{Value, json};

/// Inputs closer together than this are equal. Above the 10 uV to which the solver keeps a rail and the signals on it.
const EQUAL_VOLTS: f64 = 50e-6;
/// Time an input may float before it is reported: firmware has to set up its pins first.
const PATIENCE: Ns = 1_000_000_000;
/// Least share of an output step that has to come back to the inputs to count as feedback.
const FEEDBACK_MIN: f64 = 1e-4;

struct Channel {
    name: String,
    plus: PinId,
    minus: PinId,
    out: PinId,
    /// Voltage it drives, `None` while an open output lets go.
    volts: Option<f64>,
    /// Output voltage and input difference the last time it moved.
    last: Option<(f64, f64)>,
    /// How the input difference answers to the output: -1 for a follower, positive with positive feedback.
    slope: f64,
    high: bool,
}

/// `OpAmp` and `Comparator`.
pub(crate) struct Amplifier {
    comparator: bool,
    open_drain: bool,
    /// How close the output gets to the positive and to the negative rail.
    drops: [f64; 2],
    /// The inputs must stay this far below the positive rail.
    headroom: f64,
    /// And this far above the negative one, for chips that do not see ground.
    footroom: f64,
    ohms: f64,
    range: [f64; 2],
    supply: Option<(PinId, PinId)>,
    channels: Vec<Channel>,
    on: bool,
    waiting: bool,
}

impl Amplifier {
    pub fn new(spec: &PartSpec, comparator: bool) -> Self {
        Self {
            comparator,
            open_drain: spec.params.get("open_drain").and_then(Value::as_bool).unwrap_or(false),
            drops: [spec.param_f64("drop_high", 0.0), spec.param_f64("drop_low", 0.0)],
            headroom: spec.param_f64("headroom", 0.0),
            footroom: spec.param_f64("headroom_low", f64::NEG_INFINITY),
            ohms: spec.param_f64("ohms", 50.0).max(1.5),
            range: [spec.param_f64("volts_min", 2.7), spec.param_f64("volts_max", 5.5)],
            supply: None,
            channels: Vec::new(),
            on: false,
            waiting: false,
        }
    }
    fn rails(&self, ctx: &Ctx) -> Option<[f64; 2]> {
        let (plus, minus) = self.supply?;
        Some([ctx.volts(plus)?, ctx.volts(minus)?])
    }
    fn step(&mut self, ctx: &mut Ctx) {
        let Some([top, bottom]) = self.rails(ctx) else { return };
        // a chip with rail-to-rail promises on a tiny supply still needs some room
        let (high, low) = ((top - self.drops[0]).max(bottom), (bottom + self.drops[1]).min(top));
        for channel in &mut self.channels {
            if !self.comparator && channel.volts.is_none() {
                // an input that hangs on the output has no voltage before this
                channel.set(ctx, Some(low), self.ohms);
                continue;
            }
            let (Some(plus), Some(minus)) = (ctx.volts(channel.plus), ctx.volts(channel.minus)) else { continue };
            let difference = plus - minus;
            if self.comparator {
                if difference.abs() > EQUAL_VOLTS {
                    channel.high = difference > 0.0;
                }
                let volts = if channel.high { (!self.open_drain).then_some(high) } else { Some(low) };
                channel.set(ctx, volts, self.ohms);
                continue;
            }
            let now = channel.volts.unwrap_or(low);
            if let Some((then, was)) = channel.last
                && (now - then).abs() > EQUAL_VOLTS
            {
                channel.slope = (difference - was) / (now - then);
            }
            channel.last = Some((now, difference));
            if difference.abs() <= EQUAL_VOLTS {
                continue;
            }
            let wanted = if channel.slope < -FEEDBACK_MIN {
                now - difference / channel.slope // exact as soon as the slope has been measured
            } else if difference > 0.0 {
                high
            } else {
                low
            };
            // with too little supply nothing is left between the two limits
            let wanted = if low < high { wanted.clamp(low, high) } else { f64::midpoint(low, high) };
            channel.set(ctx, Some(wanted), self.ohms);
        }
    }
}

impl Channel {
    fn inputs(&self) -> impl Iterator<Item = PinId> + use<> {
        [self.plus, self.minus].into_iter()
    }
    fn set(&mut self, ctx: &mut Ctx, volts: Option<f64>, ohms: f64) {
        let same = match (self.volts, volts) {
            (Some(old), Some(new)) => (old - new).abs() < EQUAL_VOLTS / 10.0,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.volts = volts;
        match volts {
            Some(volts) => ctx.drive(self.out, volts, ohms),
            None => ctx.release(self.out),
        }
    }
}

impl Part for Amplifier {
    fn start(&mut self, ctx: &mut Ctx) {
        for name in ["1", "2", "3", "4"] {
            let pin = |role: &str| ctx.soldered_pin(&format!("{name}{role}"));
            if let (Some(plus), Some(minus), Some(out)) = (pin("IN+"), pin("IN-"), pin("OUT")) {
                let name = name.to_string();
                self.channels.push(Channel { name, plus, minus, out, volts: None, last: None, slope: -1.0, high: false });
            }
        }
        let (Some(plus), Some(minus)) = (ctx.soldered_pin("V+"), ctx.soldered_pin("V-")) else { return };
        self.supply = Some((plus, minus));
        let [min, max] = self.range;
        ctx.require_power(plus, minus, min * 0.95, max * 1.05);
        // the negative rail may really be negative
        ctx.limit_volts(minus, -max, max);
        ctx.limit_volts(plus, -0.3, max * 1.1);
        for channel in &self.channels {
            for pin in [channel.plus, channel.minus] {
                ctx.limit_volts(pin, -max, max * 1.1);
            }
        }
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.on = on;
        for channel in &mut self.channels {
            (channel.volts, channel.last, channel.slope) = (None, None, -1.0);
        }
        if on {
            self.step(ctx);
        }
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        if self.on {
            self.step(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.waiting = false;
        let name = ctx.reference();
        for channel in self.channels.iter().filter(|_| self.on) {
            for pin in channel.inputs() {
                if !ctx.is_soldered(channel.out) || ctx.volts(pin).is_some() {
                    continue;
                }
                let label = ctx.pin_label(pin);
                ctx.report(Severity::Warning, Kind::Level, &[&name, &label], || {
                    format!("{label} floats: nothing gives it a DC level, so the output of this channel means nothing")
                });
            }
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some([top, bottom]) = self.rails(ctx).filter(|_| self.on) else { return };
        let name = ctx.reference();
        for channel in &self.channels {
            if !ctx.is_soldered(channel.out) {
                continue;
            }
            if channel.inputs().any(|pin| ctx.volts(pin).is_none()) && !std::mem::replace(&mut self.waiting, true) {
                ctx.after(PATIENCE, 0);
            }
            let inputs = || channel.inputs().filter_map(|pin| ctx.volts(pin));
            let (limit, floor) = (top - self.headroom, bottom + self.footroom);
            let (above, below) = (inputs().reduce(f64::min), inputs().reduce(f64::max));
            let beyond = above.filter(|volts| *volts > limit + 1e-3).map(|volts| (volts, "more", "up to", limit));
            let beyond = beyond.or(below.filter(|volts| *volts < floor - 1e-3).map(|volts| (volts, "less", "from", floor)));
            if let Some((volts, side, way, limit)) = beyond {
                let (label, net) = (ctx.pin_label(channel.plus), ctx.net_name(channel.plus));
                ctx.report(Severity::Warning, Kind::Limits, &[&name, &label], || {
                    format!(
                        "both inputs of channel {} of {name} are at {volts:.2} V or {side} ({net}), but it only works {way} {limit:.2} V \
                         on this supply: its output cannot be trusted",
                        channel.name
                    )
                });
            }
        }
    }
    fn describe(&self) -> Value {
        let round = |volts: Option<f64>| volts.map(|v| (v * 1e4).round() / 1e4);
        let outputs: serde_json::Map<String, Value> =
            self.channels.iter().map(|c| (c.name.clone(), round(c.volts).map_or_else(|| "open".into(), Value::from))).collect();
        json!({
            "on": self.on, "outputs": outputs,
            "leaves_out": "offset, bias current, bandwidth, slew rate, noise. Only DC levels: signals through capacitors and \
                           oscillators do not work",
        })
    }
}

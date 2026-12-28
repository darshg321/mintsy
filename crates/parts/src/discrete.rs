//! Discrete semiconductors in one package: diode pairs, clamps, multicolour LEDs and bipolar transistors.
use crate::passive::{Junction, Lamp};
use board::{Branch, Ctx, Kind, Part, PartSpec, PinId, Severity};
use kit::passive::join_pads;
use serde_json::{Value, json};

/// One junction of a `DiodeArray`, from its `junctions` param.
struct Diode {
    anode: String,
    cathode: String,
    vf: f64,
    ohms: f64,
    amps_max: f64,
    /// Colour of an LED.
    color: Option<String>,
    /// Reverse breakdown of a clamp: it should not conduct while the board just sits there.
    breakdown: bool,
    junction: Option<Junction>,
    amps: f64,
    lamp: Lamp,
}

/// Continuous power of a small Zener diode or clamp of which the entry says nothing.
const WATTS: f64 = 0.3;

/// The row for `volts` in a table of a series, `[[nominal volts, test current in milliamperes, ohms at that current], ..]`. A diode
/// has its nominal voltage at the test current. Gives the voltage at which it starts to conduct, and the ohms: a 3.3 V type of
/// 95 ohms at 5 mA already conducts at 2.8 V.
fn zener_of(spec: &PartSpec, volts: f64) -> Option<(f64, f64)> {
    let rows = spec.params.get("zeners")?.as_array()?;
    let mut rows = rows.iter().filter_map(|row| Some([row.get(0)?.as_f64()?, row.get(1)?.as_f64()?, row.get(2)?.as_f64()?]));
    let [_, milliamps, ohms] = rows.find(|[nominal, ..]| (nominal - volts).abs() <= volts * 0.02)?;
    Some((volts - milliamps * 1e-3 * ohms, ohms))
}

/// Any number of junctions between the pads of one part. A breakdown is a junction the other way round.
pub(crate) struct DiodeArray {
    diodes: Vec<Diode>,
}

impl DiodeArray {
    pub fn new(spec: &PartSpec) -> Self {
        let list = spec.params.get("junctions").and_then(Value::as_array).into_iter().flatten();
        let text = |entry: &Value, key: &str| entry.get(key).and_then(Value::as_str).map(str::to_string);
        let number = |entry: &Value, key: &str, fallback: f64| entry.get(key).and_then(Value::as_f64).unwrap_or(fallback);
        let mut diodes: Vec<Diode> = list
            .map(|entry| Diode {
                anode: text(entry, "a").unwrap_or_default(),
                cathode: text(entry, "k").unwrap_or_default(),
                vf: number(entry, "vf", 0.7),
                ohms: number(entry, "ohms", 1.0),
                amps_max: number(entry, "amps_max", 0.2),
                color: text(entry, "color"),
                breakdown: entry.get("breakdown").and_then(Value::as_bool).unwrap_or(false),
                junction: None,
                amps: 0.0,
                lamp: Lamp::default(),
            })
            .collect();
        // a plain clamp: `volts` is its breakdown voltage. In some part names it is the working voltage, `standoff`, and
        // in those of Zener diodes, which may conduct all day, the nominal voltage.
        let zener = spec.param_f64("zener", 0.0);
        let volts = spec.param_f64("volts", spec.param_f64("standoff", 0.0) * spec.param_f64("margin", 1.0)).max(zener);
        if volts > 0.0 {
            let clamp = zener == 0.0;
            let both_ways = spec.params.get("bidirectional").and_then(Value::as_bool).unwrap_or(false);
            let (ohms, amps_max) =
                (spec.param_f64("ohms", 0.2), spec.param_f64("amps_max", spec.param_f64("watts", WATTS) / volts));
            let forward = if both_ways { volts } else { spec.param_f64("vf", 0.8) };
            let backward = zener_of(spec, zener).unwrap_or((volts, ohms));
            let ways = [("A", "K", (forward, ohms), both_ways && clamp), ("K", "A", backward, clamp)];
            for (anode, cathode, (vf, ohms), breakdown) in ways {
                let (anode, cathode) = (anode.to_string(), cathode.to_string());
                let (junction, lamp) = (None, Lamp::default());
                diodes.push(Diode { anode, cathode, vf, ohms, amps_max, color: None, breakdown, junction, amps: 0.0, lamp });
            }
        }
        Self { diodes }
    }
}

impl Part for DiodeArray {
    fn start(&mut self, ctx: &mut Ctx) {
        // protection chips have two pads per line, so that the trace may run through them
        let mut lines: Vec<&str> = self.diodes.iter().flat_map(|diode| [&*diode.anode, &*diode.cathode]).collect();
        lines.sort_unstable();
        lines.dedup();
        for line in lines {
            join_pads(ctx, line);
        }
        for diode in &mut self.diodes {
            if let (Some(anode), Some(cathode)) = (ctx.soldered_pin(&diode.anode), ctx.soldered_pin(&diode.cathode)) {
                diode.junction = Some(Junction::new(ctx, anode, cathode, diode.vf, diode.ohms));
            }
        }
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.diodes.iter_mut().filter_map(|diode| diode.junction.as_mut()).for_each(|junction| junction.settle(ctx));
    }
    fn check(&mut self, ctx: &mut Ctx) {
        for diode in &mut self.diodes {
            let Some(junction) = &diode.junction else { continue };
            diode.amps = junction.amps(ctx);
            diode.lamp.look(ctx.at(), diode.amps);
            let (name, amps, limit) = (ctx.reference(), diode.amps, diode.amps_max);
            if amps > limit {
                let net = ctx.net_name(junction.pins()[0]);
                ctx.report(Severity::Error, Kind::Limits, &[&name, &net], || {
                    format!("{name} carries {amps:.2} A from {net} but is rated for {limit:.2} A: it would burn out")
                });
            } else if diode.breakdown && amps > 1e-3 {
                let [high, low] = junction.pins().map(|pin| (ctx.net_name(pin), ctx.volts(pin).unwrap_or(0.0)));
                let volts = diode.vf;
                ctx.report(Severity::Warning, Kind::Limits, &[&name, &high.0], || {
                    format!(
                        "{name} limits {} to {:.1} V against {} and carries {:.0} mA all the time: it breaks down at {volts:.1} V, so \
                         the voltage there is too high for it",
                        high.0,
                        high.1 - low.1,
                        low.0,
                        amps * 1e3
                    )
                });
            }
        }
    }
    fn describe(&self) -> Value {
        let show = |diode: &Diode| {
            let milliamps = (diode.amps * 1e5).round() / 100.0;
            let from_to = format!("{}-{}", diode.anode, diode.cathode);
            match &diode.color {
                Some(color) => diode.lamp.describe(color, diode.amps),
                None => json!({ "from_to": from_to, "conducting": diode.amps > 1e-6, "milliamps": milliamps }),
            }
        };
        let leaves_out = "pulses: a clamp is only seen to limit steady voltages. Leakage, capacitance, temperature, brightness";
        json!({ "junctions": self.diodes.iter().map(show).collect::<Vec<_>>(), "leaves_out": leaves_out })
    }
}

// ---- bipolar transistors ----------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    /// Fully on: the base gets more current than the collector needs.
    Saturated,
    /// The base current allows only part of the collector current.
    Linear,
    /// The emitter is pulled up until the base-emitter voltage is just enough.
    Follower,
}

struct Wiring {
    base: PinId,
    /// Collector and emitter, in the direction in which current flows.
    from: PinId,
    to: PinId,
    emitter: PinId,
    diode: Junction,
    channel: Branch,
}

/// `Npn` and `Pnp`, as a switch: saturation from the current gain, active region only as far as it decides on levels.
pub(crate) struct Bipolar {
    pnp: bool,
    gain: f64,
    vbe: f64,
    amps_max: f64,
    /// Resistance of the saturated path, from the saturation voltage.
    ohms_on: f64,
    wiring: Option<Wiring>,
    mode: Mode,
    /// What the channel is closed with.
    closed: Option<(f64, f64)>,
    /// Collector-emitter voltage before it was switched on.
    open_volts: f64,
    steps: u32,
    base_amps: f64,
    amps: f64,
}

/// The follower sits this much below the point where the junction would conduct again.
const FOLLOWER_GAP: f64 = 0.02;
/// Attempts to find the working point in the active region before it is good enough.
const STEPS_MAX: u32 = 30;

impl Bipolar {
    pub fn new(spec: &PartSpec, pnp: bool) -> Self {
        Self {
            pnp,
            // 2N3904: minimum gain 100 at 10 mA, 0.2 V at 10 mA and 0.3 V at 50 mA when saturated
            gain: spec.param_f64("gain", 100.0).max(1.0),
            vbe: spec.param_f64("vbe", 0.65),
            amps_max: spec.param_f64("amps_max", 0.2),
            ohms_on: spec.param_f64("ohms_on", 3.0).max(0.01),
            wiring: None,
            mode: Mode::Off,
            closed: None,
            open_volts: 0.0,
            steps: 0,
            base_amps: 0.0,
            amps: 0.0,
        }
    }

    fn close(&mut self, ctx: &mut Ctx, channel: Branch, ohms: f64, volts: f64) {
        if self.closed.is_none_or(|(r, v)| (r - ohms).abs() > r * 1e-3 || (v - volts).abs() > 1e-3) {
            self.closed = Some((ohms, volts));
            ctx.close_branch(channel, ohms, volts);
        }
    }
}

impl Part for Bipolar {
    fn start(&mut self, ctx: &mut Ctx) {
        let (Some(base), Some(collector), Some(emitter)) = (ctx.soldered_pin("B"), ctx.soldered_pin("C"), ctx.soldered_pin("E"))
        else {
            return;
        };
        let (from, to) = if self.pnp { (emitter, collector) } else { (collector, emitter) };
        let (anode, cathode) = if self.pnp { (emitter, base) } else { (base, emitter) };
        let channel = ctx.branch(from, to);
        self.wiring = Some(Wiring { base, from, to, emitter, diode: Junction::new(ctx, anode, cathode, self.vbe, 5.0), channel });
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn held_off_by(&self) -> Option<PinId> {
        self.wiring.as_ref().filter(|_| self.mode == Mode::Off).map(|wiring| wiring.base)
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some(mut wiring) = self.wiring.take() else { return };
        wiring.diode.settle(ctx);
        let base_amps = if wiring.diode.on { wiring.diode.amps(ctx).max(0.0) } else { 0.0 };
        let volts = |pin| ctx.volts(pin).unwrap_or(0.0);
        let across = volts(wiring.from) - volts(wiring.to);
        let amps = ctx.branch_amps(wiring.channel);
        let wanted = base_amps * self.gain;
        // how far the emitter follows the base
        let sign = if self.pnp { -1.0 } else { 1.0 };
        let follow = ctx.volts(wiring.base).map(|base| base - sign * (self.vbe - FOLLOWER_GAP));
        let before = self.mode;
        self.mode = match self.mode {
            // switching on lifted the emitter, or the base went away
            Mode::Saturated if base_amps <= 1e-7 && follow.is_some() => Mode::Follower,
            Mode::Follower if amps > 1e-7 && follow.is_some() => Mode::Follower,
            Mode::Saturated if amps > wanted * 1.02 => Mode::Linear,
            Mode::Linear if base_amps > 1e-7 => Mode::Linear,
            Mode::Off | Mode::Saturated if base_amps > 1e-7 => Mode::Saturated,
            _ => Mode::Off,
        };
        if self.mode != before {
            self.steps = 0;
        }
        match (self.mode, follow) {
            (Mode::Off, _) => {
                self.open_volts = across;
                if self.closed.take().is_some() {
                    ctx.open_branch(wiring.channel);
                }
            }
            (Mode::Saturated, _) => self.close(ctx, wiring.channel, self.ohms_on, 0.0),
            (Mode::Follower, Some(target)) => {
                // the emitter sits at `target` or as high as the collector can bring it
                let drop = if self.pnp { target - volts(wiring.to) } else { volts(wiring.from) - target };
                self.close(ctx, wiring.channel, self.ohms_on, drop.max(0.0));
            }
            (Mode::Linear, _) if (amps - wanted).abs() > wanted * 0.02 && self.steps < STEPS_MAX => {
                self.steps += 1;
                // everything around it as one source behind a resistance, from the open and the present voltage
                let outside = (self.open_volts - across) / amps.max(1e-9);
                let ohms = (self.open_volts - wanted * outside) / wanted;
                let ohms = if ohms.is_finite() && ohms > 0.0 { ohms } else { across / wanted };
                if ohms <= self.ohms_on {
                    self.mode = Mode::Saturated;
                }
                self.close(ctx, wiring.channel, ohms.max(self.ohms_on), 0.0);
            }
            _ => {}
        }
        self.base_amps = base_amps;
        self.wiring = Some(wiring);
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some(wiring) = &self.wiring else { return };
        self.amps = ctx.branch_amps(wiring.channel).max(0.0);
        let (name, base) = (ctx.reference(), ctx.net_name(wiring.base));
        let grounded = ctx.net_name(wiring.emitter);
        let (amps, limit, gain) = (self.amps, self.amps_max, self.gain);
        if amps > limit {
            ctx.report(Severity::Error, Kind::Limits, &[&name], || {
                format!("{name} carries {amps:.2} A but is rated for {limit:.2} A: it would overheat")
            });
        } else if self.mode == Mode::Linear {
            let base_amps = self.base_amps;
            ctx.report(Severity::Info, Kind::Level, &[&name], || {
                format!(
                    "{name} is only partly on: {:.2} mA into its base ({base}, emitter on {grounded}) times a gain of {gain:.0} allows \
                     {:.1} mA. As a switch it needs a smaller base resistor",
                    base_amps * 1e3,
                    amps * 1e3
                )
            });
        }
    }
    fn describe(&self) -> Value {
        json!({
            "mode": format!("{:?}", self.mode).to_lowercase(), "base_milliamps": (self.base_amps * 1e6).round() / 1e3,
            "milliamps": (self.amps * 1e5).round() / 100.0,
            "leaves_out": "amplification of small signals, switching times, temperature. As an emitter follower it takes no base current",
        })
    }
}

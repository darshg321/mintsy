//! Linear and buck regulators.
use board::{Ctx, Kind, Ns, Part, PartSpec, PinId, Severity};
use kit::output::{Mode, Output, regulated};
use serde_json::{Value, json};

struct LdoPins {
    input: PinId,
    ground: PinId,
    enable: Option<PinId>,
    good: Option<PinId>,
    feedback: Option<PinId>,
}

/// With a capacitor at its enable pin a regulator starts late: the voltage may take this long on its way from low to high.
const PATIENCE: Ns = 500_000_000;
/// Timer of the enable pin. The output uses 0.
const LOOK_AGAIN: u32 = 1;
/// Between switching on and off there is at least this much, also where a datasheet gives one threshold for both. Otherwise a chip
/// whose start pulls its supply down a little, and with it the divider at this pin, would switch for ever.
const GAP: f64 = 0.05;
/// Goes with the part and its output when the voltage there is set wrong. An overload of the same output is another trouble, and neither may
/// hide the other.
pub(crate) const FEEDBACK: &str = "its feedback";

/// An input with too little to start from. Every supply passes there when it comes, and its capacitors take a while when it goes: only one that
/// stays there is a mistake.
#[derive(Default)]
pub(crate) struct LowInput {
    /// Its voltage when it was looked at last.
    before: Option<f64>,
    stays: bool,
}
impl LowInput {
    pub const LOOK_AGAIN: u32 = 2;
    /// What a supply loses at least within `PATIENCE` while it is going.
    const GOING: f64 = 0.02;

    /// `volts`: at the input, while there is too little. Whether that is worth a word.
    pub fn is_wrong(&mut self, ctx: &mut Ctx, volts: Option<f64>) -> bool {
        match (volts, self.before) {
            (Some(_), None) => {
                self.before = volts;
                ctx.after(PATIENCE, Self::LOOK_AGAIN);
            }
            (None, Some(_)) => {
                ctx.cancel(Self::LOOK_AGAIN);
                *self = Self::default();
            }
            _ => {}
        }
        self.stays
    }
    pub fn look_again(&mut self, ctx: &mut Ctx, volts: Option<f64>) {
        match (volts, self.before) {
            (Some(now), Some(before)) if now > before - Self::GOING => self.stays = true,
            (Some(_), _) => {
                self.before = volts;
                ctx.after(PATIENCE, Self::LOOK_AGAIN);
            }
            (None, _) => *self = Self::default(),
        }
    }
}

/// The voltage at the input of a converter that does not run because of it: there is one, but less than it starts at.
pub(crate) fn too_low(running: bool, input: Option<f64>, start: f64) -> Option<f64> {
    input.filter(|volts| !running && *volts > 0.5 && *volts < start)
}

/// The pin that switches a regulator on.
struct Enable {
    /// On for sure from here, off for sure up to there. In between it stays as it is, and is off at first.
    on_volts: f64,
    off_volts: f64,
    /// The pin counts as high.
    high: bool,
    /// The pin is in between, and this was looked at again after `PATIENCE`.
    between: bool,
    waited: bool,
    /// State when the pin is not connected.
    floating_on: bool,
    /// On while the pin is low, as the ON/OFF of the LM2596.
    low: bool,
    /// Voltage that destroys it.
    most: f64,
}

impl Enable {
    fn new(spec: &PartSpec, [off_volts, on_volts]: [f64; 2], floating_on: bool, most: f64) -> Self {
        let flag = |key: &str| spec.params.get(key).and_then(Value::as_bool);
        let on_volts = spec.param_f64("enable_volts", on_volts);
        Self {
            on_volts,
            off_volts: spec.param_f64("disable_volts", off_volts.min(on_volts)),
            high: false,
            between: false,
            waited: false,
            floating_on: flag("en_float").unwrap_or(floating_on),
            low: flag("en_low").unwrap_or(false),
            most: spec.param_f64("en_abs", most),
        }
    }
    /// Whether the regulator is switched on now. Without a supply it forgets what it was.
    fn is_on(&mut self, ctx: &mut Ctx, pin: Option<PinId>, supplied: bool) -> bool {
        let Some(pin) = pin else { return true };
        let volts = ctx.volts(pin);
        self.high = match volts {
            None => self.floating_on != self.low,
            Some(volts) if volts >= self.on_volts => true,
            Some(volts) if volts <= self.off_volts.min(self.on_volts - GAP) => false,
            Some(_) => self.high && supplied,
        };
        let between = supplied && volts.is_some_and(|volts| self.is_between(volts));
        if between && !self.between {
            ctx.after(PATIENCE, LOOK_AGAIN);
        } else if self.between && !between {
            ctx.cancel(LOOK_AGAIN);
            self.waited = false;
        }
        self.between = between;
        self.high != self.low
    }
    fn is_between(&self, volts: f64) -> bool {
        volts > self.off_volts && volts < self.on_volts
    }
    /// With power at the input: what keeps the regulator off without anybody having meant it.
    fn check(&self, ctx: &mut Ctx, pin: Option<PinId>) {
        let Some(pin) = pin else { return };
        let name = ctx.reference();
        match ctx.volts(pin) {
            None if !self.floating_on && ctx.pins_connected(pin) == 0 => {
                ctx.report(Severity::Warning, Kind::Power, &[&name, "its enable pin"], || {
                    format!("{name} stays off: its enable pin is not connected, and nothing inside pulls it up")
                });
            }
            // on its way, if there is a capacitor that takes its time
            Some(volts) if self.is_between(volts) && !self.waited && ctx.capacitance_to_ground(pin) > 0.0 => {}
            Some(volts) if self.is_between(volts) => {
                let (high, low) = (self.on_volts, self.off_volts);
                let (above, below) = if self.low { ("off", "on") } else { ("on", "off") };
                ctx.report(Severity::Warning, Kind::Level, &[&name], || {
                    format!(
                        "{name} has {volts:.2} V on its enable pin: it is only sure to be {above} above {high:.1} V and {below} \
                         below {low:.1} V, so some boards will start and others not"
                    )
                });
            }
            _ => {}
        }
    }
}

/// Voltage that a linear regulator needs between input and output, by its output current: amperes and volts in rising order, straight
/// lines between them. A MOS transistor that is fully on is a resistor; a bipolar one needs most of the voltage at any current.
#[derive(Debug)]
struct Dropout(Vec<[f64; 2]>);

impl Dropout {
    /// From the figures `dropout_points`, else `dropout` at `dropout_amps` and in proportion below. A dropout whose current nobody
    /// has named counts at every current.
    fn new(spec: &PartSpec, usual: f64) -> Self {
        let pair = |pair: &Value| Some([pair.get(0)?.as_f64()?, pair.get(1)?.as_f64()?]);
        let mut points: Vec<[f64; 2]> =
            spec.params.get("dropout_points").and_then(Value::as_array).into_iter().flatten().filter_map(pair).collect();
        points.retain(|[amps, volts]| *amps > 0.0 && *volts >= 0.0);
        points.sort_by(|a, b| a[0].total_cmp(&b[0]));
        points.dedup_by(|a, b| a[0] == b[0]);
        let (volts, amps) = (spec.param_f64("dropout", usual), spec.param_f64("dropout_amps", 0.0));
        let at_rest = match points[..] {
            [[near, low], [far, high], ..] => (low - near * (high - low) / (far - near)).max(0.0),
            _ if amps > 0.0 => {
                points = vec![[amps, volts]];
                0.0
            }
            _ => {
                points.clear();
                volts
            }
        };
        points.insert(0, [0.0, at_rest]);
        Self(points)
    }
    /// Around this current: a fixed voltage and a resistance.
    fn at(&self, amps: f64) -> (f64, f64) {
        let last = self.0.len() - 1;
        if last == 0 {
            return (self.0[0][1], 0.0);
        }
        let end = self.0.iter().position(|point| point[0] >= amps).unwrap_or(last).clamp(1, last);
        let ([near, low], [far, high]) = (self.0[end - 1], self.0[end]);
        let ohms = ((high - low) / (far - near)).max(0.0);
        (low - near * ohms, ohms)
    }
}

/// Resistance at the output of a linear regulator that holds its voltage.
const HOLDING_OHMS: f64 = 0.02;

pub(crate) struct Ldo {
    /// Its output, or the highest one if a divider at FB sets it.
    volts: f64,
    /// What it regulates FB to, against ground. 0 for a fixed output.
    vref: f64,
    /// Its output now, as FB asks for it.
    wanted: f64,
    dropout: Dropout,
    /// The input is too low for the output voltage at this current: the output only follows it.
    follows: bool,
    vin_min: f64,
    /// Voltage that destroys the input.
    vin_abs: f64,
    enable: Enable,
    /// Resistance to ground at the output while it is off, 0 if there is none.
    discharge_ohms: f64,
    trip_amps: f64,
    /// What it takes for itself.
    own_amps: f64,
    wiring: Option<(LdoPins, Output)>,
    vin: Option<f64>,
    enabled: bool,
    target: Option<f64>,
    amps: f64,
}

impl Ldo {
    pub fn new(spec: &PartSpec) -> Self {
        // Defaults from the LP5912 datasheet, sections 7.1 to 7.5: 1.6 to 6.5 V in and 0.5 V more until it breaks, at most
        // 180 mV dropout at 500 mA and 3.3 V, on above 1.3 V and off below 0.3 V, enable pulled down inside (3 MOhm), current limit
        // 900 mA.
        let vin_abs = spec.param_f64("vin_abs", spec.param_f64("vin_max", 6.5) + 0.5);
        Self {
            volts: spec.param_f64("volts", 3.3),
            vref: spec.param_f64("vref", 0.0),
            wanted: 0.0,
            dropout: Dropout::new(spec, 0.18),
            follows: false,
            vin_min: spec.param_f64("vin_min", 1.6),
            vin_abs,
            enable: Enable::new(spec, [0.3, 1.3], false, vin_abs),
            discharge_ohms: spec.param_f64("discharge_ohms", 0.0),
            trip_amps: spec.param_f64("amps_max", 0.9),
            own_amps: spec.param_f64("quiescent_ua", 0.0) / 1e6,
            wiring: None,
            vin: None,
            enabled: false,
            target: None,
            amps: 0.0,
        }
    }
}

impl Part for Ldo {
    fn start(&mut self, ctx: &mut Ctx) {
        let (Some(input), Some(output), Some(ground)) =
            (ctx.soldered_pin("IN"), ctx.soldered_pin("OUT"), ctx.soldered_pin("GND"))
        else {
            return;
        };
        let (enable, good) = (ctx.soldered_pin("EN"), ctx.soldered_pin("PG"));
        let feedback = if self.vref > 0.0 { ctx.soldered_pin("FB") } else { None };
        ctx.limit_volts(input, -0.3, self.vin_abs);
        if let Some(enable) = enable {
            ctx.limit_volts(enable, -0.3, self.enable.most);
        }
        ctx.limit_amps(output, f64::INFINITY); // `Output` has its own limit
        let output = Output::new(output, HOLDING_OHMS, self.trip_amps, false);
        self.wiring = Some((LdoPins { input, ground, enable, good, feedback }, output));
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn held_off_by(&self) -> Option<PinId> {
        self.wiring.as_ref().filter(|_| !self.enabled).and_then(|(pins, _)| pins.enable)
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some((pins, output)) = &mut self.wiring else { return };
        self.vin = ctx.volts(pins.input).zip(ctx.volts(pins.ground)).map(|(i, g)| i - g);
        let supplied = self.vin.filter(|v| *v >= self.vin_min);
        self.enabled = self.enable.is_on(ctx, pins.enable, supplied.is_some());
        self.wanted = match pins.feedback {
            Some(_) if output.mode == Mode::Tripped => self.wanted,
            Some(feedback) => {
                let sensed = ctx.volts(feedback).unwrap_or(0.0);
                let now = self.target.filter(|_| output.mode == Mode::Holding && !self.follows);
                regulated(self.vref, ctx.volts(output.pin).unwrap_or(0.0), sensed, now).min(self.volts)
            }
            None => self.volts,
        };
        let wanted = self.wanted;
        let (needs, ohms) = self.dropout.at(output.amps(ctx));
        self.target = supplied.filter(|_| self.enabled).map(|vin| {
            // what is left for the output, without the part that depends on the current
            let most = vin - needs;
            self.follows = if self.follows {
                ctx.volts(output.pin).is_none_or(|out| out <= wanted) || most <= wanted
            } else {
                most - ohms * output.amps(ctx) < wanted
            };
            if self.follows { most } else { wanted }
        });
        self.target = self.target.filter(|volts| *volts > 0.0);
        output.set_ohms(if self.follows { ohms.max(HOLDING_OHMS) } else { HOLDING_OHMS });
        output.discharge = supplied.map(|_| self.discharge_ohms).filter(|ohms| *ohms > 0.0);
        output.settle(ctx, self.target);
        self.amps = output.amps(ctx);
        ctx.pass_on(pins.input, if self.target.is_some() { self.amps + self.own_amps } else { 0.0 });
        if let Some(good) = pins.good {
            // open drain, released above 94 percent of the nominal voltage
            if self.target.is_some() && ctx.volts(output.pin).is_some_and(|v| v > wanted * 0.94) {
                ctx.release(good);
            } else if supplied.is_some() {
                ctx.drive(good, 0.0, 50.0);
            }
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == LOOK_AGAIN {
            self.enable.waited = true;
            self.enable.check(ctx, self.wiring.as_ref().and_then(|(pins, _)| pins.enable));
        } else if self.wiring.as_mut().is_some_and(|(_, output)| output.retry()) {
            self.settle(ctx);
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some((pins, output)) = &self.wiring else { return };
        output.check(ctx, if pins.feedback.is_some() { self.target.unwrap_or(0.0) } else { self.volts }, pins.input);
        if self.vin.is_some_and(|vin| vin >= self.vin_min) {
            self.enable.check(ctx, pins.enable);
        }
        if let (Some(feedback), Some(_), Mode::Holding) = (pins.feedback, self.target, output.mode)
            && ctx.volts(feedback).unwrap_or(0.0) < self.vref * 0.3
        {
            let (name, net, volts) = (ctx.reference(), ctx.net_name(output.pin), ctx.volts(output.pin).unwrap_or(0.0));
            ctx.report(Severity::Error, Kind::Power, &[&name, &net, FEEDBACK], || {
                format!("{name} gets no feedback from {net}, so it runs up to {volts:.1} V and takes everything on {net} with it")
            });
            return;
        }
        if let (Some(vin), Some(out)) = (self.vin, ctx.volts(output.pin))
            && self.follows
            && out < self.wanted - 0.01
            && output.mode == Mode::Holding
        {
            let (name, net, volts) = (ctx.reference(), ctx.net_name(pins.input), self.wanted);
            ctx.report(Severity::Warning, Kind::Power, &[&name, "its input"], || {
                format!("{name} cannot hold {volts:.2} V: its input {net} is only {vin:.2} V, so it delivers {out:.2} V")
            });
        }
    }
    fn describe(&self) -> Value {
        let mode = self.wiring.as_ref().map_or("unwired".into(), |(_, o)| format!("{:?}", o.mode).to_lowercase());
        json!({ "mode": mode, "enabled": self.enabled, "volts_in": self.vin, "target": self.target, "amps": self.amps })
    }
}

struct BuckPins {
    input: PinId,
    ground: PinId,
    feedback: Option<PinId>,
    enable: Option<PinId>,
    /// Pads the maker says not to connect to anything.
    keep_free: Vec<PinId>,
}

pub(crate) struct Buck {
    low: LowInput,
    vref: f64,
    vin_min: f64,
    /// Once it runs it goes on until the input is this much lower.
    uvlo_hysteresis: f64,
    /// Voltages that destroy the input and the feedback pin.
    vin_abs: f64,
    fb_abs: f64,
    enable: Enable,
    /// Input the maker asks for: at least this, and at least `ratio_min` times the output.
    vin_rated: f64,
    ratio_min: f64,
    /// Output range.
    vout: (f64, f64),
    trip_amps: f64,
    /// Highest output as a share of the input.
    duty_max: f64,
    efficiency: f64,
    /// What it takes for itself.
    own_amps: f64,
    wiring: Option<(BuckPins, Output)>,
    /// Undervoltage lockout and enable both have hysteresis.
    running: bool,
    vin: Option<f64>,
    target: Option<f64>,
    amps: f64,
    input_amps: f64,
}

impl Buck {
    pub fn new(spec: &PartSpec) -> Self {
        // Defaults from the TPSM84209 datasheet, sections 6.1 to 6.5: starts at 4.1 V and stops 0.5 V lower, 30 V and 7 V at
        // EN and FB destroy it, 4.8 A is its overcurrent threshold, on from 1.21 V and by itself when EN is open (7.3.8), 5.0 V
        // out from 5.4 V in at 2 A (figure 27), 91.7 percent efficient from 12 V to 5 V at 1 A. Ranges that differ from chip to
        // chip are only assumed for the module, bare chips have to state them.
        let module = spec.model == "Buck";
        let vin_min = spec.param_f64("vin_min", 4.1);
        Self {
            low: LowInput::default(),
            vref: spec.param_f64("vref", 0.596),
            vin_min,
            uvlo_hysteresis: spec.param_f64("uvlo_hysteresis", 0.5),
            vin_abs: spec.param_f64("vin_abs", spec.param_f64("vin_max", 28.0) + 2.0),
            fb_abs: spec.param_f64("fb_abs", 7.0),
            enable: Enable::new(spec, [1.21, 1.21], true, 7.0),
            vin_rated: spec.param_f64("vin_rated", if module { 4.5 } else { vin_min }),
            ratio_min: spec.param_f64("ratio_min", if module { 1.3 } else { 1.0 }).max(1.0),
            vout: (
                spec.param_f64("vout_min", if module { 1.2 } else { 0.0 }),
                spec.param_f64("vout_max", if module { 6.0 } else { f64::INFINITY }),
            ),
            trip_amps: spec.param_f64("amps_max", 4.8),
            duty_max: spec.param_f64("duty_max", 5.0 / 5.4),
            efficiency: spec.param_f64("efficiency", 0.9).clamp(0.1, 1.0),
            own_amps: spec.param_f64("quiescent_ua", 0.0) / 1e6,
            wiring: None,
            running: false,
            vin: None,
            target: None,
            amps: 0.0,
            input_amps: 0.0,
        }
    }
    /// The loop asks for everything there is.
    fn at_the_limit(&self) -> bool {
        let limit = self.vin.map(|v| v * self.duty_max);
        self.target.zip(limit).is_some_and(|(target, limit)| target >= limit)
    }
}

impl Part for Buck {
    fn start(&mut self, ctx: &mut Ctx) {
        // A module has its inductor inside. A bare chip drives it from SW; held at its average voltage and with the
        // loop closed through FB behind the inductor, SW behaves just like the output of a module.
        let output = if ctx.pin("VOUT").is_some() { ctx.soldered_pin("VOUT") } else { ctx.soldered_pin("SW") };
        let (Some(input), Some(output), Some(ground)) = (ctx.soldered_pin("VIN"), output, ctx.soldered_pin("GND")) else {
            return;
        };
        let (feedback, enable) = (ctx.pin("FB"), ctx.pin("EN"));
        ctx.limit_volts(input, -0.3, self.vin_abs);
        for (pin, most) in [(feedback, self.fb_abs), (enable, self.enable.most)] {
            if let Some(pin) = pin {
                ctx.limit_volts(pin, -0.3, most);
            }
        }
        ctx.limit_amps(output, f64::INFINITY);
        if self.vout.1.is_finite() {
            ctx.limit_volts(output, -0.3, self.vout.1 + 1.0); // 7 V absolute maximum for a 6 V module
        }
        let keep_free = ctx.pins_named("DNC");
        let output = Output::new(output, 0.01, self.trip_amps, true);
        self.wiring = Some((BuckPins { input, ground, feedback, enable, keep_free }, output));
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn held_off_by(&self) -> Option<PinId> {
        self.wiring.as_ref().filter(|_| self.enable.high == self.enable.low).and_then(|(pins, _)| pins.enable)
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some((pins, output)) = &mut self.wiring else { return };
        self.vin = ctx.volts(pins.input).zip(ctx.volts(pins.ground)).map(|(i, g)| i - g);
        let lockout = if self.running { self.vin_min - self.uvlo_hysteresis } else { self.vin_min };
        let enabled = self.enable.is_on(ctx, pins.enable, self.vin.is_some_and(|v| v >= lockout));
        self.running = enabled && self.vin.is_some_and(|v| v >= lockout);
        self.target = self.vin.filter(|_| self.running).map(|vin| {
            let limit = vin * self.duty_max;
            let out = ctx.volts(output.pin).unwrap_or(0.0);
            let sensed = pins.feedback.and_then(|pin| ctx.volts(pin)).unwrap_or(0.0);
            if output.mode == Mode::Tripped {
                self.target.unwrap_or(limit).min(limit)
            } else {
                regulated(self.vref, out, sensed, self.target.filter(|_| output.mode == Mode::Holding)).min(limit)
            }
        });
        output.settle(ctx, self.target);
        self.amps = output.amps(ctx);
        let watts = self.amps * ctx.volts(output.pin).unwrap_or(0.0);
        let own = if self.running { self.own_amps } else { 0.0 };
        self.input_amps = self.vin.map_or(0.0, |vin| watts / vin.max(1.0) / self.efficiency) + own;
        ctx.pass_on(pins.input, self.input_amps);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == LOOK_AGAIN {
            self.enable.waited = true;
            self.enable.check(ctx, self.wiring.as_ref().and_then(|(pins, _)| pins.enable));
        } else if token == LowInput::LOOK_AGAIN {
            self.settle(ctx);
            self.low.look_again(ctx, too_low(self.running, self.vin, self.vin_min));
            self.check(ctx);
        } else if self.wiring.as_mut().is_some_and(|(_, output)| output.retry()) {
            self.settle(ctx);
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let straining = self.at_the_limit();
        let Some((pins, output)) = &self.wiring else { return };
        let name = ctx.reference();
        output.check(ctx, self.target.unwrap_or(0.0), pins.input);
        if self.vin.is_some_and(|vin| vin >= self.vin_min) {
            self.enable.check(ctx, pins.enable);
        }
        for pad in pins.keep_free.iter().copied().filter(|p| ctx.pins_connected(*p) > 0).collect::<Vec<_>>() {
            let (label, net) = (ctx.pin_label(pad), ctx.net_name(pad));
            ctx.report(Severity::Error, Kind::Conflict, &[&name, &label], || {
                format!("{label} is connected to {net}, but it goes to internal circuitry and must be left on a pad of its own")
            });
        }
        if let (Some(volts), Mode::Holding, (min, max)) = (ctx.volts(output.pin), output.mode, self.vout)
            && !straining
            && (volts < min - 0.01 || volts > max + 0.01)
        {
            let net = ctx.net_name(output.pin);
            ctx.report(Severity::Error, Kind::Power, &[&name, &net, FEEDBACK], || {
                format!("the divider sets {name} to {volts:.2} V on {net}, but it is made for {min:.1} to {max:.1} V")
            });
        }
        let rated = self.vin_rated.max(self.ratio_min * self.target.unwrap_or(0.0));
        if let Some(vin) = self.vin.filter(|v| self.running && !straining && *v < rated - 0.01) {
            let (input, target) = (ctx.net_name(pins.input), self.target.unwrap_or(0.0));
            ctx.report(Severity::Warning, Kind::Power, &[&name, "its input"], || {
                format!(
                    "{name} needs {rated:.1} V in to hold {target:.2} V under load, but {input} is {vin:.2} V: the output may sag"
                )
            });
        }
        let input = ctx.net_name(pins.input);
        let sensed = pins.feedback.and_then(|pin| ctx.volts(pin));
        let is_low = self.low.is_wrong(ctx, too_low(self.running, self.vin, self.vin_min));
        match self.vin {
            Some(vin) if is_low => {
                let needed = self.vin_min;
                ctx.report(Severity::Error, Kind::Power, &[&name, "its start"], || {
                    format!("{name} stays off: {input} is {vin:.2} V and it starts at {needed:.2} V")
                });
            }
            Some(vin) if straining && output.mode == Mode::Holding => {
                let net = ctx.net_name(output.pin);
                let volts = ctx.volts(output.pin).unwrap_or(0.0);
                if sensed.is_some_and(|v| v > self.vref * 0.3) {
                    ctx.report(Severity::Warning, Kind::Power, &[&name, "its voltage"], || {
                        format!("{name} cannot reach its set voltage from {vin:.2} V in: {net} only gets {volts:.2} V")
                    });
                } else {
                    ctx.report(Severity::Error, Kind::Power, &[&name, &net, FEEDBACK], || {
                        format!(
                            "{name} gets no feedback from {net}, so it runs up to {volts:.1} V and takes everything on {net} with it"
                        )
                    });
                }
            }
            _ => {}
        }
    }
    fn describe(&self) -> Value {
        let mode = self.wiring.as_ref().map_or("unwired".into(), |(_, o)| format!("{:?}", o.mode).to_lowercase());
        json!({ "mode": mode, "volts_in": self.vin, "target": self.target, "amps": self.amps, "input_amps": self.input_amps })
    }
}

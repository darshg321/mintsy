//! Linear and buck regulators.
use board::{Ctx, Ns, Part, PartSpec, PinId, Severity};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    /// Holding the output at its target.
    Holding,
    /// Current limit: the output is wherever the load puts it.
    Limiting,
    /// Switched off until the next retry.
    Tripped,
    /// Something else holds the output higher. Regulators do not sink current.
    Backfed,
}

/// The pass element: holds a voltage, limits its current, never sinks.
pub(crate) struct Output {
    pin: PinId,
    ohms: f64,
    /// Current at which it stops regulating.
    pub trip_amps: f64,
    /// Switches off and retries (hiccup) instead of delivering a constant current into the short.
    hiccup: bool,
    /// Resistance to ground when switched off, if the chip discharges its output.
    discharge: Option<f64>,
    pub mode: Mode,
    /// Starts at one moment in time. A regulator that pulls down its own supply would start and stop forever.
    starts: (Ns, u32),
}

/// More starts than any chain of regulators needs to power up.
const STARTS_MAX: u32 = 8;

impl Output {
    pub fn new(pin: PinId, ohms: f64, trip_amps: f64, hiccup: bool) -> Self {
        Self { pin, ohms, trip_amps, hiccup, discharge: None, mode: Mode::Off, starts: (0, 0) }
    }
    pub fn settle(&mut self, ctx: &mut Ctx, target: Option<f64>) {
        let volts = ctx.volts(self.pin);
        let amps = ctx.amps(self.pin);
        let mode = match (target, self.mode) {
            (_, Mode::Tripped) => Mode::Tripped,
            (None, _) => Mode::Off,
            (Some(_), Mode::Holding) if amps > self.trip_amps => {
                if self.hiccup {
                    Mode::Tripped
                } else {
                    Mode::Limiting
                }
            }
            (Some(_), Mode::Holding) if amps < -1e-3 => Mode::Backfed,
            (Some(target), Mode::Limiting) if volts.is_some_and(|v| v <= target) => Mode::Limiting,
            (Some(target), Mode::Backfed | Mode::Off) if volts.is_some_and(|v| v >= target) => Mode::Backfed,
            (Some(_), before) => {
                if before != Mode::Holding {
                    let (at, count) = self.starts;
                    self.starts = (ctx.now(), if at == ctx.now() { count + 1 } else { 1 });
                }
                if self.starts.1 > STARTS_MAX { Mode::Tripped } else { Mode::Holding }
            }
        };
        if mode == Mode::Tripped && self.mode != Mode::Tripped {
            ctx.after(RETRY_NS, 0);
        }
        self.mode = mode;
        match (self.mode, target, self.discharge) {
            (Mode::Holding, Some(target), _) => ctx.drive(self.pin, target, self.ohms),
            (Mode::Limiting, ..) => ctx.inject(self.pin, self.trip_amps),
            (Mode::Off, _, Some(ohms)) => ctx.drive(self.pin, 0.0, ohms),
            _ => ctx.release(self.pin),
        }
    }
    pub fn amps(&self, ctx: &Ctx) -> f64 {
        // the first pass into a short computes a huge current that never flows
        let flows = matches!(self.mode, Mode::Holding | Mode::Limiting);
        if flows { ctx.amps(self.pin).clamp(0.0, self.trip_amps) } else { 0.0 }
    }
    /// The pause after a trip is over: true if there is something to retry.
    pub fn retry(&mut self) -> bool {
        let tripped = self.mode == Mode::Tripped;
        if tripped {
            (self.mode, self.starts) = (Mode::Off, (0, 0));
        }
        tripped
    }
    pub fn check(&self, ctx: &mut Ctx, target: f64, input: PinId) {
        if self.mode == Mode::Tripped && self.starts.1 > STARTS_MAX {
            let (name, input) = (ctx.reference(), ctx.net_name(input));
            ctx.report(Severity::Error, "supply-too-weak", &[&name, &input], || {
                format!(
                    "{name} starts, pulls its own supply {input} down and stops again, over and over: {input} is fed too weakly"
                )
            });
            return;
        }
        let does = match self.mode {
            Mode::Limiting => format!("is in current limit ({:.1} A)", self.trip_amps),
            Mode::Tripped => format!("switches off at {:.1} A, retries and fails again", self.trip_amps),
            _ => return,
        };
        let (name, net) = (ctx.reference(), ctx.net_name(self.pin));
        let (volts, cause) = (ctx.volts(self.pin).unwrap_or(0.0), ctx.where_current_goes(self.pin));
        ctx.report(Severity::Error, "supply-short", &[&name, &net], || {
            format!(
                "{net} is shorted or overloaded: {name} {does} and only reaches {volts:.2} V instead of {target:.2} V{cause}. \
                 Everything on {net} is off"
            )
        });
    }
}

/// Pause between attempts to start into a short. TPSM84209 datasheet 7.3.13 gives no number; soft start is 5 ms.
const RETRY_NS: Ns = 20_000_000;

struct LdoPins {
    input: PinId,
    ground: PinId,
    enable: Option<PinId>,
    good: Option<PinId>,
}

pub(crate) struct Ldo {
    volts: f64,
    dropout: f64,
    vin_min: f64,
    vin_max: f64,
    /// State of an enable pin that is not connected.
    floating_on: bool,
    trip_amps: f64,
    wiring: Option<(LdoPins, Output)>,
    vin: Option<f64>,
    enabled: bool,
    target: Option<f64>,
    amps: f64,
}

/// LP5912 datasheet 7.5: guaranteed on above 1.3 V, guaranteed off below 0.3 V.
const ENABLE_VOLTS: f64 = 1.3;
const DISABLE_VOLTS: f64 = 0.3;

impl Ldo {
    pub fn new(spec: &PartSpec) -> Self {
        // Defaults from the LP5912 datasheet: 1.6 to 6.5 V in, 180 mV dropout at 500 mA, enable pulled down inside
        // (3 MOhm), current limit 900 mA, 100 ohm output discharge when off.
        Self {
            volts: spec.param_f64("volts", 3.3),
            dropout: spec.param_f64("dropout", 0.18),
            vin_min: spec.param_f64("vin_min", 1.6),
            vin_max: spec.param_f64("vin_max", 6.5),
            floating_on: spec.params.get("en_float").and_then(Value::as_bool).unwrap_or(false),
            trip_amps: spec.param_f64("amps_max", 0.9),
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
        // absolute maximum is half a volt above the recommended range on the LP5912 (7 V)
        for pin in [Some(input), enable].into_iter().flatten() {
            ctx.limit_volts(pin, -0.3, self.vin_max + 0.5);
        }
        ctx.limit_amps(output, f64::INFINITY); // `Output` has its own limit
        let output = Output::new(output, 0.02, self.trip_amps, false);
        self.wiring = Some((LdoPins { input, ground, enable, good }, output));
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some((pins, output)) = &mut self.wiring else { return };
        self.vin = ctx.volts(pins.input).zip(ctx.volts(pins.ground)).map(|(i, g)| i - g);
        self.enabled = pins.enable.is_none_or(|pin| ctx.volts(pin).map_or(self.floating_on, |v| v >= ENABLE_VOLTS));
        let supplied = self.vin.filter(|v| *v >= self.vin_min);
        self.target = supplied.filter(|_| self.enabled).map(|v| self.volts.min(v - self.dropout)).filter(|v| *v > 0.0);
        output.discharge = supplied.map(|_| 100.0);
        output.settle(ctx, self.target);
        let amps = output.amps(ctx);
        if (amps - self.amps).abs() > 1e-3 {
            self.amps = amps;
            ctx.load(pins.input, amps);
        }
        if let Some(good) = pins.good {
            // open drain, released above 94 percent of the nominal voltage
            if self.target.is_some() && ctx.volts(output.pin).is_some_and(|v| v > self.volts * 0.94) {
                ctx.release(good);
            } else if supplied.is_some() {
                ctx.drive(good, 0.0, 50.0);
            }
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        if self.wiring.as_mut().is_some_and(|(_, output)| output.retry()) {
            self.settle(ctx);
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some((pins, output)) = &self.wiring else { return };
        output.check(ctx, self.volts, pins.input);
        let enable = pins.enable.and_then(|pin| ctx.volts(pin)).filter(|v| *v > DISABLE_VOLTS && *v < ENABLE_VOLTS);
        if let (Some(volts), Some(_)) = (enable, self.vin.filter(|v| *v >= self.vin_min)) {
            let name = ctx.reference();
            ctx.report(Severity::Warning, "enable-undefined", &[&name], || {
                format!(
                    "{name} has {volts:.2} V on its enable pin: it is only sure to be on above {ENABLE_VOLTS:.1} V and off below \
                     {DISABLE_VOLTS:.1} V, so some boards will start and others not"
                )
            });
        }
        if let (Some(vin), Some(target)) = (self.vin, self.target)
            && target < self.volts - 0.01
            && output.mode == Mode::Holding
        {
            let (name, net, volts) = (ctx.reference(), ctx.net_name(pins.input), self.volts);
            ctx.report(Severity::Warning, "ldo-dropout", &[&name], || {
                format!("{name} cannot hold {volts:.2} V: its input {net} is only {vin:.2} V, so it delivers {target:.2} V")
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
    vref: f64,
    vin_min: f64,
    vin_max: f64,
    /// Input the maker asks for: at least this, and at least `ratio_min` times the output.
    vin_rated: f64,
    ratio_min: f64,
    /// Output range.
    vout: (f64, f64),
    trip_amps: f64,
    wiring: Option<(BuckPins, Output)>,
    /// Undervoltage lockout and enable both have hysteresis.
    running: bool,
    vin: Option<f64>,
    target: Option<f64>,
    amps: f64,
    input_amps: f64,
}

/// TPSM84209 datasheet 6.5: enable threshold 1.21 V rising, UVLO hysteresis 0.5 V (7.3.3).
const BUCK_ENABLE_VOLTS: f64 = 1.21;
const UVLO_HYSTERESIS: f64 = 0.5;
/// Least input per output volt at which it still regulates with a light load (figure 27: 5.0 V out from 5.4 V).
const DROPOUT_RATIO: f64 = 1.08;
/// Good enough. Must stay above the 200 uV to which the solver keeps a rail and the divider on it in step, or the
/// loop chases a feedback voltage that is not updated any more.
const SETTLED_VOLTS: f64 = 5e-4;

/// Where a converter puts its output next so that its feedback pin sees `vref`. `held` is what it drives now, if it does.
/// Infinite when nothing comes back from the output: then the loop pushes as hard as it can.
pub(crate) fn regulated(vref: f64, out: f64, sensed: f64, held: Option<f64>) -> f64 {
    if out < 0.01 && held.is_none() {
        // not running yet: any voltage will do to measure the divider
        return vref;
    }
    if sensed <= out * 1e-3 {
        return f64::INFINITY;
    }
    // step by what the divider says is missing: exact for a plain divider, converging for any other
    let missing = (vref - sensed) * out / sensed;
    let from = held.unwrap_or(out);
    if missing.abs() < SETTLED_VOLTS { from } else { (from + missing).max(0.0) }
}

impl Buck {
    pub fn new(spec: &PartSpec) -> Self {
        // Defaults from the TPSM84209 datasheet; 4.8 A is its overcurrent threshold. Ranges that differ from chip to
        // chip are only assumed for the module, bare chips have to state them.
        let module = spec.model == "Buck";
        let vin_min = spec.param_f64("vin_min", 4.1);
        Self {
            vref: spec.param_f64("vref", 0.596),
            vin_min,
            vin_max: spec.param_f64("vin_max", 28.0),
            vin_rated: spec.param_f64("vin_rated", if module { 4.5 } else { vin_min }),
            ratio_min: spec.param_f64("ratio_min", if module { 1.3 } else { 1.0 }).max(1.0),
            vout: (
                spec.param_f64("vout_min", if module { 1.2 } else { 0.0 }),
                spec.param_f64("vout_max", if module { 6.0 } else { f64::INFINITY }),
            ),
            trip_amps: spec.param_f64("amps_max", 4.8),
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
        let limit = self.vin.map(|v| v / DROPOUT_RATIO);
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
        ctx.limit_volts(input, -0.3, self.vin_max + 2.0);
        for pin in [feedback, enable].into_iter().flatten() {
            ctx.limit_volts(pin, -0.3, 7.0);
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
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some((pins, output)) = &mut self.wiring else { return };
        self.vin = ctx.volts(pins.input).zip(ctx.volts(pins.ground)).map(|(i, g)| i - g);
        let lockout = if self.running { self.vin_min - UVLO_HYSTERESIS } else { self.vin_min };
        // an internal pull-up switches the module on when EN is left open (7.3.8)
        let enabled = pins.enable.and_then(|pin| ctx.volts(pin)).is_none_or(|v| v >= BUCK_ENABLE_VOLTS);
        self.running = enabled && self.vin.is_some_and(|v| v >= lockout);
        self.target = self.vin.filter(|_| self.running).map(|vin| {
            let limit = vin / DROPOUT_RATIO;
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
        // 91.7 percent efficient at 12 V in, 5 V out, 1 A
        let watts = self.amps * ctx.volts(output.pin).unwrap_or(0.0);
        let input_amps = self.vin.map_or(0.0, |vin| watts / vin.max(1.0) / 0.9);
        if (input_amps - self.input_amps).abs() > 1e-3 {
            self.input_amps = input_amps;
            ctx.load(pins.input, input_amps);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        if self.wiring.as_mut().is_some_and(|(_, output)| output.retry()) {
            self.settle(ctx);
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let straining = self.at_the_limit();
        let Some((pins, output)) = &self.wiring else { return };
        let name = ctx.reference();
        output.check(ctx, self.target.unwrap_or(0.0), pins.input);
        for pad in pins.keep_free.iter().copied().filter(|p| ctx.pins_connected(*p) > 0).collect::<Vec<_>>() {
            let (label, net) = (ctx.pin_label(pad), ctx.net_name(pad));
            ctx.report(Severity::Error, "do-not-connect", &[&name, &label], || {
                format!("{label} is connected to {net}, but it goes to internal circuitry and must be left on a pad of its own")
            });
        }
        if let (Some(volts), Mode::Holding, (min, max)) = (ctx.volts(output.pin), output.mode, self.vout)
            && !straining
            && (volts < min - 0.01 || volts > max + 0.01)
        {
            let net = ctx.net_name(output.pin);
            ctx.report(Severity::Error, "buck-range", &[&name, &net], || {
                format!("the divider sets {name} to {volts:.2} V on {net}, but it is made for {min:.1} to {max:.1} V")
            });
        }
        let rated = self.vin_rated.max(self.ratio_min * self.target.unwrap_or(0.0));
        if let Some(vin) = self.vin.filter(|v| self.running && !straining && *v < rated - 0.01) {
            let (input, target) = (ctx.net_name(pins.input), self.target.unwrap_or(0.0));
            ctx.report(Severity::Warning, "buck-low-input", &[&name], || {
                format!(
                    "{name} needs {rated:.1} V in to hold {target:.2} V under load, but {input} is {vin:.2} V: the output may sag"
                )
            });
        }
        let input = ctx.net_name(pins.input);
        let sensed = pins.feedback.and_then(|pin| ctx.volts(pin));
        match self.vin {
            Some(vin) if !self.running && vin > 0.5 && vin < self.vin_min => {
                let needed = self.vin_min;
                ctx.report(Severity::Error, "undervoltage-lockout", &[&name], || {
                    format!("{name} stays off: {input} is {vin:.2} V and it starts at {needed:.2} V. The battery is too small or too empty")
                });
            }
            Some(vin) if straining && output.mode == Mode::Holding => {
                let net = ctx.net_name(output.pin);
                let volts = ctx.volts(output.pin).unwrap_or(0.0);
                if sensed.is_some_and(|v| v > self.vref * 0.3) {
                    ctx.report(Severity::Warning, "buck-dropout", &[&name], || {
                        format!("{name} cannot reach its set voltage from {vin:.2} V in: {net} only gets {volts:.2} V")
                    });
                } else {
                    ctx.report(Severity::Error, "buck-feedback", &[&name, &net], || {
                        format!(
                            "{name} gets no feedback from {net} (upper divider resistor missing, or FB shorted to ground), so \
                             it runs up to {volts:.1} V and takes everything on {net} with it"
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

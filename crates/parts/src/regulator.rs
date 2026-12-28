//! Linear and buck regulators.
use board::{Ctx, Kind, Part, PartSpec, PinId, Severity};
use kit::output::{Mode, Output, regulated};
use serde_json::{Value, json};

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
    /// What it takes for itself.
    own_amps: f64,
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
        self.amps = output.amps(ctx);
        ctx.pass_on(pins.input, if self.target.is_some() { self.amps + self.own_amps } else { 0.0 });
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
            ctx.report(Severity::Warning, Kind::Level, &[&name], || {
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
            ctx.report(Severity::Warning, Kind::Power, &[&name], || {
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
    /// The most its enable pin survives.
    enable_max: f64,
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
            enable_max: spec.param_f64("en_max", 7.0),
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
        for (pin, max) in [(feedback, 7.0), (enable, self.enable_max)] {
            if let Some(pin) = pin {
                ctx.limit_volts(pin, -0.3, max);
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
        self.input_amps = self.vin.map_or(0.0, |vin| watts / vin.max(1.0) / 0.9);
        ctx.pass_on(pins.input, self.input_amps);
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
            ctx.report(Severity::Error, Kind::Conflict, &[&name, &label], || {
                format!("{label} is connected to {net}, but it goes to internal circuitry and must be left on a pad of its own")
            });
        }
        if let (Some(volts), Mode::Holding, (min, max)) = (ctx.volts(output.pin), output.mode, self.vout)
            && !straining
            && (volts < min - 0.01 || volts > max + 0.01)
        {
            let net = ctx.net_name(output.pin);
            ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
                format!("the divider sets {name} to {volts:.2} V on {net}, but it is made for {min:.1} to {max:.1} V")
            });
        }
        let rated = self.vin_rated.max(self.ratio_min * self.target.unwrap_or(0.0));
        if let Some(vin) = self.vin.filter(|v| self.running && !straining && *v < rated - 0.01) {
            let (input, target) = (ctx.net_name(pins.input), self.target.unwrap_or(0.0));
            ctx.report(Severity::Warning, Kind::Power, &[&name], || {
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
                ctx.report(Severity::Error, Kind::Power, &[&name], || {
                    format!("{name} stays off: {input} is {vin:.2} V and it starts at {needed:.2} V")
                });
            }
            Some(vin) if straining && output.mode == Mode::Holding => {
                let net = ctx.net_name(output.pin);
                let volts = ctx.volts(output.pin).unwrap_or(0.0);
                if sensed.is_some_and(|v| v > self.vref * 0.3) {
                    ctx.report(Severity::Warning, Kind::Power, &[&name], || {
                        format!("{name} cannot reach its set voltage from {vin:.2} V in: {net} only gets {volts:.2} V")
                    });
                } else {
                    ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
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

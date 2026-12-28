//! Drivers that pins alone set up, such as the A4988 and the DRV8825: pins choose the microsteps, and the voltage at the reference input
//! chooses the current. Their data sheets have the same table of currents, which begins at 45 degrees of the field.
use crate::stage::{Pace, Stage};
use board::{Ctx, Kind, Level, Ns, Part, PartSpec, PinId, Severity};
use kit::electrical::{MS, OpenDrain, wired};
use serde_json::{Value, json};
use std::f64::consts::TAU;

// timers
const FLUSH: u32 = 1;
const SLOW: u32 = 2;
const READY: u32 = 3;
const SLOW_NS: Ns = 5 * MS;
const COOLING_NS: Ns = 100 * MS;
/// "The home position is by default common to all step modes": 45 degrees, in parts of a circle of 1024.
const START: i32 = 128;
/// With this voltage behind this resistance the sense resistors are measured at power-on.
const PROBE_VOLTS: f64 = 1.0;
const PROBE_OHMS: f64 = 100.0;
/// More than this at a sense pin is no sense resistor.
const NO_SENSE_OHMS: f64 = 20.0;

#[derive(Default)]
struct Pins {
    step: Option<PinId>,
    dir: Option<PinId>,
    enable: Option<PinId>,
    modes: [Option<PinId>; 3],
    reset: Option<PinId>,
    sleep: Option<PinId>,
    /// Reference of each coil. Some chips have one for both.
    vref: [Option<PinId>; 2],
    sense: [Option<PinId>; 2],
}

pub struct StepDriver {
    motor_volts: f64,
    motor_volts_abs: f64,
    logic_volts: [f64; 2],
    /// Low below the first, high above the second: volts, or shares of the logic supply.
    levels: [f64; 2],
    /// The current in amperes is the reference voltage divided by this and by the sense resistor.
    gain: f64,
    vref_max: f64,
    /// Microsteps by the three pins, the first of them lowest.
    microsteps: Vec<f64>,
    pull_ohms: f64,
    shutdown: [f64; 2],
    pins: Pins,
    fault: OpenDrain,
    home: OpenDrain,
    stage: Stage,
    pace: Pace,
    sense_ohms: [f64; 2],
    ready: bool,
    /// Place of the field.
    place: i32,
    steps: u64,
}

impl StepDriver {
    pub fn new(spec: &PartSpec) -> Self {
        let list = |key: &str| -> Vec<f64> {
            spec.params.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64).collect()
        };
        let pair = |key: &str, otherwise: [f64; 2]| list(key).try_into().unwrap_or(otherwise);
        let motor_volts = pair("supply_vm", [8.0, 35.0]);
        let shutdown = spec.param_f64("shutdown_c", 165.0);
        Self {
            motor_volts: motor_volts[0],
            motor_volts_abs: spec.param_f64("motor_volts_abs", 35.0),
            logic_volts: pair("supply_vdd", [3.0, 5.5]),
            levels: pair("input_levels", [0.3, 0.7]),
            gain: spec.param_f64("reference_gain", 8.0).max(0.1),
            vref_max: spec.param_f64("vref_max", 4.0),
            microsteps: list("microsteps"),
            pull_ohms: spec.param_f64("pull_down_ohms", 100e3),
            shutdown: [shutdown, shutdown - spec.param_f64("shutdown_hysteresis_c", 15.0)],
            pins: Pins::default(),
            fault: OpenDrain::default(),
            home: OpenDrain::default(),
            stage: Stage::new(spec, motor_volts[1]),
            pace: Pace::default(),
            sense_ohms: [f64::INFINITY; 2],
            ready: false,
            place: START,
            steps: 0,
        }
    }
    fn is(ctx: &Ctx, pin: Option<PinId>, level: Level) -> bool {
        pin.is_some_and(|pin| ctx.level(pin) == level)
    }
    fn is_enabled(&self, ctx: &Ctx) -> bool {
        self.ready
            && !self.stage.too_hot
            && self.stage.fault.is_none()
            && !Self::is(ctx, self.pins.enable, Level::High)
            && !self.is_reset(ctx)
    }
    /// RESET or SLEEP is low.
    fn is_reset(&self, ctx: &Ctx) -> bool {
        Self::is(ctx, self.pins.reset, Level::Low) || Self::is(ctx, self.pins.sleep, Level::Low)
    }
    fn step_width(&self, ctx: &Ctx) -> i32 {
        let choice = (0..3).filter(|at| Self::is(ctx, self.pins.modes[*at], Level::High)).fold(0, |sum, at| sum | 1 << at);
        (256.0 / self.microsteps.get(choice).copied().unwrap_or(1.0).max(1.0)) as i32
    }
    /// What the pins say each coil shall get at the most.
    fn full_amps(&self, ctx: &Ctx) -> [f64; 2] {
        [0, 1].map(|coil: usize| {
            let vref = self.pins.vref[coil].or(self.pins.vref[0]).and_then(|pin| ctx.volts(pin)).unwrap_or(0.0);
            let ohms = self.sense_ohms[coil];
            if ohms < NO_SENSE_OHMS { vref.clamp(0.0, self.vref_max) / self.gain / ohms.max(1e-3) } else { 0.0 }
        })
    }
    fn apply(&mut self, ctx: &mut Ctx) {
        self.pace.done(ctx.now());
        let full = self.full_amps(ctx);
        let (sine, cosine) = (f64::from(self.place) * TAU / 1024.0).sin_cos();
        self.stage.output.set(ctx, [full[0] * cosine, full[1] * sine]);
    }
    fn switch(&mut self, ctx: &mut Ctx) {
        if self.is_reset(ctx) {
            // "Forces the translator to the home state", and a latched fault ends
            (self.place, self.stage.fault) = (START, None);
        }
        let (on, was) = (self.is_enabled(ctx), self.stage.is_on());
        if on {
            self.apply(ctx);
        } else if was {
            self.stage.digest(ctx);
            self.stage.off(ctx);
        }
        if on && !was {
            ctx.cancel(SLOW);
            ctx.after(SLOW_NS, SLOW);
        }
        self.show(ctx);
    }
    fn show(&mut self, ctx: &mut Ctx) {
        self.fault.set(ctx, self.stage.fault.is_some() || self.stage.too_hot);
        self.home.set(ctx, self.place == START);
    }
    fn look_around(&mut self, ctx: &mut Ctx) {
        self.stage.digest(ctx);
        self.stage.look(ctx, self.shutdown);
        self.switch(ctx);
        ctx.cancel(SLOW);
        if self.stage.is_on() {
            ctx.after(SLOW_NS, SLOW);
        } else {
            self.stage.heat.take(ctx.now(), 0.0);
            if self.stage.heat.last() > 26.0 {
                ctx.after(COOLING_NS, SLOW);
            }
        }
    }
    fn begin(&mut self, ctx: &mut Ctx) {
        for (ohms, pin) in self.sense_ohms.iter_mut().zip(self.pins.sense) {
            let Some(pin) = pin else { continue };
            let volts = ctx.volts(pin).unwrap_or(PROBE_VOLTS);
            *ohms = PROBE_OHMS * volts / (PROBE_VOLTS - volts).max(1e-9);
            ctx.release(pin);
        }
        let name = ctx.reference();
        if self.sense_ohms.iter().any(|ohms| *ohms >= NO_SENSE_OHMS) {
            ctx.report(Severity::Error, Kind::Silent, &[&name], || {
                format!("{name} cannot drive a motor: from one of its sense pins no way of a few ohms or less leads to ground")
            });
        }
        for pin in [self.pins.reset, self.pins.sleep, self.pins.enable, self.pins.step].into_iter().flatten() {
            if ctx.level(pin) == Level::Floating && ctx.pins_connected(pin) == 0 {
                let label = ctx.pin_label(pin);
                ctx.report(Severity::Warning, Kind::Level, &[&label], || {
                    format!("nothing holds {label}, so {name} may or may not run its motor")
                });
            }
        }
        self.stage.output.sense_ohms = self.sense_ohms.iter().copied().fold(0.0, f64::max).min(NO_SENSE_OHMS);
        self.ready = true;
        self.switch(ctx);
    }
}

impl Part for StepDriver {
    fn start(&mut self, ctx: &mut Ctx) {
        let pin = |ctx: &Ctx, name: &str| wired(ctx, name);
        self.pins = Pins {
            step: pin(ctx, "STEP"),
            dir: pin(ctx, "DIR"),
            enable: pin(ctx, "ENABLE"),
            modes: ["MS1", "MS2", "MS3"].map(|name| pin(ctx, name)),
            reset: pin(ctx, "RESET"),
            sleep: pin(ctx, "SLEEP"),
            vref: [pin(ctx, "VREF"), pin(ctx, "VREF2")],
            sense: [pin(ctx, "SENSE1"), pin(ctx, "SENSE2")],
        };
        (self.fault, self.home) = (OpenDrain::new(ctx, "FAULT"), OpenDrain::new(ctx, "HOME"));
        let supply = pin(ctx, "VM");
        self.stage.start(ctx, supply, [["OUT1A", "OUT1B"], ["OUT2A", "OUT2B"]], self.motor_volts_abs);
        let Some((supply, ground)) = supply.zip(ctx.soldered_pin("GND")) else { return };
        ctx.require_power(supply, ground, self.motor_volts, self.motor_volts_abs);
        if let Some(logic) = pin(ctx, "VDD") {
            ctx.require_power(logic, ground, self.logic_volts[0], self.logic_volts[1]);
        }
        let Pins { step, dir, enable, modes, reset, sleep, .. } = self.pins;
        for pin in [step, dir, modes[0], modes[1], modes[2], enable, reset, sleep].into_iter().flatten() {
            ctx.logic_only(pin);
        }
        for pin in modes.into_iter().flatten() {
            ctx.pull(pin, ground, self.pull_ohms);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        for token in [FLUSH, SLOW, READY] {
            ctx.cancel(token);
        }
        self.stage.power(ctx, on);
        (self.pace, self.place, self.ready) = (Pace::default(), START, false);
        if !on {
            return;
        }
        let logic = wired(ctx, "VDD").and_then(|pin| ctx.volts(pin));
        let share = if self.levels[1] < 1.0 { logic.unwrap_or(3.3) } else { 1.0 };
        ctx.set_io(logic.unwrap_or(3.3), self.levels[0] * share, self.levels[1] * share);
        for pin in self.pins.sense.into_iter().flatten() {
            ctx.drive(pin, PROBE_VOLTS, PROBE_OHMS);
        }
        ctx.after(MS / 10, READY);
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        let pin = Some(pin);
        if pin == self.pins.step {
            // "remain active, independent of the ENABLE input state": A4988 data sheet, page 10
            if level == Level::High && self.ready && !self.is_reset(ctx) {
                let width = self.step_width(ctx);
                // from the middle of a finer step to the nearest of these
                let place = if width >= 256 { (self.place - START).div_euclid(256) * 256 + START } else { self.place };
                let entries = if Self::is(ctx, self.pins.dir, Level::High) { width } else { -width };
                self.place = (place + entries).rem_euclid(1024);
                self.steps += 1;
                if self.stage.is_on() && self.pace.step(ctx, entries, FLUSH) {
                    self.apply(ctx);
                }
                self.home.set(ctx, self.place == START);
            }
        } else if [self.pins.enable, self.pins.reset, self.pins.sleep].contains(&pin) {
            self.switch(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        match token {
            _ if !ctx.powered() => {}
            FLUSH if self.pace.due() && self.is_enabled(ctx) => self.apply(ctx),
            SLOW => self.look_around(ctx),
            READY => self.begin(ctx),
            _ => {}
        }
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.stage.output.settle(ctx);
    }
    fn describe(&self) -> Value {
        let mut state = self.stage.describe();
        state["microstep"] = json!(self.place);
        state["steps"] = json!(self.steps);
        state
    }
}

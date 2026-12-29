//! `Boost`: step-up converters, with their rectifier inside (a VOUT pin) or as a diode at SW. With `steps_down` one that holds its
//! output from inputs above it as well: a buck-boost converter.
use crate::regulator::{FEEDBACK, LowInput};
use board::{Ctx, Kind, Ns, Part, PartSpec, PinId, Severity};
use kit::electrical::{Consumer, rounded, wired};
use kit::output::{Mode, Output, regulated};
use library::Figures;
use serde_json::{Value, json};

struct Pins {
    input: PinId,
    switch: PinId,
    ground: PinId,
    feedback: Option<PinId>,
    enable: Option<PinId>,
    /// Where the output voltage appears: its own pin, or the far side of the rectifier.
    out: PinId,
    /// The rectifier is a diode on the board.
    diode: bool,
}

pub(crate) struct Boost {
    low: LowInput,
    /// Reference at FB, or 0 for a fixed output of `volts`.
    vref: f64,
    volts: f64,
    start_volts: f64,
    stop_volts: f64,
    out_max: f64,
    /// Voltages that destroy the pins at the input and the output.
    vin_abs: f64,
    out_abs: f64,
    enable_volts: f64,
    floating_on: bool,
    /// Current limit of the switch, and into an output that is shorted.
    switch_amps: f64,
    short_amps: f64,
    /// Switches itself on fully when the input is higher than the output should be.
    pass_through: bool,
    pass_ohms: f64,
    /// Four switches around the coil: neither of its ends is at the input.
    steps_down: bool,
    efficiency: f64,
    idle_amps: f64,
    /// Soft start. After a breakdown it takes this long before the output is back.
    start_up: Ns,
    pins: Option<Pins>,
    output: Option<Output>,
    path: Option<board::Branch>,
    supply: Consumer,
    coil: Consumer,
    running: bool,
    /// It has gone off and may not start again yet.
    resting: bool,
    /// When it went off last, and how often at that moment.
    stops: (Ns, u32),
    passing: bool,
    vin: Option<f64>,
    target: Option<f64>,
    amps: f64,
}

/// While it regulates, a converter that can pass its input through starts to do so when the output is 1 percent too high,
/// and goes back to switching 3 percent below its target (TPS61023 data sheet 7.3.5).
const PASS_FROM: f64 = 1.01;
const PASS_UNTIL: f64 = 0.97;

/// Timer token; `Output` has 0.
const REST: u32 = 1;
const STOPS_MAX: u32 = 4;

impl Boost {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::of(&spec.model, &spec.params);
        let or = |key: &str, fallback: f64| spec.param_f64(key, fallback);
        let start_volts = figures.number("vin_min");
        Self {
            low: LowInput::default(),
            vref: or("vref", 0.0),
            volts: or("volts", 0.0),
            start_volts,
            stop_volts: or("vin_stop", start_volts - 0.1),
            out_max: figures.number("out_max"),
            vin_abs: or("vin_abs", figures.number("vin_max") * 1.1 + 0.5),
            out_abs: or("out_abs", figures.number("out_max") * 1.1 + 0.5),
            enable_volts: or("enable_volts", 1.2),
            floating_on: spec.params.get("en_float").and_then(Value::as_bool).unwrap_or(false),
            switch_amps: figures.number("switch_amps"),
            short_amps: or("short_amps", 0.0),
            pass_through: spec.params.get("pass_through").and_then(Value::as_bool).unwrap_or(false),
            steps_down: spec.params.get("steps_down").and_then(Value::as_bool).unwrap_or(false),
            pass_ohms: or("pass_ohms", 0.1).max(1e-3),
            efficiency: or("efficiency", 0.9).clamp(0.1, 1.0),
            idle_amps: or("idle_amps", 0.0),
            start_up: (or("start_us", 1000.0) * 1e3) as Ns,
            pins: None,
            output: None,
            path: None,
            supply: Consumer::default(),
            coil: Consumer::default(),
            running: false,
            resting: false,
            stops: (0, 0),
            passing: false,
            vin: None,
            target: None,
            amps: 0.0,
        }
    }
}

/// The load has pulled the input down until the converter switched off. It starts again and again.
#[cold]
fn broke_down(ctx: &mut Ctx, pins: &Pins, least: f64) {
    let (name, input, net) = (ctx.reference(), ctx.net_name(pins.input), ctx.net_name(pins.out));
    ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
        format!(
            "{net} breaks down: what hangs on it draws more than comes in at {input}, which falls below the {least:.1} V that \
             {name} needs. {name} switches off, starts again and breaks down again, and everything on {net} restarts with it"
        )
    });
}

impl Part for Boost {
    fn start(&mut self, ctx: &mut Ctx) {
        let [Some(switch), Some(ground)] = ["SW", "GND"].map(|name| wired(ctx, name)) else { return };
        let [input, own, feedback, enable] = ["VIN", "VOUT", "FB", "EN"].map(|name| wired(ctx, name));
        // chips with three pins take their own supply from the coil
        let input = input.unwrap_or(switch);
        let switch = if self.steps_down { input } else { switch };
        let Some(out) = own.or_else(|| ctx.behind(switch, "Diode", "A", "K")) else { return };
        for pin in [Some(input), enable, feedback].into_iter().flatten() {
            ctx.limit_volts(pin, -0.3, self.vin_abs);
        }
        if let Some(own) = own {
            ctx.limit_volts(own, -0.3, self.out_abs);
            ctx.limit_amps(own, f64::INFINITY); // `Output` has its own limit
            if self.pass_through {
                self.path = Some(ctx.branch(switch, own));
            }
        }
        self.output = Some(Output::new(out, 0.01, self.switch_amps, false));
        self.supply = Consumer::new(Some(input));
        self.coil = Consumer::new(Some(switch));
        self.pins = Some(Pins { input, switch, ground, feedback, enable, out, diode: own.is_none() });
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let (Some(pins), Some(output)) = (&self.pins, &mut self.output) else { return };
        self.vin = ctx.volts(pins.input).zip(ctx.volts(pins.ground)).map(|(input, ground)| input - ground);
        let enabled = pins.enable.is_none_or(|pin| ctx.volts(pin).map_or(self.floating_on, |volts| volts >= self.enable_volts));
        let least = if self.running { self.stop_volts } else { self.start_volts };
        let was = std::mem::replace(&mut self.running, false);
        self.running = !self.resting && enabled && self.vin.is_some_and(|volts| volts >= least);
        if was && !self.running {
            let now = ctx.now();
            self.stops = (now, if self.stops.0 == now { self.stops.1 + 1 } else { 1 });
        }
        // While the voltages of one moment are being worked out the input may be gone for a pass or two, as when one supply
        // takes over from another. Going off again and again is a load that it cannot carry.
        if was && !self.running && self.stops.1 > STOPS_MAX {
            self.resting = true;
            ctx.after(self.start_up, REST);
            // an enable pin on the input goes with it, and mostly earlier
            let on_input = pins.enable.is_some_and(|pin| ctx.net_name(pin) == ctx.net_name(pins.input));
            if self.amps > 0.05 && (enabled || on_input) {
                broke_down(ctx, pins, if enabled { self.stop_volts } else { self.enable_volts });
            }
        }
        // the coil brings the current; without it nothing is there to switch
        let coil = ctx.volts(pins.switch).filter(|volts| *volts > 0.0 && self.running);
        let out = ctx.volts(pins.out).unwrap_or(0.0);
        let wanted = coil.map(|_| {
            let sensed = pins.feedback.and_then(|pin| ctx.volts(pin)).unwrap_or(0.0);
            let held = self.target.filter(|_| output.mode == Mode::Holding && !self.passing);
            let volts = if self.vref > 0.0 { regulated(self.vref, out, sensed, held) } else { self.volts };
            volts.min(self.out_max)
        });
        self.target = wanted;
        let (coil, wanted) = (coil.unwrap_or(0.0), wanted.unwrap_or(0.0));
        // a converter does not step down: its rectifier conducts as soon as the input is above the output
        let drop = if pins.diode { 0.35 } else { 0.0 };
        self.passing = match self.passing {
            _ if wanted == 0.0 || self.steps_down => false,
            true => coil - drop > wanted * PASS_UNTIL,
            false => coil - drop > wanted * PASS_FROM,
        };
        if let Some(path) = self.path {
            if self.passing {
                ctx.close_branch(path, self.pass_ohms, 0.0);
            } else {
                ctx.open_branch(path);
            }
        }
        // the switch current times the share of the time in which it reaches the output, equations 1 and 2 there
        let limit = self.switch_amps * (coil * self.efficiency / out.max(0.5)).clamp(0.0, 1.0);
        output.trip_amps = match output.mode {
            Mode::Limiting if out < 0.4 && self.short_amps > 0.0 => self.short_amps,
            // the limit goes up as the output goes down, and the other way round: meet in the middle
            Mode::Limiting => (output.trip_amps * limit).sqrt(),
            _ => limit,
        };
        output.settle(ctx, self.target.filter(|_| !self.passing));
        self.amps = output.amps(ctx);
        let watts = self.amps * out / self.efficiency;
        self.coil.set(ctx, if self.running && !self.passing { watts / coil.max(0.3) } else { 0.0 });
        self.supply.set(ctx, if self.running { self.idle_amps } else { 0.0 });
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == REST {
            self.resting = false;
            self.settle(ctx);
        } else if token == LowInput::LOOK_AGAIN {
            self.settle(ctx);
            self.low.look_again(ctx, self.vin.filter(|volts| !self.running && *volts > 0.5 && *volts < self.start_volts));
            self.check(ctx);
        } else if self.output.as_mut().is_some_and(Output::retry) {
            self.settle(ctx);
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let (Some(pins), Some(output)) = (&self.pins, &self.output) else { return };
        let name = ctx.reference();
        let (input, net) = (ctx.net_name(pins.input), ctx.net_name(pins.out));
        output.check(ctx, self.target.unwrap_or(0.0), pins.input);
        let low = self.vin.filter(|volts| !self.running && *volts > 0.5 && *volts < self.start_volts);
        if let (Some(vin), true) = (low, self.low.is_wrong(ctx, low)) {
            let needed = self.start_volts;
            ctx.report(Severity::Error, Kind::Power, &[&name], || {
                format!("{name} stays off: {input} is {vin:.2} V and it starts at {needed:.2} V")
            });
        }
        let sensed = pins.feedback.and_then(|pin| ctx.volts(pin)).unwrap_or(0.0);
        let runaway = self.vref > 0.0 && self.target.is_some_and(|volts| volts >= self.out_max) && output.mode == Mode::Holding;
        if runaway && sensed < self.vref * 0.99 {
            let volts = self.out_max;
            ctx.report(Severity::Error, Kind::Power, &[&name, &net, FEEDBACK], || {
                format!("{net} goes up to the limit of {name}, {volts:.1} V, because of what arrives at its feedback pin")
            });
        }
        if self.passing && self.target.is_some_and(|wanted| ctx.volts(pins.out).is_some_and(|out| out > wanted * 1.05)) {
            let (out, wanted) = (ctx.volts(pins.out).unwrap_or(0.0), self.target.unwrap_or(0.0));
            ctx.report(Severity::Warning, Kind::Power, &[&name, &net, "its input"], || {
                format!("{input} is higher than the {wanted:.2} V that {name} is set to, and a boost converter cannot step down: {net} is at {out:.2} V")
            });
        }
    }
    fn describe(&self) -> Value {
        let mode = match &self.output {
            None => "unwired".to_owned(),
            Some(_) if self.passing => "pass-through".to_owned(),
            Some(output) => format!("{:?}", output.mode).to_lowercase(),
        };
        json!({
            "mode": mode, "volts_in": self.vin.map(rounded), "target": self.target.map(rounded), "amps": rounded(self.amps),
            "coil_amps": rounded(self.coil.amps()),
            "leaves_out": "ripple, soft start, light-load modes, losses beyond a fixed efficiency",
        })
    }
}

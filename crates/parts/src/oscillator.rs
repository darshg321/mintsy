//! Clock modules: a crystal with its amplifier in one can. They send a square wave for as long as they have their supply.
use board::{Clock, Ctx, Level, Ns, Part, PartSpec, PinId};
use serde_json::{Value, json};

const STARTED: u32 = 0;

/// `Oscillator`: VDD, GND, OUT and perhaps OE. That one has a pull-up inside, so it runs when nobody holds the pin.
pub(crate) struct Oscillator {
    hz: f64,
    start: Ns,
    /// Supplies it works with.
    volts: (f64, f64),
    supply: Option<PinId>,
    out: Option<PinId>,
    enable: Option<PinId>,
    /// The start-up time is running.
    starting: bool,
    running: bool,
}

impl Oscillator {
    pub fn new(spec: &PartSpec) -> Self {
        Self {
            hz: spec.param_f64("hz", 0.0),
            start: (spec.param_f64("start_ms", 5.0).max(0.0) * 1e6) as Ns,
            volts: (spec.param_f64("vin_min", 1.62), spec.param_f64("vin_max", 3.63)),
            supply: None,
            out: None,
            enable: None,
            starting: false,
            running: false,
        }
    }
    fn look(&mut self, ctx: &mut Ctx) {
        let Some(out) = self.out else { return };
        let enabled = self.enable.is_none_or(|pin| ctx.level(pin) != Level::Low);
        let wanted = self.hz >= 1.0 && ctx.powered() && enabled;
        if wanted && !self.running && !self.starting {
            self.starting = true;
            ctx.after(self.start, STARTED);
        } else if !wanted && (self.running || self.starting) {
            ctx.cancel(STARTED);
            (self.starting, self.running) = (false, false);
            ctx.release(out);
        }
    }
}

impl Part for Oscillator {
    fn start(&mut self, ctx: &mut Ctx) {
        self.out = ctx.soldered_pin("OUT");
        self.enable = ctx.pin("OE").filter(|pin| ctx.is_soldered(*pin));
        self.supply = ctx.soldered_pin("VDD");
        if let (Some(supply), Some(ground)) = (self.supply, ctx.soldered_pin("GND")) {
            ctx.require_power(supply, ground, self.volts.0, self.volts.1);
        }
        self.look(ctx);
    }
    fn on_power(&mut self, ctx: &mut Ctx, _on: bool) {
        self.look(ctx);
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: Level) {
        if Some(pin) == self.enable {
            self.look(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        let (true, Some(out)) = (self.starting, self.out) else { return };
        (self.starting, self.running) = (false, true);
        // the output swings as far as the supply
        let volts = self.supply.and_then(|pin| ctx.volts(pin)).unwrap_or(self.volts.1);
        ctx.set_io(volts, volts * 0.3, volts * 0.7);
        ctx.send_clock(out, Clock { start: ctx.now(), rising: true, hertz: self.hz.round() as u32, divider: 1 });
    }
    fn describe(&self) -> Value {
        json!({ "running": self.running, "hz": self.hz })
    }
}

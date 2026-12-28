//! A fan with a direct-current motor: it turns as fast as the voltage says, and may tell its speed.
use board::{Branch, Ctx, Ns, Part, PartSpec, PinId, Setting};
use kit::electrical::{MS, flag, rounded};
use serde_json::{Value, json};

const TICK: u32 = 1;
const PULSE: u32 = 2;
const TICK_NS: Ns = 20 * MS;
/// Below this share of its voltage a fan does not start.
const STARTS: f64 = 0.3;
/// Time constant of getting up to speed, in seconds.
const SPIN_S: f64 = 0.4;
/// "Two pulses per revolution" is what nearly all fans with a third wire give.
const PULSES: f64 = 2.0;

/// The electrical and turning part, for a fan of its own and for one that sits on something hot.
pub struct Blower {
    volts: f64,
    amps: f64,
    pub rpm_full: f64,
    branch: Option<Branch>,
    pins: Option<[PinId; 2]>,
    pub blocked: bool,
    /// Share of the full speed.
    pub speed: f64,
    /// Drive now, and its sum over time since the last look: a fan is often switched on and off some hundred times a second.
    now: f64,
    sum: f64,
    since: Ns,
    counted: Ns,
}

impl Blower {
    pub fn new(spec: &PartSpec, prefix: &str) -> Self {
        let figure = |key: &str, otherwise: f64| spec.param_f64(&format!("{prefix}{key}"), otherwise);
        Self {
            volts: figure("volts", 24.0).max(1.0),
            amps: figure("amps", 0.1).max(1e-3),
            rpm_full: figure("rpm", 6000.0),
            branch: None,
            pins: None,
            blocked: false,
            speed: 0.0,
            now: 0.0,
            sum: 0.0,
            since: 0,
            counted: 0,
        }
    }
    pub fn start(&mut self, ctx: &mut Ctx, names: [&str; 2]) {
        let [plus, minus] = names.map(|name| ctx.soldered_pin(name));
        self.pins = plus.zip(minus).map(|(plus, minus)| [plus, minus]);
        self.branch = self.pins.map(|[plus, minus]| ctx.branch(plus, minus));
        if let Some(branch) = self.branch {
            ctx.close_branch(branch, self.volts / self.amps, 0.0);
        }
    }
    /// Share of its rated voltage that it gets. Backwards it does not turn.
    pub fn drive(&self, ctx: &Ctx) -> f64 {
        let across = self.pins.and_then(|[plus, minus]| Some(ctx.volts(plus)? - ctx.volts(minus)?));
        (across.unwrap_or(0.0) / self.volts).clamp(0.0, 1.5)
    }
    /// Its voltage may have changed.
    pub fn count(&mut self, ctx: &Ctx) {
        let now = ctx.now();
        self.sum += self.now * (now - std::mem::replace(&mut self.counted, now)) as f64;
        self.now = self.drive(ctx);
    }
    /// Time passes. True while it turns or is about to.
    pub fn turn(&mut self, ctx: &Ctx, seconds: f64) -> bool {
        self.count(ctx);
        let passed = (ctx.now() - std::mem::replace(&mut self.since, ctx.now())) as f64;
        let sum = std::mem::take(&mut self.sum);
        let drive = if passed > 0.0 { sum / passed } else { self.now };
        let wanted = if self.blocked || drive < STARTS { 0.0 } else { drive };
        self.speed = wanted + (self.speed - wanted) * (-seconds / SPIN_S).exp();
        if wanted == 0.0 && self.speed < 0.01 {
            self.speed = 0.0;
        }
        self.speed > 0.0
    }
    pub fn rpm(&self) -> f64 {
        (self.speed * self.rpm_full).round()
    }
}

pub struct Fan {
    blower: Blower,
    tacho: Option<PinId>,
    low: bool,
    running: bool,
    last: Ns,
    pulsing: bool,
}

impl Fan {
    pub fn new(spec: &PartSpec) -> Self {
        Self { blower: Blower::new(spec, ""), tacho: None, low: false, running: false, last: 0, pulsing: false }
    }
    fn wake(&mut self, ctx: &mut Ctx) {
        if !std::mem::replace(&mut self.running, true) {
            self.last = ctx.now();
            ctx.after(TICK_NS, TICK);
        }
    }
}

impl Part for Fan {
    fn start(&mut self, ctx: &mut Ctx) {
        self.blower.start(ctx, ["PLUS", "MINUS"]);
        self.tacho = ctx.soldered_pin("TACHO");
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.blower.count(ctx);
        if self.blower.drive(ctx) > STARTS {
            self.wake(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == PULSE {
            // an open collector: somebody has to pull the wire up
            self.pulsing = self.blower.speed > 0.05;
            let Some(pin) = self.tacho else { return };
            self.low = self.pulsing && !self.low;
            if self.low {
                ctx.drive(pin, 0.0, 50.0);
            } else {
                ctx.release(pin);
            }
            if self.pulsing {
                let hz = self.blower.speed * self.blower.rpm_full / 60.0 * PULSES;
                ctx.after((0.5e9 / hz.max(0.1)) as Ns, PULSE);
            }
            return;
        }
        let now = ctx.now();
        let seconds = (now - std::mem::replace(&mut self.last, now)) as f64 * 1e-9;
        self.running = self.blower.turn(ctx, seconds) || self.blower.drive(ctx) > STARTS;
        if self.running {
            ctx.after(TICK_NS, TICK);
            if self.tacho.is_some() && !std::mem::replace(&mut self.pulsing, true) {
                ctx.after(MS, PULSE);
            }
        }
    }
    fn describe(&self) -> Value {
        json!({ "rpm": self.blower.rpm(), "speed": rounded(self.blower.speed), "blocked": self.blower.blocked })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("blocked", "Blocked")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        if key != "blocked" {
            return Err(format!("no setting named {key}"));
        }
        self.blower.blocked = flag(key, value)?;
        self.wake(ctx);
        Ok(())
    }
}

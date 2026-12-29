//! What the drivers have in common behind their inputs: the bridges, how hot they get, what they take from the motor supply, and what
//! makes them switch themselves off.
use crate::heat::Heat;
use crate::output::{Output, Short, Work};
use board::{Ctx, Kind, Ns, PartSpec, PinId, Severity};
use kit::electrical::{MS, rounded};
use serde_json::{Value, json};

/// The coil currents are brought up to date when the field has turned by a 32nd of its circle, but not more often than this. The
/// circle has 1024 parts here, which are four full steps.
const TURNED: i32 = 32;
const SHORTEST: Ns = 100_000;
/// And at the latest after this time.
pub const LATEST: Ns = 400_000;
/// The supply hears of a new current so often, and when it has changed by this share.
const SUPPLY_NS: Ns = 10 * MS;
const SUPPLY_SHARE: f64 = 0.03;
/// It looks after heat and shorts so often while it is on, and while it cools down.
const SLOW_NS: Ns = 5 * MS;
const COOLING_NS: Ns = 100 * MS;
/// With this voltage behind this resistance the sense resistors are measured at power-on.
const PROBE_VOLTS: f64 = 1.0;
const PROBE_OHMS: f64 = 100.0;
/// More than this at a sense pin is no sense resistor.
pub const NO_SENSE_OHMS: f64 = 20.0;

/// Decides when steps reach the coils, so that a fast motor does not cost a solution of the circuit for each.
#[derive(Default)]
pub struct Pace {
    /// How far the field has turned since the coils were last brought up to date, and when that was.
    turned: i32,
    at: Ns,
    waiting: bool,
}

impl Pace {
    /// One more step. True when it is time; otherwise a timer with this token is on its way.
    pub fn step(&mut self, ctx: &mut Ctx, entries: i32, token: u32) -> bool {
        self.turned = self.turned.wrapping_add(entries);
        let turned = self.turned.abs() >= TURNED;
        if turned && ctx.now() >= self.at + SHORTEST {
            return true;
        }
        if !std::mem::replace(&mut self.waiting, true) {
            ctx.after(if turned { SHORTEST } else { LATEST }, token);
        }
        false
    }
    /// That timer. True if there is something to bring up to date.
    pub fn due(&mut self) -> bool {
        self.waiting = false;
        self.turned != 0
    }
    pub fn done(&mut self, now: Ns) {
        (self.turned, self.at) = (0, now);
    }
}

pub struct Stage {
    pub output: Output,
    pub heat: Heat,
    supply: Option<PinId>,
    amps_peak: f64,
    /// It is made for this much, and survives more.
    volts_max: f64,
    idle_amps: f64,
    /// Why it has switched itself off.
    pub fault: Option<(usize, Short)>,
    pub too_hot: bool,
    drawn: f64,
    drawn_at: Ns,
}

impl Stage {
    /// `volts_max` is the highest motor supply that it is made for.
    pub fn new(spec: &PartSpec, volts_max: f64) -> Self {
        Self {
            output: Output::new(spec.param_f64("rds_on_low", 0.2) + spec.param_f64("rds_on_high", 0.2)),
            heat: Heat::new(spec),
            supply: None,
            amps_peak: spec.param_f64("amps_peak", 2.0),
            volts_max,
            idle_amps: spec.param_f64("idle_ma", 5.0) / 1e3,
            fault: None,
            too_hot: false,
            drawn: 0.0,
            drawn_at: 0,
        }
    }
    /// In `start`: the motor supply, both coils, and the voltage that destroys them.
    pub fn start(&mut self, ctx: &mut Ctx, supply: Option<PinId>, coils: [[&str; 2]; 2], volts_abs: f64) {
        self.supply = supply;
        self.output.start(ctx, supply, coils);
        for pin in self.output.pins().collect::<Vec<_>>() {
            ctx.feeds_itself(pin);
            // before it counts as a short
            ctx.limit_amps(pin, self.amps_peak * 1.5);
            ctx.limit_volts(pin, -1.0, volts_abs);
        }
    }
    pub fn power(&mut self, ctx: &mut Ctx, on: bool) {
        self.output.forget();
        (self.fault, self.too_hot, self.drawn, self.drawn_at) = (None, false, 0.0, ctx.now());
        if on {
            self.rest(ctx);
        }
    }
    /// After power-on: `measure_sense` reads a moment later what this shows.
    pub fn probe_sense(ctx: &mut Ctx, pins: [Option<PinId>; 2]) {
        for pin in pins.into_iter().flatten() {
            ctx.drive(pin, PROBE_VOLTS, PROBE_OHMS);
        }
    }
    /// Resistance from each sense pin to ground, infinite without such a pin.
    pub fn measure_sense(&mut self, ctx: &mut Ctx, pins: [Option<PinId>; 2]) -> [f64; 2] {
        let ohms = pins.map(|pin| {
            let Some(pin) = pin else { return f64::INFINITY };
            let volts = ctx.volts(pin).unwrap_or(PROBE_VOLTS);
            ctx.release(pin);
            PROBE_OHMS * volts / (PROBE_VOLTS - volts).max(1e-9)
        });
        if ohms.iter().any(|ohms| *ohms >= NO_SENSE_OHMS) {
            let name = ctx.reference();
            ctx.report(Severity::Error, Kind::Silent, &[&name], || {
                format!("{name} cannot drive a motor: from one of its sense pins no way of a few ohms or less leads to ground")
            });
        }
        self.output.sense_ohms = ohms.iter().copied().fold(0.0, f64::max).min(NO_SENSE_OHMS);
        ohms
    }
    /// The timer with this token goes off again as long as it is on or warm.
    pub fn look_again(&mut self, ctx: &mut Ctx, token: u32) {
        ctx.cancel(token);
        if self.is_on() {
            ctx.after(SLOW_NS, token);
            return;
        }
        self.heat.take(ctx.now(), 0.0);
        if self.heat.last() > 26.0 {
            ctx.after(COOLING_NS, token);
        }
    }

    /// It takes only what the chip itself needs.
    fn rest(&mut self, ctx: &mut Ctx) {
        if let Some(pin) = self.supply {
            self.drawn = self.idle_amps;
            ctx.load(pin, self.drawn);
        }
    }
    pub fn off(&mut self, ctx: &mut Ctx) {
        self.output.off(ctx);
        self.heat.take(ctx.now(), 0.0);
        self.rest(ctx);
    }
    pub fn is_on(&self) -> bool {
        self.output.is_on()
    }

    /// What the bridges did since the last time: heat and supply current. `None` if no time has passed.
    pub fn digest(&mut self, ctx: &mut Ctx) -> Option<Work> {
        let volts = self.output.supply_volts(ctx);
        let work = self.output.take_work(ctx)?;
        let loss = self.heat.take(ctx.now(), work.amps_squared) + self.idle_amps * volts;
        let amps = if volts > 1.0 { (work.watts.max(0.0) + loss) / volts } else { 0.0 };
        let changed = (amps - self.drawn).abs() > SUPPLY_SHARE * self.drawn.max(0.02);
        if let Some(pin) = self.supply.filter(|_| changed && ctx.now() >= self.drawn_at + SUPPLY_NS) {
            (self.drawn, self.drawn_at) = (amps, ctx.now());
            ctx.load(pin, amps);
        }
        let peak = work.amps_squared.sqrt();
        if peak > self.amps_peak * 1.02 {
            let (name, limit) = (ctx.reference(), self.amps_peak);
            // current, heat and shorts have names of their own, so that none hides another
            ctx.report(Severity::Error, Kind::Limits, &[&name, "its current"], || {
                format!("{name} drives {peak:.1} A (peak) through its motor, more than the {limit} A that it stands")
            });
        }
        Some(work)
    }
    /// Looks for heat and shorts. It switches off above the first temperature and may go on below the second. True if it has just
    /// found something.
    pub fn look(&mut self, ctx: &mut Ctx, [limit, again]: [f64; 2]) -> bool {
        let celsius = self.heat.celsius(ctx.now());
        let mut found = false;
        if self.too_hot && celsius < again {
            self.too_hot = false;
        } else if !self.too_hot && celsius > limit {
            (self.too_hot, found) = (true, true);
            let name = ctx.reference();
            ctx.report(Severity::Error, Kind::Limits, &[&name, "its heat"], || {
                format!("{name} got hotter than {limit} °C and switched its outputs off, so its motor has no force")
            });
        }
        if let Some((phase, short)) = self.output.short(ctx) {
            (self.fault, found) = (Some((phase, short)), true);
            let (name, coil) = (ctx.reference(), ["coil A", "coil B"][phase]);
            let what = match short {
                Short::Ground => "is held near ground",
                Short::Supply => "is held near the supply",
                Short::Across => "is shorted",
            };
            ctx.report(Severity::Error, Kind::Limits, &[&name, coil], || {
                format!("{name} has switched its outputs off, because {coil} {what}")
            });
        }
        let volts = self.output.supply_volts(ctx);
        if volts > self.volts_max {
            let (name, most) = (ctx.reference(), self.volts_max);
            ctx.report(Severity::Warning, Kind::Power, &[&name], || {
                format!("the motor supply of {name} is {volts:.1} V; it is made for at most {most} V")
            });
        }
        found
    }

    pub fn describe(&self) -> Value {
        let [a, b] = self.output.amps();
        let state = match (self.fault, self.too_hot, self.is_on()) {
            (Some(_), ..) => "off after a short",
            (_, true, _) => "off, too hot",
            (.., true) => "on",
            _ => "off",
        };
        json!({
            "outputs": state,
            "coil_amps": [rounded(a), rounded(b)],
            "amps_peak": rounded(a.hypot(b)),
            "open_load": self.is_on() && self.output.shares().iter().any(|share| *share < 0.7),
            "temperature_c": self.heat.last().round(),
            "supply_amps": rounded(self.drawn),
        })
    }
}

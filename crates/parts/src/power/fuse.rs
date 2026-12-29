//! `PtcFuse`: a resettable fuse. It warms up with the square of its current, and beyond a temperature its resistance
//! jumps up and stays there as long as somebody heats it.
use board::{Branch, Ctx, Kind, Ns, Part, PartSpec, PinId, Severity};
use kit::electrical::rounded;
use library::Figures;
use serde_json::{Value, json};

const HEAT: u32 = 1;
const COOL: u32 = 2;

struct Sheet {
    /// It never trips up to the first current, and always does from the second one on.
    hold_amps: f64,
    trip_amps: f64,
    ohms: f64,
    /// Thermal time constant in seconds.
    seconds: f64,
    volts_max: f64,
    /// What it turns into heat once it has tripped.
    watts: f64,
}

pub(super) struct PtcFuse {
    sheet: Sheet,
    body: Option<(Branch, [PinId; 2])>,
    tripped: Option<f64>,
    /// Warmth, 1.0 = trips, and the current and time from which it goes on.
    warmth: f64,
    amps: f64,
    at: Ns,
}

impl PtcFuse {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::of(&spec.model, &spec.params);
        let trip_amps = figures.number("trip_amps").max(1e-3);
        // Time to trip at the test current of the data sheet: warmth goes towards (I / I_trip)^2 as an exponential, and
        // 1.0 is reached after t = -tau ln(1 - (I_trip / I)^2).
        let share = (trip_amps / figures.number("test_amps")).powi(2).clamp(1e-6, 0.99);
        let seconds = -figures.number("test_seconds") / (1.0 - share).ln();
        let [low, high] = figures.range("ohms_range");
        let sheet = Sheet {
            hold_amps: figures.number("hold_amps"),
            trip_amps,
            ohms: ((low + high) / 2.0).max(1e-3),
            seconds: seconds.max(1e-3),
            volts_max: figures.number("volts_max"),
            watts: figures.number("tripped_watts").max(0.01),
        };
        Self { sheet, body: None, tripped: None, warmth: 0.0, amps: 0.0, at: 0 }
    }
    /// Where the warmth ends up with the present current.
    fn goal(&self) -> f64 {
        (self.amps / self.sheet.trip_amps).powi(2)
    }
    fn warm_until(&mut self, now: Ns) {
        let passed = now.saturating_sub(self.at) as f64 * 1e-9;
        let goal = self.goal();
        self.warmth = goal + (self.warmth - goal) * (-passed / self.sheet.seconds).exp();
        self.at = now;
    }
    /// Warmth that the hold current gives in the long run.
    fn edge(&self) -> f64 {
        (self.sheet.hold_amps / self.sheet.trip_amps).powi(2)
    }
    /// Wake up when the warmth passes the hold current's, or the point where it trips.
    fn plan(&self, ctx: &mut Ctx) {
        ctx.cancel(HEAT);
        let goal = self.goal();
        let next = [self.edge() * 1.02, 1.0].into_iter().find(|mark| self.warmth < *mark && goal > *mark);
        if let Some(mark) = next {
            let seconds = self.sheet.seconds * ((goal - self.warmth) / (goal - mark)).ln();
            ctx.after((seconds * 1e9) as Ns + 1000, HEAT);
        }
    }
}

impl Part for PtcFuse {
    fn start(&mut self, ctx: &mut Ctx) {
        if let (Some(a), Some(b)) = (ctx.soldered_pin("1"), ctx.soldered_pin("2")) {
            let body = ctx.branch(a, b);
            ctx.close_branch(body, self.sheet.ohms, 0.0);
            self.body = Some((body, [a, b]));
        }
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some((body, pins)) = self.body else { return };
        let amps = ctx.branch_amps(body).abs();
        let volts = pins.iter().filter_map(|pin| ctx.volts(*pin)).fold(0.0, |most: f64, volts| most.max(volts.abs()));
        if volts > self.sheet.volts_max {
            let (name, limit) = (ctx.reference(), self.sheet.volts_max);
            ctx.report(Severity::Error, Kind::Limits, &[&name, "its voltage"], || {
                format!("{name} is at {volts:.1} V but only withstands {limit} V once it has tripped: it can burn then")
            });
        }
        if let Some(ohms) = self.tripped {
            ctx.cancel(COOL);
            // it stays hot with a good part of its rated power, and cools down without
            if amps * amps * ohms < self.sheet.watts / 4.0 {
                ctx.after((self.sheet.seconds * 1e9) as Ns, COOL);
            }
            return;
        }
        if (amps - self.amps).abs() > 1e-4 {
            self.warm_until(ctx.now());
            self.amps = amps;
            self.plan(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        let Some((body, pins)) = self.body else { return };
        if token == COOL {
            (self.tripped, self.warmth, self.amps, self.at) = (None, 0.0, 0.0, ctx.now());
            ctx.close_branch(body, self.sheet.ohms, 0.0);
            return;
        }
        self.warm_until(ctx.now());
        let (name, amps, hold, trip) = (ctx.reference(), self.amps, self.sheet.hold_amps, self.sheet.trip_amps);
        if self.warmth < 0.999 {
            // the voltage that it does not stand is another thing
            ctx.report(Severity::Warning, Kind::Limits, &[&name, "its current"], || {
                format!(
                    "{name} carries {amps:.2} A for a while but only promises to let {hold} A pass: when it is warm it switches off, \
                     and from {trip} A on it always does"
                )
            });
            self.plan(ctx);
            return;
        }
        let volts = pins.iter().filter_map(|pin| ctx.volts(*pin)).fold(0.0, |most: f64, volts| most.max(volts.abs()));
        // with most of the voltage across it, it settles where it makes the power of the data sheet
        let ohms = (volts * volts / self.sheet.watts).max(self.sheet.ohms * 10.0);
        self.tripped = Some(ohms);
        ctx.close_branch(body, ohms, 0.0);
        let cause = ctx.where_current_goes(pins[1]);
        ctx.report(Severity::Error, Kind::Power, &[&name], || {
            format!(
                "{name} has switched off after {amps:.2} A{cause}; it trips from {trip} A on. What is behind it gets next to nothing \
                 until the supply is taken away for some seconds"
            )
        });
    }
    fn describe(&self) -> Value {
        json!({ "tripped": self.tripped.is_some(), "amps": rounded(self.amps), "warmth": rounded(self.warmth) })
    }
}

//! The output of a regulator: a voltage as long as the current allows it.
use board::{Ctx, Kind, Ns, PinId, Severity};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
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
pub struct Output {
    pub pin: PinId,
    ohms: f64,
    /// Current at which it stops regulating.
    pub trip_amps: f64,
    /// Switches off and retries (hiccup) instead of delivering a constant current into the short.
    hiccup: bool,
    /// Resistance to ground when switched off, if the chip discharges its output.
    pub discharge: Option<f64>,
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
    /// Resistance between the target and the pin, from the next `settle` on.
    pub fn set_ohms(&mut self, ohms: f64) {
        self.ohms = ohms;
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
            ctx.report(Severity::Error, Kind::Power, &[&name, &input, "start"], || {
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
        ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
            format!(
                "{net} is shorted or overloaded: {name} {does} and only reaches {volts:.2} V instead of {target:.2} V{cause}. \
                 Everything on {net} is off"
            )
        });
    }
}

/// Pause between attempts to start into a short. TPSM84209 datasheet 7.3.13 gives no number; soft start is 5 ms.
const RETRY_NS: Ns = 20_000_000;

/// Good enough. Must stay above the 200 uV to which the solver keeps a rail and the divider on it in step, or the
/// loop chases a feedback voltage that is not updated any more.
const SETTLED_VOLTS: f64 = 5e-4;

/// Where a converter puts its output next so that its feedback pin sees `vref`. `held` is what it drives now, if it does.
/// Infinite when nothing comes back from the output: then the loop pushes as hard as it can.
pub fn regulated(vref: f64, out: f64, sensed: f64, held: Option<f64>) -> f64 {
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

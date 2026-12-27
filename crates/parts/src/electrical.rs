//! Small things that many electrical models need.
use board::{Ctx, Ns, PinId, Severity};
use serde_json::Value;

pub(crate) const MS: Ns = 1_000_000;
/// Time a board gets to bring up what its chips expect before a missing part is reported.
pub(crate) const PATIENCE: Ns = 1_000 * MS;

/// Rounded for `describe`.
pub(crate) fn rounded(value: f64) -> f64 {
    (value * 1e4).round() / 1e4
}

pub(crate) fn number(key: &str, value: &Value) -> Result<f64, String> {
    value.as_f64().filter(|n| n.is_finite()).ok_or_else(|| format!("{key} needs a number"))
}
pub(crate) fn flag(key: &str, value: &Value) -> Result<bool, String> {
    value.as_bool().ok_or_else(|| format!("{key} must be true or false"))
}

/// First pin with this role that is on a net.
pub(crate) fn wired(ctx: &Ctx, name: &str) -> Option<PinId> {
    ctx.soldered_pin(name).filter(|pin| ctx.is_soldered(*pin))
}

/// Supply current of a chip. The solver only hears of changes that matter, because every one of them solves the rails
/// again.
#[derive(Default)]
pub(crate) struct Consumer {
    pin: Option<PinId>,
    amps: f64,
}

/// A change this small moves no rail by more than the solver's own tolerance.
const NOTICE_AMPS: f64 = 5e-4;

impl Consumer {
    pub fn new(pin: Option<PinId>) -> Self {
        Self { pin, amps: 0.0 }
    }
    pub fn set(&mut self, ctx: &mut Ctx, amps: f64) {
        let done = (amps - self.amps).abs() <= NOTICE_AMPS.max(self.amps * 0.005) && (amps == 0.0) == (self.amps == 0.0);
        if let Some(pin) = self.pin.filter(|_| !done) {
            self.amps = amps;
            ctx.load(pin, amps);
        }
    }
    /// The supply went away, and the fabric has let go of all pins.
    pub fn forget(&mut self) {
        self.amps = 0.0;
    }
    pub fn amps(&self) -> f64 {
        self.amps
    }
}

/// An output that can only pull down.
#[derive(Default)]
pub(crate) struct OpenDrain {
    pin: Option<PinId>,
    low: Option<bool>,
}

/// 0.4 V at 5 to 10 mA is what most data sheets promise.
const PULLING_OHMS: f64 = 50.0;

impl OpenDrain {
    pub fn new(ctx: &Ctx, name: &str) -> Self {
        Self { pin: wired(ctx, name), low: None }
    }
    pub fn set(&mut self, ctx: &mut Ctx, low: bool) {
        let Some(pin) = self.pin.filter(|_| self.low != Some(low)) else { return };
        self.low = Some(low);
        if low {
            ctx.drive(pin, 0.0, PULLING_OHMS);
        } else {
            ctx.release(pin);
        }
    }
    /// Call it once the board has had time to settle and while the chip is on.
    pub fn check(&self, ctx: &mut Ctx) {
        let Some(pin) = self.pin.filter(|pin| ctx.pins_connected(*pin) > 0) else { return };
        let idle = if self.low == Some(true) {
            // whatever pulls it up pushes a current into it now
            ctx.amps(pin) > -1e-7
        } else {
            ctx.volts(pin).is_none_or(|volts| volts < 0.1)
        };
        if idle {
            let (label, net) = (ctx.pin_label(pin), ctx.net_name(pin));
            ctx.report(Severity::Warning, "open-drain-no-pull-up", &[&label], || {
                format!(
                    "{label} can only pull {net} down, and nothing pulls it up: whatever hangs on it never sees it change. An LED \
                     goes from the supply through its resistor to this pin, not from this pin to ground"
                )
            });
        }
    }
}

/// A pin that a chip reads a resistor to ground with: 2.5 V behind 50k, so that an open pin is not pushed anywhere.
pub(crate) mod probe {
    use super::{Ctx, PinId};
    const VOLTS: f64 = 2.5;
    const OHMS: f64 = 50e3;
    /// More than this is no resistor.
    const OPEN: f64 = 5e6;

    pub fn start(ctx: &mut Ctx, pin: Option<PinId>) {
        if let Some(pin) = pin {
            ctx.drive(pin, VOLTS, OHMS);
        }
    }
    /// The resistance found since `start`. Infinite when nothing is connected.
    pub fn read(ctx: &Ctx, pin: Option<PinId>) -> f64 {
        let volts = pin.filter(|pin| ctx.is_soldered(*pin)).and_then(|pin| ctx.volts(pin)).unwrap_or(VOLTS);
        let ohms = OHMS * volts.max(0.0) / (VOLTS - volts).max(1e-9);
        if ohms > OPEN { f64::INFINITY } else { ohms }
    }
}

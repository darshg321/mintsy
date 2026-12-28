//! A capacitor between two signals, neither of them a supply: it passes an edge on, and the other side comes back to rest as the
//! capacitor charges. That is how a serial port resets an Arduino.
//!
//! At rest it carries no current and is an open connection. After a jump it is a source of the voltage that it is charged to, which is moved
//! on in steps of a tenth of the time constant. Nobody has to say what that is: two steps tell how the current changes with
//! the voltage. Slow changes and ripple below `JUMP` go unnoticed, and so does all that does not come from an output on one side while the
//! other side is held weakly: when a pull-up or the bias of an amplifier comes on, it counts as charged at once.
use board::{Branch, Ctx, Ns, PartSpec, PinId};

/// Volts within one change of the board that make it work.
const JUMP: f64 = 0.5;
/// Closer than this to the end it counts as charged.
const REST: f64 = 0.05;
/// Step while the resistance around it is not known yet, in volts.
const PROBE: f64 = 0.1;
/// Series resistance: some is always there, and the solver needs it.
const OHMS: f64 = 1.0;
/// Below this no logic input notices.
const SMALLEST: f64 = 0.9e-9;
/// A wire that never comes to rest (a clock, data) is left alone after so many jumps in this time: it is not worth the work.
const JUMPS: u32 = 100;
const WINDOW: Ns = 100_000_000;
const TIMER: u32 = 0;

pub(crate) struct Coupling {
    farads: f64,
    pins: [PinId; 2],
    branch: Branch,
    /// What it is charged to, from the first pin to the second.
    volts: f64,
    /// The time of the last step while it is charging.
    since: Option<Ns>,
    /// Voltage and current at the last step, as long as nothing else has changed.
    before: Option<(f64, f64)>,
    /// Jumps since the start of the window.
    jumps: (Ns, u32),
}

impl Coupling {
    /// It is between two signals, as far as the names of the nets tell, and large enough.
    pub fn matters(spec: &PartSpec) -> bool {
        let nets: Vec<&String> = spec.pins.iter().filter_map(|pin| pin.net.as_ref()).collect();
        nets.len() == 2
            && nets[0] != nets[1]
            && spec.param_f64("farads", 0.0) >= SMALLEST
            && !nets.iter().any(|net| is_supply(net))
    }
    /// Call it in `Part::start`. `None` if it is not between two signals.
    pub fn new(ctx: &mut Ctx, farads: f64, pins: [PinId; 2]) -> Option<Self> {
        if farads < SMALLEST || pins.iter().any(|pin| is_supply(&ctx.net_name(*pin))) {
            return None;
        }
        for pin in pins {
            ctx.watch_volts(pin);
        }
        let branch = ctx.branch(pins[0], pins[1]);
        Some(Self { farads, pins, branch, volts: 0.0, since: None, before: None, jumps: (0, 0) })
    }

    /// The voltage at one of the pins has changed.
    pub fn on_volts(&mut self, ctx: &mut Ctx, moved: PinId) {
        // the names of nets do not always tell that one of them is ground
        if self.pins.iter().any(|pin| ctx.is_ground(*pin)) {
            return;
        }
        let now = ctx.now();
        match self.since {
            Some(since) if since == now => {} // our own step
            Some(_) => {
                // somebody else moved one of the wires
                self.before = None;
                ctx.cancel(TIMER);
                ctx.after(1, TIMER);
            }
            None => {
                let [Some(a), Some(b)] = self.pins.map(|pin| ctx.volts(pin)) else { return };
                let other = self.pins[usize::from(self.pins[0] == moved)];
                let is_edge = ctx.is_driven(moved) && !ctx.is_driven(other);
                if !is_edge || (a - b - self.volts).abs() < JUMP || self.is_restless(now) {
                    self.volts = a - b;
                    return;
                }
                (self.since, self.before) = (Some(now), None);
                ctx.close_branch(self.branch, OHMS, self.volts);
                ctx.after(1, TIMER);
            }
        }
    }
    fn is_restless(&mut self, now: Ns) -> bool {
        if now > self.jumps.0 + WINDOW {
            self.jumps = (now, 0);
        }
        self.jumps.1 += 1;
        self.jumps.1 > JUMPS
    }

    pub fn on_timer(&mut self, ctx: &mut Ctx) {
        let Some(since) = self.since else { return };
        let now = ctx.now();
        let amps = ctx.branch_amps(self.branch);
        let elapsed = now.saturating_sub(since) as f64 / 1e9;
        // what the current has changed by since the last step, for what the voltage has changed by
        let ohms = self
            .before
            .map(|(volts, before)| (self.volts - volts) / (before - amps))
            .filter(|ohms| ohms.is_finite() && *ohms > 0.0);
        self.before = Some((self.volts, amps));
        let (step, rest, wait) = if let Some(ohms) = ohms {
            let (left, time) = (amps * ohms, ohms * self.farads);
            let step = left * (1.0 - (-elapsed / time).exp());
            (step, (left - step).abs() < REST, time / 10.0)
        } else {
            let step = (amps * elapsed / self.farads).clamp(-2.0 * PROBE, 2.0 * PROBE);
            (step, amps.abs() < 1e-9, PROBE * self.farads / amps.abs().max(1e-9))
        };
        self.volts += step;
        if rest {
            (self.since, self.before) = (None, None);
            ctx.open_branch(self.branch);
            return;
        }
        self.since = Some(now);
        ctx.close_branch(self.branch, OHMS, self.volts);
        ctx.after(((wait * 1e9) as Ns).clamp(10, 100_000_000), TIMER);
    }
}

/// Nets that are supplies by their name: a capacitor there keeps a voltage steady instead of passing edges on.
fn is_supply(net: &str) -> bool {
    let name = net.rsplit('/').next().unwrap_or(net);
    let is_rail = |prefix: &str| name.strip_prefix(prefix).is_some_and(|rest| rest.chars().all(|c| "0123456789V_.".contains(c)));
    name.starts_with('+')
        || name.contains("GND")
        || matches!(name, "VSS" | "0V" | "VBUS" | "VBAT" | "VIN" | "BATT")
        || ["VCC", "VDD", "AVCC", "AVDD", "5V", "3V3", "3.3V"].iter().any(|prefix| is_rail(prefix))
}

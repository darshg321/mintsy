//! `LiPo`: one lithium polymer cell with its protection circuit, on two or three wires.
use crate::electrical::{MS, flag, number, rounded, wired};
use crate::passive::join_pads;
use board::{Branch, Ctx, Kind, Ns, Part, PartSpec, PinId, Setting, Severity};
use serde_json::{Value, json};

/// Voltage without load over the charge in percent: a common table for lithium polymer cells at room temperature, with the steep end
/// below 5 percent drawn down to the 3.0 V at which makers call a cell empty.
const CURVE: [(f64, f64); 23] = [
    (-3.0, 2.0),
    (0.0, 3.0),
    (2.0, 3.40),
    (5.0, 3.61),
    (10.0, 3.69),
    (15.0, 3.71),
    (20.0, 3.73),
    (25.0, 3.75),
    (30.0, 3.77),
    (35.0, 3.79),
    (40.0, 3.80),
    (45.0, 3.82),
    (50.0, 3.84),
    (55.0, 3.85),
    (60.0, 3.87),
    (65.0, 3.91),
    (70.0, 3.95),
    (75.0, 3.98),
    (80.0, 4.02),
    (85.0, 4.08),
    (90.0, 4.11),
    (100.0, 4.20),
    (110.0, 4.40),
];

/// The voltage of a resting cell.
fn resting_volts(percent: f64) -> f64 {
    let above = CURVE.partition_point(|(at, _)| *at <= percent).clamp(1, CURVE.len() - 1);
    let ((x0, y0), (x1, y1)) = (CURVE[above - 1], CURVE[above]);
    (y0 + (y1 - y0) * (percent - x0) / (x1 - x0)).max(0.0)
}

/// What the two transistors of the protection circuit let through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    Closed,
    /// The cell is too empty: only a charger gets current into it, through the body diode.
    Empty,
    /// The cell is too full: it can only be discharged.
    Full,
    /// Too much current: open until whatever drew it is gone.
    Short,
}

/// Thresholds of the usual DW01A with two transistors of 25 mOhm (data sheet table "electrical characteristics").
const EMPTY_VOLTS: f64 = 2.4;
const EMPTY_RELEASE: f64 = 3.0;
const FULL_VOLTS: f64 = 4.3;
const FULL_RELEASE: f64 = 4.1;
const EMPTY_DELAY: Ns = 40 * MS;
const FULL_DELAY: Ns = 80 * MS;
const SHORT_DELAY: Ns = 10 * MS;
const DIODE_VOLTS: f64 = 0.6;

const TICK: u32 = 0;
const PROTECT: u32 = 1;
/// The cell is told to the solver again when its voltage moved by this much.
const STEP_VOLTS: f64 = 1e-3;

pub(crate) struct LiPo {
    milliamp_hours: f64,
    percent: f64,
    ohms: f64,
    amps_max: f64,
    protected: bool,
    /// Hours of battery life that pass in one hour of board time.
    speed: f64,
    celsius: f64,
    connected: bool,
    cell: Option<(PinId, Branch)>,
    thermistor: Option<Branch>,
    gate: Gate,
    /// What the protection is about to do, once its delay is over.
    pending: Option<Gate>,
    /// What the branch is closed with, `None` while it is open.
    applied: Option<f64>,
    /// Current out of the cell since `since`.
    amps: f64,
    since: Ns,
    terminal: Option<f64>,
}

impl LiPo {
    pub fn new(spec: &PartSpec) -> Self {
        let milliamp_hours = spec.param_f64("capacity_mah", 500.0).max(1.0);
        Self {
            milliamp_hours,
            percent: spec.param_f64("level", 60.0).clamp(0.0, 100.0),
            // about 0.1 ohm for a cell of 1 Ah, more for smaller ones, and 50 mOhm of protection and leads
            ohms: spec.param_f64("ohms", 0.05 + 100.0 / milliamp_hours).max(0.005),
            amps_max: spec.param_f64("amps_max", 3.0),
            protected: spec.params.get("protected").and_then(Value::as_bool).unwrap_or(true),
            speed: spec.param_f64("speed", 1.0).max(0.0),
            celsius: spec.param_f64("temperature_c", 25.0),
            connected: true,
            cell: None,
            thermistor: None,
            gate: Gate::Closed,
            pending: None,
            applied: None,
            amps: 0.0,
            since: 0,
            terminal: None,
        }
    }

    /// Takes the charge out of the cell that flowed since the last call.
    fn count(&mut self, now: Ns) {
        let hours = (now - self.since) as f64 / 3.6e12;
        self.since = now;
        self.percent -= self.amps * 1e3 * hours * self.speed / self.milliamp_hours * 100.0;
        self.percent = self.percent.clamp(-3.0, 110.0);
    }

    /// Time until the voltage has moved by a step.
    fn next_step(&self) -> Ns {
        let volts = resting_volts(self.percent);
        let slope = (resting_volts(self.percent + 0.5) - resting_volts(self.percent - 0.5)).abs() + 1e-6;
        let percent = STEP_VOLTS * if volts < 3.6 { 5.0 } else { 1.0 } / slope;
        let rate = self.amps.abs() * 1e3 * self.speed / self.milliamp_hours * 100.0 / 3600.0; // percent per second
        ((percent / rate.max(1e-9)) * 1e9).clamp(1e6, 1e9) as Ns
    }

    fn apply(&mut self, ctx: &mut Ctx) {
        let Some((positive, branch)) = self.cell else { return };
        let rest = resting_volts(self.percent);
        let outside = ctx.volts(positive);
        // through an open transistor its body diode still conducts one way; `amps` counts out of the cell
        let wanted = match self.gate {
            _ if !self.connected => None,
            Gate::Closed => Some(rest),
            Gate::Short => None,
            Gate::Empty => {
                let charging =
                    if self.applied.is_some() { self.amps < 0.0 } else { outside.is_some_and(|v| v > rest + DIODE_VOLTS) };
                charging.then_some(rest + DIODE_VOLTS)
            }
            Gate::Full => {
                let loaded =
                    if self.applied.is_some() { self.amps > 0.0 } else { outside.is_none_or(|v| v < rest - DIODE_VOLTS) };
                loaded.then_some(rest - DIODE_VOLTS)
            }
        };
        let same = match (wanted, self.applied) {
            (Some(new), Some(old)) => (new - old).abs() < STEP_VOLTS * 0.5,
            (new, old) => new == old,
        };
        if same {
            return;
        }
        self.applied = wanted;
        match wanted {
            Some(volts) => ctx.close_branch(branch, self.ohms, volts),
            None => ctx.open_branch(branch),
        }
    }

    /// The protection looks at the cell and at the current, and acts after its delays.
    fn protect(&mut self, ctx: &mut Ctx) {
        if !self.protected {
            return;
        }
        let volts = resting_volts(self.percent) - self.amps * self.ohms;
        let (wanted, delay) = match self.gate {
            Gate::Closed if self.amps > self.amps_max => (Gate::Short, SHORT_DELAY),
            Gate::Closed if volts < EMPTY_VOLTS => (Gate::Empty, EMPTY_DELAY),
            Gate::Closed if volts > FULL_VOLTS && self.amps < 0.0 => (Gate::Full, FULL_DELAY),
            Gate::Empty if volts > EMPTY_RELEASE => (Gate::Closed, MS),
            Gate::Full if volts < FULL_RELEASE || self.amps > 0.0 => (Gate::Closed, MS),
            // the load is gone when nothing pulls the terminal down any more, or a charger lifts it
            Gate::Short if self.terminal.is_none_or(|volts| volts > 1.0) => (Gate::Closed, MS),
            gate => (gate, 0),
        };
        if wanted == self.gate {
            if self.pending.take().is_some() {
                ctx.cancel(PROTECT);
            }
        } else if self.pending != Some(wanted) {
            ctx.cancel(PROTECT);
            self.pending = Some(wanted);
            ctx.after(delay, PROTECT);
        }
    }

    fn thermistor_ohms(&self) -> f64 {
        // 10k, B = 3435 K, as in packs with three wires (Semitec 103AT-2)
        10e3 * (3435.0 * (1.0 / (self.celsius + 273.15) - 1.0 / 298.15)).exp()
    }
}

impl Part for LiPo {
    fn start(&mut self, ctx: &mut Ctx) {
        let (Some(positive), Some(negative)) = (join_pads(ctx, "POS"), join_pads(ctx, "NEG")) else { return };
        self.cell = Some((positive, ctx.branch(positive, negative)));
        if let Some(sense) = wired(ctx, "NTC") {
            let body = ctx.branch(sense, negative);
            ctx.close_branch(body, self.thermistor_ohms(), 0.0);
            self.thermistor = Some(body);
        }
        self.apply(ctx);
        ctx.after(MS, TICK);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some((positive, branch)) = self.cell else { return };
        self.count(ctx.now());
        let amps = if self.applied.is_some() { -ctx.branch_amps(branch) } else { 0.0 };
        // a sudden load or charger: look at the cell more often from now on
        let jumped = (amps - self.amps).abs() > 0.01 + self.amps.abs() * 0.2;
        (self.amps, self.terminal) = (amps, ctx.volts(positive));
        self.apply(ctx);
        self.protect(ctx);
        if jumped {
            ctx.cancel(TICK);
            ctx.after(self.next_step(), TICK);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        self.count(ctx.now());
        if token == TICK {
            ctx.after(self.next_step(), TICK);
        } else if let Some(gate) = self.pending.take() {
            self.gate = gate;
        }
        self.apply(ctx);
        self.protect(ctx);
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some((positive, _)) = self.cell.filter(|_| self.connected) else { return };
        if self.amps <= self.amps_max {
            return;
        }
        let (name, net, cause) = (ctx.reference(), ctx.net_name(positive), ctx.where_current_goes(positive));
        let (amps, protected) = (self.amps, self.protected);
        ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
            let ends = if protected { "its protection switches it off" } else { "it has no protection and can catch fire" };
            format!("{name} is overloaded: {amps:.1} A flow out of it{cause}, and {ends}")
        });
    }
    fn describe(&self) -> Value {
        json!({
            "connected": self.connected, "level": rounded(self.percent.clamp(0.0, 100.0)),
            "volts": rounded(resting_volts(self.percent)), "terminal_volts": self.terminal.map(rounded),
            "amps": rounded(self.amps), "charging": self.amps < -1e-3, "protection": format!("{:?}", self.gate).to_lowercase(),
            "capacity_mah": self.milliamp_hours, "speed": self.speed, "temperature_c": self.celsius,
            "leaves_out": "ageing, self-discharge, voltage at low temperature, slow recovery after a load",
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::switch("connected", "Connected"),
            Setting::number("level", "Charge", [0.0, 100.0], 1.0, "%"),
            Setting::number("temperature_c", "Temperature", [-20.0, 70.0], 1.0, "°C"),
        ]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        self.count(ctx.now());
        match key {
            "level" => self.percent = number(key, value)?.clamp(0.0, 100.0),
            "capacity_mah" => self.milliamp_hours = number(key, value)?.max(1.0),
            "speed" => self.speed = number(key, value)?.max(0.0),
            "temperature_c" => {
                self.celsius = number(key, value)?.clamp(-40.0, 120.0);
                if let Some(body) = self.thermistor {
                    ctx.close_branch(body, self.thermistor_ohms(), 0.0);
                }
            }
            "connected" => {
                self.connected = flag(key, value)?;
                (self.gate, self.pending) = (Gate::Closed, None);
                ctx.cancel(PROTECT);
            }
            _ => return Err(format!("no setting named {key}")),
        }
        // settings may change the pace
        ctx.cancel(TICK);
        ctx.after(MS, TICK);
        self.apply(ctx);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_curve_only_rises() {
        assert!((resting_volts(100.0) - 4.2).abs() < 1e-9 && (resting_volts(0.0) - 3.0).abs() < 1e-9);
        assert!((resting_volts(50.0) - 3.84).abs() < 1e-9 && (resting_volts(95.0) - 4.155).abs() < 1e-9);
        let values: Vec<f64> = (-30..=110).map(|percent| resting_volts(f64::from(percent) / 1.0)).collect();
        assert!(values.windows(2).all(|pair| pair[0] <= pair[1]));
    }
}

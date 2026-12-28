//! A mains adapter or bench supply at a jack or terminal. It gives its voltage up to a current; when a board takes more it
//! switches off and tries again, as adapters do.
use board::{Branch, Ctx, Kind, Ns, Part, PartSpec, PinId, Setting, Severity};
use kit::passive::join_pads;
use serde_json::{Value, json};

/// An adapter with a metre of cable and its plug.
const OHMS: f64 = 0.05;
const TRIP: u32 = 1;
const RETRY: u32 = 2;
const TRIP_AFTER: Ns = 1_000_000;
const RETRY_AFTER: Ns = 1_000_000_000;

pub(crate) struct Supply {
    volts: f64,
    amps_max: f64,
    connected: bool,
    /// Off for a moment, because the board took too much.
    tripped: bool,
    output: Option<(PinId, Branch)>,
    amps: f64,
}

impl Supply {
    pub fn new(spec: &PartSpec) -> Self {
        Self {
            volts: spec.param_f64("volts", 5.0),
            amps_max: spec.param_f64("amps_max", 3.0).max(0.01),
            connected: true,
            tripped: false,
            output: None,
            amps: 0.0,
        }
    }
    fn apply(&self, ctx: &mut Ctx) {
        let Some((_, branch)) = self.output else { return };
        if self.connected && !self.tripped {
            ctx.close_branch(branch, OHMS, self.volts);
        } else {
            ctx.open_branch(branch);
        }
    }
}

impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        if let (Some(plus), Some(minus)) = (join_pads(ctx, "POS"), join_pads(ctx, "NEG")) {
            self.output = Some((plus, ctx.branch(plus, minus)));
        }
        self.apply(ctx);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some((plus, branch)) = self.output else { return };
        self.amps = -ctx.branch_amps(branch);
        if self.amps <= self.amps_max || self.tripped {
            return;
        }
        let (name, net, cause) = (ctx.reference(), ctx.net_name(plus), ctx.where_current_goes(plus));
        let (amps, most) = (self.amps, self.amps_max);
        ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
            format!("{net} takes {amps:.1} A{cause}, and {name} gives {most} A at most: it switches off and tries again")
        });
        ctx.after(TRIP_AFTER, TRIP);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        match token {
            TRIP if self.amps > self.amps_max && !self.tripped => {
                self.tripped = true;
                ctx.after(RETRY_AFTER, RETRY);
            }
            RETRY => self.tripped = false,
            _ => return,
        }
        self.apply(ctx);
    }
    fn describe(&self) -> Value {
        json!({ "connected": self.connected, "tripped": self.tripped, "volts": self.volts, "amps": self.amps, "amps_max": self.amps_max })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::switch("connected", "Plugged in"),
            Setting::number("volts", "Voltage", [0.0, 60.0], 0.1, "V"),
            Setting::number("amps_max", "Most current", [0.1, 30.0], 0.1, "A"),
        ]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match (key, value.as_f64(), value.as_bool()) {
            ("volts", Some(volts), _) if (0.0..=1000.0).contains(&volts) => self.volts = volts,
            ("amps_max", Some(amps), _) if amps > 0.0 && amps.is_finite() => self.amps_max = amps,
            ("connected", _, Some(connected)) => self.connected = connected,
            ("volts" | "amps_max" | "connected", ..) => return Err(format!("{value} is no value for {key}")),
            _ => return Err(format!("no setting named {key}")),
        }
        self.tripped = false;
        self.apply(ctx);
        Ok(())
    }
}

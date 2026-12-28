//! Where the power comes from: a battery or the USB port of a computer.
use board::{Branch, Ctx, Kind, Part, PartSpec, PinId, Setting, Severity};
use kit::passive::join_pads;
use serde_json::{Value, json};

pub(crate) struct Battery {
    volts: f64,
    ohms: f64,
    amps_max: f64,
    connected: bool,
    /// Both poles and the cell between them.
    cell: Option<(PinId, PinId, Branch)>,
    amps: f64,
    terminal: f64,
}

impl Battery {
    pub fn new(spec: &PartSpec) -> Self {
        Self {
            volts: spec.param_f64("volts", 7.4),
            // a small 2S pack with its leads and connector
            ohms: spec.param_f64("ohms", 0.02).max(0.001),
            amps_max: spec.param_f64("amps_max", 60.0),
            connected: true,
            cell: None,
            amps: 0.0,
            terminal: 0.0,
        }
    }
    fn apply(&self, ctx: &mut Ctx) {
        match self.cell {
            Some((.., branch)) if self.connected => ctx.close_branch(branch, self.ohms, self.volts),
            Some((.., branch)) => ctx.open_branch(branch),
            None => {}
        }
    }
}

impl Part for Battery {
    fn start(&mut self, ctx: &mut Ctx) {
        if let (Some(positive), Some(negative)) = (join_pads(ctx, "POS"), join_pads(ctx, "NEG")) {
            self.cell = Some((positive, negative, ctx.branch(positive, negative)));
        }
        self.apply(ctx);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some((positive, negative, branch)) = self.cell else { return };
        self.amps = -ctx.branch_amps(branch);
        self.terminal = self.volts - self.amps * self.ohms;
        if self.amps <= self.amps_max {
            return;
        }
        let (name, net, cause) = (ctx.reference(), ctx.net_name(positive), ctx.where_current_goes(positive));
        let (amps, volts, full) = (self.amps, self.terminal, self.volts);
        if net == ctx.net_name(negative) {
            ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
                format!("{name} is shorted: plus and minus are both wired to {net}. {amps:.0} A flow, wires burn and it can catch fire")
            });
            return;
        }
        ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
            format!(
                "{name} is shorted: {amps:.0} A flow out of it{cause}, and {net} collapses from {full:.1} V to {volts:.1} V. \
                 Wires burn and the battery can catch fire"
            )
        });
    }
    fn describe(&self) -> Value {
        json!({ "connected": self.connected, "volts": self.volts, "terminal_volts": self.terminal, "amps": self.amps })
    }
    fn settings(&self) -> Vec<Setting> {
        let most = (self.volts * 1.25).ceil().max(1.0);
        vec![Setting::switch("connected", "Connected"), Setting::number("volts", "Voltage", [0.0, most], 0.05, "V")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match (key, value.as_f64(), value.as_bool()) {
            ("volts", Some(volts), _) if volts.is_finite() => self.volts = volts,
            ("connected", _, Some(connected)) => self.connected = connected,
            ("volts" | "connected", ..) => return Err(format!("{value} is no value for {key}")),
            _ => return Err(format!("no setting named {key}")),
        }
        self.apply(ctx);
        Ok(())
    }
}

/// A computer's USB port with a cable. The data lines carry no traffic here: the chip's USB peripheral talks to
/// the host directly once `Fabric::linked_pin` says that its pins get here.
pub(crate) struct UsbHost {
    volts: f64,
    connected: bool,
    /// The port's switch turned VBUS off after an overload. Plugging in again resets it.
    tripped: bool,
    pins: [Option<PinId>; 3],
    ground: Option<PinId>,
    power: Option<(PinId, Branch)>,
    amps: f64,
}

/// USB 2.0 section 7.1.5: 15k pull-downs in the host.
const HOST_PULL_DOWN: f64 = 15e3;
/// Type-C table 4-24: a legacy cable or default-current source pulls CC up with 56k.
const CC_PULL_UP: f64 = 56e3;
/// Port plus one metre of cable.
const VBUS_OHMS: f64 = 0.15;
const PORT_AMPS: f64 = 3.0;
const TRIP: u32 = 1;

impl UsbHost {
    pub fn new(spec: &PartSpec) -> Self {
        let volts = spec.param_f64("volts", 5.0);
        Self { volts, connected: true, tripped: false, pins: [None; 3], ground: None, power: None, amps: 0.0 }
    }
    fn apply(&self, ctx: &mut Ctx) {
        let on = self.connected && !self.tripped;
        if let Some((_, branch)) = self.power {
            if on {
                ctx.close_branch(branch, VBUS_OHMS, self.volts);
            } else {
                ctx.open_branch(branch);
            }
        }
        // All cables end in the same computer, so two parts of a board with grounds of their own are joined there.
        if let Some(ground) = self.ground {
            if self.connected { ctx.drive(ground, 0.0, VBUS_OHMS) } else { ctx.release(ground) }
        }
        let [dp, dm, cc] = self.pins;
        for (pin, volts, ohms) in [(dp, 0.0, HOST_PULL_DOWN), (dm, 0.0, HOST_PULL_DOWN), (cc, self.volts, CC_PULL_UP)] {
            match pin {
                Some(pin) if on => ctx.drive(pin, volts, ohms),
                Some(pin) => ctx.release(pin),
                None => {}
            }
        }
    }
}

impl Part for UsbHost {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["DP", "DM", "CC"].map(|n| ctx.soldered_pin(n));
        if let (Some(vbus), Some(ground)) = (join_pads(ctx, "VBUS"), join_pads(ctx, "GND")) {
            self.power = Some((vbus, ctx.branch(vbus, ground)));
            self.ground = Some(ground);
        }
        self.apply(ctx);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some((vbus, branch)) = self.power else { return };
        self.amps = -ctx.branch_amps(branch);
        if self.amps <= PORT_AMPS {
            return;
        }
        let (name, net, cause) = (ctx.reference(), ctx.net_name(vbus), ctx.where_current_goes(vbus));
        let volts = ctx.volts(vbus).unwrap_or(0.0);
        ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
            format!("{net} is shorted{cause}: it drops to {volts:.2} V and the USB port switches off")
        });
        ctx.after(1_000_000, TRIP);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        if self.amps > PORT_AMPS && !self.tripped {
            self.tripped = true;
            self.apply(ctx);
        }
    }
    fn describe(&self) -> Value {
        json!({ "connected": self.connected, "tripped": self.tripped, "volts": self.volts, "amps": self.amps })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("connected", "Plugged in")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match (key, value.as_bool()) {
            ("connected", Some(connected)) => {
                (self.connected, self.tripped) = (connected, false);
                self.apply(ctx);
                Ok(())
            }
            ("connected", None) => Err("connected must be true or false".into()),
            _ => Err(format!("no setting named {key}")),
        }
    }
}

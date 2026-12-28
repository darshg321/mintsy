//! Diodes, LEDs, switches, connectors and capacitors.
use board::{Branch, Ctx, Ns, Part, PartSpec, PinId, Setting, Severity};
use serde_json::{Value, json};

/// A junction as the solver sees it: a fixed forward voltage behind a small resistance, or open.
pub(crate) struct Junction {
    branch: Branch,
    anode: PinId,
    cathode: PinId,
    vf: f64,
    ohms: f64,
    pub on: bool,
}

impl Junction {
    /// Call in `Part::start`.
    pub fn new(ctx: &mut Ctx, anode: PinId, cathode: PinId, vf: f64, ohms: f64) -> Self {
        Self { branch: ctx.branch(anode, cathode), anode, cathode, vf, ohms, on: false }
    }
    pub fn settle(&mut self, ctx: &mut Ctx) {
        // A floating side counts as 0 V, where its insulation would pull it. While conducting, the sign of the
        // current decides; the solver's leakage keeps that meaningful even when nothing else is connected.
        let volts = |pin| ctx.volts(pin).unwrap_or(0.0);
        let on = if self.on { self.amps(ctx) > 0.0 } else { volts(self.anode) - volts(self.cathode) > self.vf + 1e-6 };
        if on != self.on {
            self.on = on;
            if on {
                ctx.close_branch(self.branch, self.ohms, self.vf);
            } else {
                ctx.open_branch(self.branch);
            }
        }
    }
    pub fn amps(&self, ctx: &Ctx) -> f64 {
        ctx.branch_amps(self.branch)
    }
    pub fn pins(&self) -> [PinId; 2] {
        [self.anode, self.cathode]
    }
}

/// Pads or wires with the same role are one piece of metal inside the part, for current and for signals. Joins their nets
/// and returns the first one that is connected. Call in `Part::start`.
pub(crate) fn join_pads(ctx: &mut Ctx, name: &str) -> Option<PinId> {
    let first = ctx.soldered_pin(name).filter(|p| ctx.is_soldered(*p))?;
    let net = ctx.net_name(first);
    for pad in ctx.pins_named(name) {
        if ctx.is_soldered(pad) && ctx.net_name(pad) != net {
            let joint = ctx.branch(first, pad);
            ctx.close_branch(joint, 0.001, 0.0);
            ctx.join(first, pad);
        }
    }
    Some(first)
}

/// `Diode` and `Led`.
pub(crate) struct Diode {
    vf: f64,
    ohms: f64,
    amps_max: f64,
    led: Option<String>,
    junction: Option<Junction>,
    amps: f64,
    lamp: Lamp,
}

/// When an LED was lit. Firmware dims LEDs by switching them, so a single look says little about how bright they are.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Lamp {
    since: Option<Ns>,
    /// Up to when it last went out.
    lit: Ns,
    flashes: u32,
}

impl Lamp {
    pub fn look(&mut self, now: Ns, amps: f64) {
        match (self.since, amps > LIT_AMPS) {
            (None, true) => {
                self.since = Some(now);
                self.flashes = self.flashes.saturating_add(1);
            }
            (Some(since), false) => {
                self.lit += now.saturating_sub(since);
                self.since = None;
            }
            _ => {}
        }
    }
    /// `lit_ns` is the time it has been lit until it last went out, and `lit_since` when it went on again: from two looks
    /// follows for which share of the time between them it was lit.
    pub fn describe(&self, color: &str, amps: f64) -> Value {
        json!({
            "lit": self.since.is_some(), "milliamps": (amps * 1e5).round() / 100.0, "color": color,
            "lit_ns": self.lit, "lit_since": self.since, "flashes": self.flashes,
        })
    }
}

impl Diode {
    pub fn new(spec: &PartSpec) -> Self {
        let led = (spec.model == "Led").then(|| spec.param_str("color", "").to_string());
        // Schottky and silicon power diodes rise by about 0.1 V per ampere, indicator LEDs by 15 mV per mA
        let (vf, ohms, amps_max) = if led.is_some() { (2.0, 15.0, 0.030) } else { (0.35, 0.1, 1.0) };
        Self {
            vf: spec.param_f64("vf", vf),
            ohms: spec.param_f64("ohms", ohms),
            amps_max: spec.param_f64("amps_max", amps_max),
            led,
            junction: None,
            amps: 0.0,
            lamp: Lamp::default(),
        }
    }
}

impl Part for Diode {
    fn start(&mut self, ctx: &mut Ctx) {
        if let (Some(anode), Some(cathode)) = (ctx.soldered_pin("A"), ctx.soldered_pin("K")) {
            self.junction = Some(Junction::new(ctx, anode, cathode, self.vf, self.ohms));
        }
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        if let Some(junction) = &mut self.junction {
            junction.settle(ctx);
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some(junction) = &self.junction else { return };
        self.amps = junction.amps(ctx);
        self.lamp.look(ctx.now(), self.amps);
        if self.amps > self.amps_max {
            let (name, amps, limit, net) = (ctx.reference(), self.amps, self.amps_max, ctx.net_name(junction.pins()[0]));
            ctx.report(Severity::Error, "overcurrent", &[&name], || {
                format!("{name} carries {amps:.2} A from {net} but is rated for {limit:.2} A: it would burn out")
            });
        }
    }
    fn describe(&self) -> Value {
        let on = self.junction.as_ref().is_some_and(|j| j.on);
        match &self.led {
            Some(color) => self.lamp.describe(color, self.amps),
            None => json!({ "conducting": on, "milliamps": (self.amps * 1e5).round() / 100.0 }),
        }
    }
}

/// Least current at which an indicator LED is visibly on.
const LIT_AMPS: f64 = 0.0002;

/// A push button, slide switch or solder jumper. Pads of one pole share a name and are always connected.
pub(crate) struct Switch {
    closed: bool,
    contact: Option<Branch>,
}

const CONTACT_OHMS: f64 = 0.05;

impl Switch {
    pub fn new(spec: &PartSpec) -> Self {
        Self { closed: spec.params.get("closed").and_then(Value::as_bool).unwrap_or(false), contact: None }
    }
    fn apply(&self, ctx: &mut Ctx) {
        match self.contact {
            Some(contact) if self.closed => ctx.close_branch(contact, CONTACT_OHMS, 0.0),
            Some(contact) => ctx.open_branch(contact),
            None => {}
        }
    }
}

impl Part for Switch {
    fn start(&mut self, ctx: &mut Ctx) {
        if let (Some(a), Some(b)) = (join_pads(ctx, "1"), join_pads(ctx, "2")) {
            self.contact = Some(ctx.branch(a, b));
        }
        self.apply(ctx);
    }
    fn describe(&self) -> Value {
        json!({ "closed": self.closed })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("closed", "Pressed")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match (key, value.as_bool()) {
            ("closed", Some(closed)) => {
                self.closed = closed;
                self.apply(ctx);
                Ok(())
            }
            ("closed", None) => Err("closed must be true or false".into()),
            _ => Err(format!("no setting named {key}")),
        }
    }
}

/// A USB-C receptacle. Purely wiring, except that a missing CC resistor is the classic USB-C mistake.
#[derive(Default)]
pub(crate) struct UsbConnector {
    cc: Vec<PinId>,
}

impl Part for UsbConnector {
    fn start(&mut self, ctx: &mut Ctx) {
        self.cc = ["CC1", "CC2"].iter().filter_map(|n| ctx.soldered_pin(n)).collect();
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn check(&mut self, ctx: &mut Ctx) {
        // A cable reaches only one contact. When both have a voltage the board itself pulls them up, as a port that supplies
        // power has to (table 4-24), and a device that is plugged in pulls one of them part of the way down.
        let pulled_up = |pin: &PinId| ctx.volts(*pin).is_some_and(|volts| volts > 0.2);
        if self.cc.len() == 2 && self.cc.iter().all(pulled_up) {
            return;
        }
        for pin in &self.cc {
            // USB Type-C spec table 4-36: a sink must hold CC between 0.2 V and 2.04 V when the source pulls it up,
            // which takes 5.1k to ground. Without a cable that resistor holds it at 0 V.
            let problem = match ctx.volts(*pin) {
                None => "has no resistor to ground".to_string(),
                Some(v) if v > 2.04 => format!("is at {v:.2} V"),
                _ => continue,
            };
            let (name, label) = (ctx.reference(), ctx.pin_label(*pin));
            ctx.report(Severity::Warning, "usb-cc", &[&name, &label], || {
                format!("{label} {problem}: it needs 5.1k to ground, or a USB-C to USB-C cable will not switch on VBUS")
            });
        }
    }
    fn describe(&self) -> Value {
        json!({ "cc_pads": self.cc.len() })
    }
}

/// Only made for capacitors with a known voltage rating; the fabric handles video coupling itself.
pub(crate) struct Capacitor {
    volts_max: f64,
    pins: Vec<PinId>,
    over: bool,
}

impl Capacitor {
    pub fn new(volts_max: f64) -> Self {
        Self { volts_max, pins: Vec::new(), over: false }
    }
}

impl Part for Capacitor {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["1", "2"].iter().filter_map(|n| ctx.pin(n)).collect();
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let [a, b] = self.pins[..] else { return };
        let (Some(va), Some(vb)) = (ctx.volts(a), ctx.volts(b)) else { return };
        let (volts, limit) = ((va - vb).abs(), self.volts_max);
        // count each time it happens, not each time the voltage wobbles
        if std::mem::replace(&mut self.over, volts > limit) != self.over && self.over {
            let (name, net) = (ctx.reference(), ctx.net_name(if va.abs() > vb.abs() { a } else { b }));
            ctx.report(Severity::Error, "capacitor-voltage", &[&name, &net], || {
                format!("{name} on {net} sees {volts:.1} V but is rated for {limit:.1} V: it can fail short")
            });
        }
    }
}

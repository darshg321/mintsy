//! Transceivers for RS-485 and RS-422: a logic level on one side, the difference between two wires on the other.
//!
//! Everything passes edge by edge, so that whoever listens gets what the voltages on the pair really are: turned wires, two
//! drivers at a time, or a pair that nobody drives.
use board::{Ctx, Kind, Level, Model, Part, PartSpec, PinId, Severity};
use kit::electrical::wired;
use serde_json::{Value, json};

struct Rs485 {
    supply: [f64; 2],
    /// Below the first the receiver says low, above the second high.
    threshold: [f64; 2],
    /// Of each output of the driver.
    ohms: f64,
    input_ohms: f64,
    amps_max: f64,
    pins: Pins,
    /// What the receiver says now, `None` while it is switched off.
    says: Option<bool>,
    drives: Option<bool>,
}

#[derive(Default)]
struct Pins {
    /// Into the driver, and what switches it on.
    input: Option<PinId>,
    drive: Option<PinId>,
    /// Out of the receiver, and what switches that off.
    output: Option<PinId>,
    deaf: Option<PinId>,
    /// The pair that it drives and the one that it hears, true wire first. A half-duplex chip has one for both.
    sends: Option<[PinId; 2]>,
    hears: Option<[PinId; 2]>,
}

impl Rs485 {
    fn new(spec: &PartSpec) -> Self {
        let pair = |key: &str, otherwise: [f64; 2]| {
            let at = |index: usize| spec.params.get(key).and_then(|list| list.get(index)).and_then(Value::as_f64);
            [at(0).unwrap_or(otherwise[0]), at(1).unwrap_or(otherwise[1])]
        };
        Self {
            supply: pair("supply", [3.0, 3.6]),
            threshold: pair("threshold", [-0.2, -0.05]),
            ohms: spec.param_f64("driver_ohms", 17.0),
            input_ohms: spec.param_f64("input_ohms", 96e3),
            amps_max: spec.param_f64("driver_amps", 0.25),
            pins: Pins::default(),
            says: None,
            drives: None,
        }
    }
    fn high(ctx: &Ctx, pin: Option<PinId>) -> bool {
        pin.is_some_and(|pin| ctx.level(pin) == Level::High)
    }
    fn drive(&mut self, ctx: &mut Ctx) {
        let wanted = Self::high(ctx, self.pins.drive).then(|| Self::high(ctx, self.pins.input));
        let Some([a, b]) = self.pins.sends.filter(|_| wanted != self.drives) else { return };
        self.drives = wanted;
        let supply = wired(ctx, "VCC").and_then(|pin| ctx.volts(pin)).unwrap_or(self.supply[0]);
        match wanted {
            Some(high) => {
                ctx.drive(a, if high { supply } else { 0.0 }, self.ohms);
                ctx.drive(b, if high { 0.0 } else { supply }, self.ohms);
            }
            None => [a, b].into_iter().for_each(|pin| ctx.release(pin)),
        }
    }
    fn hear(&mut self, ctx: &mut Ctx) {
        let Some(output) = self.pins.output else { return };
        if Self::high(ctx, self.pins.deaf) {
            if self.says.take().is_some() {
                ctx.release(output);
            }
            return;
        }
        let across = self.pins.hears.map_or(0.0, |[a, b]| ctx.volts(a).unwrap_or(0.0) - ctx.volts(b).unwrap_or(0.0));
        let [low, high] = self.threshold;
        let now = if across >= high {
            true
        } else if across <= low {
            false
        } else {
            self.says.unwrap_or(true)
        };
        if self.says != Some(now) {
            self.says = Some(now);
            ctx.drive_logic(output, now);
        }
    }
}

impl Part for Rs485 {
    fn start(&mut self, ctx: &mut Ctx) {
        let pair = |ctx: &Ctx, [one, two]: [&str; 2]| Some([wired(ctx, one)?, wired(ctx, two)?]);
        let hears = pair(ctx, ["A", "B"]);
        self.pins = Pins {
            input: wired(ctx, "DI"),
            drive: wired(ctx, "DE"),
            output: wired(ctx, "RO"),
            deaf: wired(ctx, "RE"),
            sends: pair(ctx, ["Y", "Z"]).or(hears),
            hears,
        };
        if let (Some(supply), Some(ground)) = (ctx.soldered_pin("VCC"), ctx.soldered_pin("GND")) {
            ctx.require_power(supply, ground, self.supply[0], self.supply[1]);
            for pin in hears.into_iter().flatten() {
                ctx.pull(pin, ground, self.input_ohms);
            }
        }
        for pin in self.pins.sends.iter().chain(&hears).flatten() {
            // the standard lets the wires of a bus move between these voltages
            ctx.limit_volts(*pin, -8.0, 13.0);
            ctx.limit_amps(*pin, self.amps_max);
        }
        for pin in hears.into_iter().flatten() {
            ctx.watch_volts(pin);
        }
        if let Some(pin) = self.pins.input {
            ctx.want_edges(pin, true);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        (self.says, self.drives) = (None, None);
        if on {
            let supply = wired(ctx, "VCC").and_then(|pin| ctx.volts(pin)).unwrap_or(self.supply[0]);
            ctx.set_io(supply, 0.8, 2.0);
            self.drive(ctx);
            self.hear(ctx);
        }
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: Level) {
        if [self.pins.input, self.pins.drive].contains(&Some(pin)) {
            self.drive(ctx);
        } else if self.pins.deaf == Some(pin) {
            self.hear(ctx);
        }
    }
    fn on_volts(&mut self, ctx: &mut Ctx, _pin: PinId, _volts: Option<f64>) {
        self.hear(ctx);
        // two drivers against each other: neither gets the difference that a receiver needs
        if let (Some([a, b]), Some(high)) = (self.pins.sends, self.drives) {
            let across = ctx.volts(a).unwrap_or(0.0) - ctx.volts(b).unwrap_or(0.0);
            if (if high { across } else { -across }) < 0.2 && ctx.amps(a).abs().max(ctx.amps(b).abs()) > 0.02 {
                let name = ctx.reference();
                ctx.report(Severity::Error, Kind::Conflict, &[&name], || {
                    format!("something else drives the pair of {name} at the same time")
                });
            }
        }
    }
    fn describe(&self) -> Value {
        json!({ "sends": self.drives, "receives": self.says })
    }
}

/// `A` and `B` are the pair of a half-duplex chip. One with two pairs sends on `Y` and `Z`.
pub const RS485: Model = Model {
    name: "Rs485",
    roles: &["VCC", "GND", "DI", "DE", "RO", "RE", "A", "B", "Y", "Z", "NC"],
    required: &["VCC", "GND", "A", "B"],
    supplies: &[("VCC", "GND")],
    ..Model::CHIP
};

board::module! { parts: { &RS485 => |spec| Some(Box::new(Rs485::new(spec))) } }

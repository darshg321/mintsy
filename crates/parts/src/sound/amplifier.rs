//! `SpeakerAmp`: a class D amplifier with analog inputs and bridged outputs, mono or stereo, as the PAM8403.
use super::bridge::Bridge;
use super::{Inputs, declare_supplies};
use crate::electrical::{Consumer, rounded, wired};
use board::{Branch, Ctx, Level, Ns, Part, PartSpec, PinId, Severity, Sound};
use library::Figures;
use serde_json::{Map, Value, json};

struct Sheet {
    /// From an input pin to the difference between the outputs.
    gain: f64,
    input_ohms: f64,
    /// Share of the supply at which the inputs rest.
    rest: f64,
    output_ohms: f64,
    supply_amps: f64,
    /// Resistor from the enable pins to the supply, 0 if there is none.
    enable_pull_up: f64,
    /// From power-up to the first sound.
    start_up: Ns,
}

struct Channel {
    /// Plus and minus input, each with the resistor to the resting voltage behind it.
    inputs: [Option<(PinId, Branch)>; 2],
    bridge: Bridge,
}

pub(super) struct SpeakerAmp {
    model: String,
    params: Map<String, Value>,
    sheet: Sheet,
    inputs: Inputs,
    supply: Option<PinId>,
    /// Shutdown and mute, both active low.
    enables: [Option<PinId>; 2],
    channels: Vec<Channel>,
    consumer: Consumer,
    powered: bool,
    started: bool,
    /// Resting voltage as applied to the inputs.
    rest: f64,
}

/// More than this between the outputs without a signal is no offset any more.
const OFFSET_MAX: f64 = 0.5;
const START: u32 = 1;

impl SpeakerAmp {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::of(&spec.model, &spec.params);
        let sheet = Sheet {
            gain: figures.number("gain"),
            input_ohms: figures.number("input_ohms").max(1.0),
            rest: figures.number("rest_share"),
            output_ohms: figures.number("rds_on"),
            supply_amps: figures.number("supply_amps"),
            enable_pull_up: figures.number("enable_pull_up"),
            start_up: figures.micros("start_us"),
        };
        Self {
            model: spec.model.clone(),
            params: spec.params.clone(),
            sheet,
            inputs: Inputs::new(&figures),
            supply: None,
            enables: [None; 2],
            channels: Vec::new(),
            consumer: Consumer::default(),
            powered: false,
            started: false,
            rest: 0.0,
        }
    }
    fn is_enabled(&self, ctx: &mut Ctx) -> bool {
        let mut enabled = true;
        for pin in self.enables.into_iter().flatten() {
            // the pull-up inside also works when nothing is soldered to the pin
            let open = !ctx.is_soldered(pin) && self.sheet.enable_pull_up > 0.0;
            let level = if open { Level::High } else { ctx.level(pin) };
            enabled &= level == Level::High;
            if level == Level::Floating {
                let (name, label) = (ctx.reference(), ctx.pin_label(pin));
                ctx.report(Severity::Warning, "amplifier-enable-floating", &[&name, &label], || {
                    format!("{label} floats: nobody can tell whether {name} plays. Drive it, or tie it to the supply")
                });
            }
        }
        enabled
    }
    /// Voltages at rest: the inputs, and what the outputs make of a direct voltage there.
    fn apply(&mut self, ctx: &mut Ctx) {
        let Some(supply) = self.supply.filter(|_| self.powered) else { return };
        let volts = ctx.volts(supply).unwrap_or(0.0);
        let enabled = self.started && self.is_enabled(ctx);
        self.consumer.set(ctx, if enabled { self.sheet.supply_amps } else { 0.0 });
        let rest = if enabled { volts * self.sheet.rest } else { 0.0 };
        let moved = (rest - self.rest).abs() > 1e-3;
        self.rest = rest;
        for channel in &mut self.channels {
            for (_, resistor) in channel.inputs.iter().flatten() {
                if !enabled {
                    ctx.open_branch(*resistor);
                } else if moved {
                    ctx.close_branch(*resistor, self.sheet.input_ohms, volts - rest);
                }
            }
            if !enabled {
                channel.bridge.off(ctx);
                continue;
            }
            // a pin behind a capacitor follows the resistor to the resting voltage
            let [plus, minus] = channel
                .inputs
                .each_ref()
                .map(|input| input.as_ref().and_then(|(pin, _)| ctx.volts(*pin)).map_or(0.0, |volts| volts - rest));
            let offset = self.sheet.gain * (plus - minus);
            // microvolts from the solver are no offset
            channel.bridge.rest(ctx, volts, if offset.abs() < 0.01 { 0.0 } else { offset });
        }
    }
}

impl Part for SpeakerAmp {
    fn start(&mut self, ctx: &mut Ctx) {
        let figures = Figures::of(&self.model, &self.params);
        if !declare_supplies(ctx, &self.model, &figures) {
            return;
        }
        let ground = wired(ctx, "PGND").or(wired(ctx, "GND"));
        let power = wired(ctx, "PVDD").or(wired(ctx, "VDD"));
        let (Some(power), Some(ground)) = (power, ground) else { return };
        self.supply = Some(power);
        self.consumer = Consumer::new(Some(power));
        self.enables = ["SHDN", "MUTE"].map(|name| ctx.pin(name));
        if self.sheet.enable_pull_up > 0.0 {
            for pin in self.enables.into_iter().flatten() {
                ctx.pull(pin, power, self.sheet.enable_pull_up);
            }
        }
        for number in ["1", "2"] {
            let pin = |ctx: &Ctx, name: &str| wired(ctx, &format!("{number}{name}"));
            let outputs = ["OUT+", "OUT-"].map(|name| pin(ctx, name));
            let inputs = ["IN+", "IN-"].map(|name| pin(ctx, name).map(|pin| (pin, ctx.branch(power, pin))));
            if outputs.iter().any(Option::is_some) {
                let bridge = Bridge::new(ctx, power, ground, outputs, self.sheet.output_ohms);
                self.channels.push(Channel { inputs, bridge });
            }
        }
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        (self.powered, self.started) = (on, false);
        self.rest = 0.0;
        if on {
            let pins: Vec<Option<PinId>> = self.enables.to_vec();
            self.inputs.apply(ctx, self.supply, &pins);
            let highest = self.supply.and_then(|pin| ctx.volts(pin)).unwrap_or(0.0) + 0.3;
            for (pin, _) in self.channels.iter().flat_map(|channel| channel.inputs.iter().flatten()) {
                ctx.limit_volts(*pin, -0.3, highest);
            }
            ctx.after(self.sheet.start_up, START);
            return;
        }
        ctx.cancel(START);
        self.consumer.forget();
        for channel in &mut self.channels {
            channel.bridge.off(ctx);
            for (_, resistor) in channel.inputs.iter().flatten() {
                ctx.open_branch(*resistor);
            }
        }
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: Level) {
        if self.enables.contains(&Some(pin)) {
            self.apply(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.started = true;
        self.apply(ctx);
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.apply(ctx);
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let name = ctx.reference();
        for channel in &self.channels {
            let offset = channel.bridge.offset();
            if offset.abs() < OFFSET_MAX {
                continue;
            }
            let worst = channel.inputs.iter().flatten().map(|(pin, _)| (*pin, ctx.volts(*pin).unwrap_or(self.rest)));
            let worst = worst.max_by(|a, b| (a.1 - self.rest).abs().total_cmp(&(b.1 - self.rest).abs()));
            let Some((pin, volts)) = worst else { continue };
            let (label, net, rest) = (ctx.pin_label(pin), ctx.net_name(pin), self.rest);
            ctx.report(Severity::Error, "amplifier-input-dc", &[&name, &label], || {
                format!(
                    "{label} rests at {rest:.2} V by itself, but {net} holds it at {volts:.2} V. {name} amplifies that like a signal: \
                     {:.1} V of direct current stay on its output and little or no sound is left. The input needs a coupling \
                     capacitor in series",
                    offset.abs()
                )
            });
        }
    }
    fn on_sound(&mut self, ctx: &mut Ctx, pin: PinId, sound: &Sound) {
        let Sheet { gain, input_ohms, .. } = self.sheet;
        for channel in &mut self.channels {
            for (input, sign) in channel.inputs.iter().zip([1.0, -1.0]) {
                if input.as_ref().is_some_and(|(own, _)| *own == pin) {
                    // resistors on the way and the one inside set the gain together
                    let gain = (sign * gain * input_ohms / (input_ohms + sound.ohms)) as f32;
                    let volts: Vec<f32> = sound.volts.iter().map(|volts| volts * gain).collect();
                    channel.bridge.play(ctx, sound.start, sound.rate, &volts);
                }
            }
        }
    }
    fn describe(&self) -> Value {
        let channels = self.channels.iter().map(|channel| {
            json!({
                "on": channel.bridge.is_on(), "peak_volts": rounded(channel.bridge.peak()),
                "offset_volts": rounded(channel.bridge.offset()),
            })
        });
        json!({ "channels": channels.collect::<Vec<_>>() })
    }
}

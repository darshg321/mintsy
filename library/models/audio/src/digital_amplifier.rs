//! `I2sAmp`: an amplifier with an I2S input for one speaker, as the MAX98357A.
use super::bridge::Bridge;
use super::receiver::Receiver;
use super::{Inputs, declare_supplies, from_decibels};
use board::{Branch, Ctx, Figures, I2sFrame, I2sPins, I2sTarget, Part, PartSpec, PinId};
use kit::electrical::{Consumer, rounded, wired};
use serde_json::{Map, Value, json};
use std::f64::consts::SQRT_2;

const FLUSH: u32 = 1;

struct Sheet {
    /// Full scale of the converter before the amplifier, in dB above 1 V rms.
    reference_dbv: f64,
    /// Gain in dB for the five ways to wire `GAIN_SLOT`: to ground, through a resistor to ground, open, through a
    /// resistor to the supply, to the supply.
    gains: Vec<f64>,
    /// Voltages at `SD_MODE` above which it plays both channels, the right one, the left one.
    mode_volts: Vec<f64>,
    mode_pull_down: f64,
    gain_ohms: f64,
    output_ohms: f64,
    supply_amps: f64,
    standby_amps: f64,
}

/// Which samples it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    Off,
    Both,
    Right,
    Left,
}

pub(super) struct I2sAmp {
    params: Map<String, Value>,
    sheet: Sheet,
    inputs: Inputs,
    pins: Option<I2sPins>,
    supply: Option<PinId>,
    mode: Option<PinId>,
    gain: Option<(PinId, Branch)>,
    bridge: Option<Bridge>,
    receiver: Receiver,
    consumer: Consumer,
    channel: Channel,
}

impl I2sAmp {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        let sheet = Sheet {
            reference_dbv: figures.number("reference_dbv"),
            gains: figures.list("gains"),
            mode_volts: figures.list("mode_volts"),
            mode_pull_down: figures.number("mode_pull_down").max(1.0),
            gain_ohms: figures.number("gain_ohms").max(1.0),
            output_ohms: figures.number("rds_on"),
            supply_amps: figures.number("supply_amps"),
            standby_amps: figures.number("standby_amps"),
        };
        let mut receiver = Receiver::new(&figures);
        receiver.philips = figures.value("left_justified").and_then(Value::as_bool) != Some(true);
        Self {
            params: spec.params.clone(),
            sheet,
            inputs: Inputs::new(&figures),
            pins: None,
            supply: None,
            mode: None,
            gain: None,
            bridge: None,
            receiver,
            consumer: Consumer::default(),
            channel: Channel::Off,
        }
    }
    fn selected(&self, ctx: &Ctx) -> Channel {
        let volts = self.mode.and_then(|pin| ctx.volts(pin)).unwrap_or(0.0);
        // from the highest trip point down
        let above = self.sheet.mode_volts.iter().filter(|trip| volts > **trip).count();
        [Channel::Off, Channel::Both, Channel::Right, Channel::Left].get(above).copied().unwrap_or(Channel::Left)
    }
    fn decibels(&self, ctx: &Ctx, supply: f64) -> f64 {
        let volts = self.gain.as_ref().and_then(|(pin, _)| ctx.volts(*pin)).unwrap_or(supply / 2.0);
        // the middle of the gaps between the trip points of the data sheet
        let band = [0.125, 0.375, 0.625, 0.875].iter().filter(|share| volts > **share * supply).count();
        self.sheet.gains.get(band).copied().unwrap_or(0.0)
    }
    fn sleep(&mut self, ctx: &mut Ctx) {
        if let Some(bridge) = &mut self.bridge {
            bridge.off(ctx); // "the outputs go into a high-impedance state"
        }
        self.consumer.set(ctx, if self.channel == Channel::Off { 0.0 } else { self.sheet.standby_amps });
    }
}

impl Part for I2sAmp {
    fn start(&mut self, ctx: &mut Ctx) {
        let figures = Figures::new(&self.params);
        if !declare_supplies(ctx, &crate::I2SAMP, &figures) {
            return;
        }
        let (Some(supply), Some(ground)) = (wired(ctx, "VDD"), wired(ctx, "GND")) else { return };
        self.supply = Some(supply);
        self.consumer = Consumer::new(Some(supply));
        if let (Some(clock), Some(select), Some(data)) = (ctx.pin("BCLK"), ctx.pin("LRCLK"), ctx.pin("DIN")) {
            self.pins = Some(I2sPins { clock, select, data, sends: false });
        }
        self.mode = wired(ctx, "SD_MODE");
        if let Some(pin) = self.mode {
            ctx.pull(pin, ground, self.sheet.mode_pull_down);
        }
        self.gain = wired(ctx, "GAIN_SLOT").map(|pin| (pin, ctx.branch(supply, pin)));
        let outputs = ["OUTP", "OUTN"].map(|name| wired(ctx, name));
        self.bridge = Some(Bridge::new(ctx, supply, ground, outputs, self.sheet.output_ohms));
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.receiver.restart();
        self.receiver.flush();
        if on {
            let bus = self.pins.map(|pins| [Some(pins.clock), Some(pins.select), Some(pins.data)]).unwrap_or_default();
            self.inputs.apply(ctx, self.supply, &[bus[0], bus[1], bus[2], self.mode]);
            let volts = self.supply.and_then(|pin| ctx.volts(pin)).unwrap_or(0.0);
            if let Some((_, resistor)) = &self.gain {
                ctx.close_branch(*resistor, self.sheet.gain_ohms, volts / 2.0);
            }
            return;
        }
        // without this it would go to sleep in the dark, and take the current for that from a supply that is not there
        ctx.cancel(FLUSH);
        self.consumer.forget();
        if let Some((_, resistor)) = &self.gain {
            ctx.open_branch(*resistor);
        }
        if let Some(bridge) = &mut self.bridge {
            bridge.off(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        if let (Some(done), Some(bridge)) = (self.receiver.flush(), &mut self.bridge) {
            bridge.play_left(ctx, done);
        }
        self.sleep(ctx);
    }
    fn i2s(&mut self) -> Option<&mut dyn I2sTarget> {
        self.pins.is_some().then_some(self as &mut dyn I2sTarget)
    }
    fn describe(&self) -> Value {
        let plays = match self.channel {
            Channel::Off => "off",
            Channel::Both => "both channels",
            Channel::Right => "right",
            Channel::Left => "left",
        };
        json!({
            "plays": plays, "on": self.bridge.as_ref().is_some_and(Bridge::is_on), "frames": self.receiver.frames(),
            "sample_rate": self.receiver.rate(), "peak_volts": rounded(self.bridge.as_ref().map_or(0.0, Bridge::peak)),
        })
    }
}

impl I2sTarget for I2sAmp {
    fn pins(&self) -> I2sPins {
        self.pins.unwrap_or(I2sPins { clock: PinId(u32::MAX), select: PinId(u32::MAX), data: PinId(u32::MAX), sends: false })
    }
    fn frames(&mut self, ctx: &mut Ctx, frames: &[I2sFrame], _answers: &mut [[Option<i32>; 2]]) {
        let supply = self.supply.and_then(|pin| ctx.volts(pin)).unwrap_or(0.0);
        self.channel = self.selected(ctx);
        let peak = (from_decibels(self.sheet.reference_dbv + self.decibels(ctx, supply)) * SQRT_2) as f32;
        let channel = self.channel;
        if channel == Channel::Off {
            self.sleep(ctx);
        }
        let Some(bridge) = &mut self.bridge else { return };
        if channel != Channel::Off {
            bridge.rest(ctx, supply, 0.0);
            self.consumer.set(ctx, self.sheet.supply_amps);
        }
        self.receiver.take(
            ctx,
            frames,
            FLUSH,
            |_, _| true,
            |[left, right]| {
                let sample = match channel {
                    Channel::Off => 0.0,
                    Channel::Both => (left + right) / 2.0,
                    Channel::Right => right,
                    Channel::Left => left,
                };
                [sample * peak, 0.0]
            },
            |ctx, done| bridge.play_left(ctx, done),
        );
    }
}

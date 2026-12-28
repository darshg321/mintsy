//! `I2sDac`: a stereo converter with line outputs, as the PCM5102A.
use super::receiver::Receiver;
use super::stretch::Done;
use super::{Inputs, declare_supplies};
use crate::electrical::{rounded, wired};
use board::{Clock, Ctx, I2sFrame, I2sPins, I2sTarget, Kind, Level, Part, PartSpec, PinId, Severity, Sound};
use library::Figures;
use serde_json::{Value, json};
use std::f64::consts::SQRT_2;

const FLUSH: u32 = 1;

struct Sheet {
    /// Peak voltage of a full scale sine.
    full_scale: f32,
    /// Share of the supply at which the outputs rest; 0 for a chip with a charge pump.
    rest: f64,
    output_ohms: f64,
    /// Frequencies of the system clock, as multiples of the sample rate.
    multiples: Vec<f64>,
    /// Without a system clock: bit clocks per half frame, and hertz, that its own PLL needs.
    pll_slots: Vec<f64>,
    pll_min_hz: f64,
    supply_amps: f64,
}

pub(super) struct I2sDac {
    model: String,
    params: serde_json::Map<String, Value>,
    sheet: Sheet,
    inputs: Inputs,
    pins: Option<I2sPins>,
    outputs: [Option<PinId>; 2],
    supply: Option<PinId>,
    format: Option<PinId>,
    mute: Option<PinId>,
    system_clock: Option<PinId>,
    receiver: Receiver,
    /// The soft mute, in dB: one per frame, on its way to 0 or `DEEP`.
    muted: usize,
    /// Gain for each of those.
    gains: Vec<f32>,
    /// Loudest voltage of the last stretch.
    peak: f32,
}

/// 9.3.3 of the PCM5102A data sheet: 104 steps of 1 dB.
const DEEP: usize = 104;

impl I2sDac {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::of(&spec.model, &spec.params);
        let sheet = Sheet {
            full_scale: (figures.number("full_scale_volts") * SQRT_2) as f32,
            rest: figures.number("rest_share"),
            output_ohms: figures.number("output_ohms").max(1.0),
            multiples: figures.list("system_clock_multiples"),
            pll_slots: figures.list("pll_slots"),
            pll_min_hz: figures.number("pll_min_hz"),
            supply_amps: figures.number("supply_amps"),
        };
        let gains = (0..=DEEP).map(|db| if db == DEEP { 0.0 } else { super::from_decibels(-(db as f64)) as f32 });
        Self {
            model: spec.model.clone(),
            params: spec.params.clone(),
            sheet,
            inputs: Inputs::new(&figures),
            pins: None,
            outputs: [None; 2],
            supply: None,
            format: None,
            mute: None,
            system_clock: None,
            receiver: Receiver::new(&figures),
            muted: 0,
            gains: gains.collect(),
            peak: 0.0,
        }
    }
    fn is_muted(&self, ctx: &Ctx) -> bool {
        self.mute.is_some_and(|pin| ctx.level(pin) != Level::High)
    }
}

/// What the chip makes its conversion clock from.
fn has_clock(ctx: &mut Ctx, sheet: &Sheet, pin: Option<PinId>, frame: &I2sFrame) -> bool {
    let Some(pin) = pin else { return true };
    let (name, label) = (ctx.reference(), ctx.pin_label(pin));
    if let Some(hertz) = ctx.clock(pin).as_ref().map(Clock::hz) {
        let ratio = hertz / f64::from(frame.rate.max(1));
        // "with +-4% tolerance", 9.3.5.2
        let good = sheet.multiples.iter().any(|multiple| (ratio - multiple).abs() <= multiple * 0.04);
        if !good {
            ctx.report(Severity::Error, Kind::Silent, &[&name], || {
                format!(
                    "{label} gets {:.3} MHz, {ratio:.1} times the sample rate, which {name} cannot use as its system clock: no sound",
                    hertz / 1e6
                )
            });
        }
        return good;
    }
    let bit_clock = 2.0 * f64::from(frame.slot) * f64::from(frame.rate);
    let why = match ctx.level(pin) {
        Level::Floating => format!("{label} floats. {name} takes it for a system clock; tie it to GND if there is none"),
        Level::High => format!("{label} is high. {name} waits for a system clock; without one the pin must be at GND"),
        // table 11
        Level::Low if !sheet.pll_slots.contains(&f64::from(frame.slot)) || bit_clock < sheet.pll_min_hz * 0.97 => format!(
            "{name} has no system clock ({label} is low) and cannot make one from this bit clock: it takes 32 or 64 clocks per \
             frame and at least {:.3} MHz, and gets {} at {:.3} MHz",
            sheet.pll_min_hz / 1e6,
            2 * u32::from(frame.slot),
            bit_clock / 1e6
        ),
        Level::Low => return true,
    };
    ctx.report(Severity::Error, Kind::Silent, &[&name], || format!("{why}: no sound"));
    false
}

fn play(ctx: &mut Ctx, outputs: [Option<PinId>; 2], ohms: f64, peak: &mut f32, (start, rate, channels): Done) {
    *peak = channels.iter().flat_map(|volts| volts.iter()).fold(0.0, |peak, volts| volts.abs().max(peak));
    for (pin, volts) in outputs.into_iter().zip(channels) {
        if let Some(pin) = pin {
            ctx.send_sound(pin, Sound { start, rate, volts, ohms });
        }
    }
}

impl Part for I2sDac {
    fn start(&mut self, ctx: &mut Ctx) {
        let figures = Figures::of(&self.model, &self.params);
        if !declare_supplies(ctx, &self.model, &figures) {
            return;
        }
        if let (Some(clock), Some(select), Some(data)) = (ctx.pin("BCK"), ctx.pin("LRCK"), ctx.pin("DIN")) {
            self.pins = Some(I2sPins { clock, select, data, sends: false });
        }
        self.outputs = ["OUTL", "OUTR"].map(|name| wired(ctx, name));
        self.supply = wired(ctx, "DVDD").or(wired(ctx, "AVDD"));
        (self.format, self.mute, self.system_clock) = (ctx.pin("FMT"), ctx.pin("XSMT"), ctx.pin("SCK"));
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.receiver.restart();
        (self.muted, self.peak) = (DEEP, 0.0);
        if !on {
            self.receiver.flush();
            return;
        }
        let bus = self.pins.map(|pins| [Some(pins.clock), Some(pins.select), Some(pins.data)]).unwrap_or_default();
        let inputs = [bus[0], bus[1], bus[2], self.format, self.mute, self.system_clock];
        self.inputs.apply(ctx, self.supply, &inputs);
        let supply = self.supply.and_then(|pin| ctx.volts(pin)).unwrap_or(3.3);
        for pin in self.outputs.into_iter().flatten() {
            ctx.limit_volts(pin, -supply - 0.3, supply + 0.3);
            ctx.drive(pin, self.sheet.rest * supply, self.sheet.output_ohms);
        }
        if let Some(pin) = self.supply {
            ctx.load(pin, self.sheet.supply_amps);
        }
        self.receiver.philips = self.format.is_none_or(|pin| ctx.level(pin) != Level::High);
    }
    fn on_level(&mut self, _ctx: &mut Ctx, pin: PinId, level: Level) {
        if Some(pin) == self.format {
            self.receiver.philips = level != Level::High;
            self.receiver.restart();
        } else if Some(pin) == self.system_clock {
            self.receiver.restart();
        }
    }
    fn on_clock(&mut self, _ctx: &mut Ctx, pin: PinId, _clock: Option<&Clock>) {
        if Some(pin) == self.system_clock {
            self.receiver.restart();
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        if let Some(done) = self.receiver.flush() {
            play(ctx, self.outputs, self.sheet.output_ohms, &mut self.peak, done);
        }
    }
    fn i2s(&mut self) -> Option<&mut dyn I2sTarget> {
        self.pins.is_some().then_some(self as &mut dyn I2sTarget)
    }
    fn describe(&self) -> Value {
        json!({
            "frames": self.receiver.frames(), "sample_rate": self.receiver.rate(), "peak_volts": rounded(f64::from(self.peak)),
            "muted": self.muted >= DEEP,
        })
    }
}

impl I2sTarget for I2sDac {
    fn pins(&self) -> I2sPins {
        self.pins.unwrap_or(I2sPins { clock: PinId(u32::MAX), select: PinId(u32::MAX), data: PinId(u32::MAX), sends: false })
    }
    fn frames(&mut self, ctx: &mut Ctx, frames: &[I2sFrame], _answers: &mut [[Option<i32>; 2]]) {
        let muted = self.is_muted(ctx);
        if let Some(pin) = self.mute.filter(|pin| muted && ctx.level(*pin) == Level::Floating) {
            let (name, label) = (ctx.reference(), ctx.pin_label(pin));
            ctx.report(Severity::Error, Kind::Silent, &[&name], || {
                format!("{label} floats, and {name} is silent while it is not high: tie it to the supply")
            });
        }
        let Self { sheet, receiver, gains, muted: step, peak, outputs, system_clock, .. } = self;
        receiver.take(
            ctx,
            frames,
            FLUSH,
            |ctx, frame| has_clock(ctx, sheet, *system_clock, frame),
            |heard| {
                *step = if muted { (*step + 1).min(DEEP) } else { step.saturating_sub(1) };
                heard.map(|sample| sample * sheet.full_scale * gains[*step])
            },
            |ctx, done| play(ctx, *outputs, sheet.output_ohms, peak, done),
        );
    }
}

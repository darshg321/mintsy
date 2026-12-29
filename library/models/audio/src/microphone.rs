//! Digital microphones: `PdmMic` sends the bits of its modulator, `I2sMic` finished samples.
use super::heard::{Heard, Noise};
use super::{Inputs, declare_supplies, from_decibels};
use board::{
    Ctx, Figures, I2sFrame, I2sPins, I2sTarget, Kind, Level, Model, Ns, Part, PartSpec, PdmTarget, PinId, Setting, Severity,
};
use kit::electrical::wired;
use serde_json::{Map, Value};
use std::f64::consts::SQRT_2;

/// Without a clock for this long a microphone sleeps.
const LOST: Ns = 1_000_000;

/// What both kinds have in common.
struct Body {
    model: &'static Model,
    params: Map<String, Value>,
    inputs: Inputs,
    supply: Option<PinId>,
    /// L/R pin: low or high chooses the half of the line that it talks in.
    side: Option<PinId>,
    side_pull_down: f64,
    second: bool,
    /// Output for a pascal, 1.0 = full scale. A sine of 1 Pa rms gives `sensitivity` dB below a full scale sine.
    per_pascal: f64,
    /// Rms value of its own noise in the band that the data sheet looks at, and how much of it is wanted.
    noise: f64,
    noise_share: f64,
    hiss: Noise,
    heard: Heard,
    /// From the first clock, or from power-up if that is later, until it says something.
    wake: Ns,
    start_up: Ns,
    /// Power-up is over then.
    ready: Ns,
    /// It has been clocked without a break since, and until.
    since: Ns,
    until: Ns,
    powered: bool,
}

impl Body {
    fn new(spec: &PartSpec, model: &'static Model) -> Self {
        let figures = Figures::new(&spec.params);
        let sensitivity = figures.number("sensitivity_dbfs");
        Self {
            model,
            params: spec.params.clone(),
            inputs: Inputs::new(&figures),
            supply: None,
            side: None,
            side_pull_down: figures.number("side_pull_down"),
            second: false,
            per_pascal: from_decibels(sensitivity) / SQRT_2,
            noise: from_decibels(sensitivity - figures.number("snr_db")) / SQRT_2,
            noise_share: 0.0,
            hiss: Noise::new(&spec.reference),
            heard: Heard::default(),
            wake: figures.micros("wake_us"),
            start_up: figures.micros("start_us"),
            ready: 0,
            since: 0,
            until: 0,
            powered: false,
        }
    }
    fn start(&mut self, ctx: &mut Ctx) {
        let figures = Figures::new(&self.params);
        if !declare_supplies(ctx, self.model, &figures) {
            return;
        }
        self.supply = wired(ctx, "VDD");
        self.side = ctx.pin("LR");
        if let (Some(side), Some(ground)) = (self.side.filter(|_| self.side_pull_down > 0.0), wired(ctx, "GND")) {
            ctx.pull(side, ground, self.side_pull_down);
        }
    }
    fn power(&mut self, ctx: &mut Ctx, on: bool, bus: &[Option<PinId>]) {
        self.powered = on;
        if on {
            self.inputs.apply(ctx, self.supply, &[bus, &[self.side]].concat());
            self.ready = ctx.now() + self.start_up;
            self.second = self.side.is_some_and(|pin| ctx.level(pin) == Level::High);
        }
    }
    fn level(&mut self, pin: PinId, level: Level) {
        if Some(pin) == self.side {
            self.second = level == Level::High;
        }
    }
    /// Clocks came for `length` up to now. Returns when they began, and from when on there is sound in them.
    fn clocked(&mut self, ctx: &mut Ctx, length: Ns) -> (Ns, Ns) {
        let now = ctx.now();
        let begin = now.saturating_sub(length);
        if begin > self.until + LOST || self.until == 0 {
            self.since = begin;
        }
        self.until = now;
        if let Some(pin) = self.side.filter(|pin| ctx.level(*pin) == Level::Floating) {
            let (name, label) = (ctx.reference(), ctx.pin_label(pin));
            ctx.report(Severity::Warning, Kind::Level, &[&name], || {
                format!("{label} floats: tie it to GND or to the supply, it chooses in which half of the clock {name} talks")
            });
        }
        (begin, self.since.max(self.ready) + self.wake)
    }
    fn set(&mut self, key: &str, value: &Value) -> Result<(), String> {
        if key == "noise" {
            let share = value.as_f64().or(value.as_bool().map(|on| f64::from(u8::from(on))));
            self.noise_share =
                share.filter(|share| (0.0..=1000.0).contains(share)).ok_or("noise must be true, false or a factor")?;
            return Ok(());
        }
        self.heard.set(key, value).unwrap_or_else(|| Err(format!("no setting named {key}")))
    }
    fn describe(&self, clock: &str, value: u32) -> Value {
        let mut state = self.heard.describe();
        state["side"] = if self.second { "high" } else { "low" }.into();
        state[clock] = value.into();
        state
    }
}

// ---- PDM -------------------------------------------------------------------------------------------------------

pub(super) struct PdmMic {
    body: Body,
    pins: Option<[PinId; 2]>,
    /// Clock ranges in hertz in which it works, and the frequency below which it sleeps.
    clocks: Vec<[f64; 2]>,
    sleep_hz: f64,
    /// Output without a sound, as a share of full scale.
    direct: f64,
    /// The two integrators of the modulator.
    first: f64,
    second: f64,
    clock_hz: u32,
}

impl PdmMic {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        Self {
            body: Body::new(spec, &crate::PDMMIC),
            pins: None,
            clocks: figures.list("clock_hz").as_chunks::<2>().0.to_vec(),
            sleep_hz: figures.number("sleep_hz"),
            direct: figures.number("dc_offset"),
            first: 0.0,
            second: 0.0,
            clock_hz: 0,
        }
    }
    /// One bit of a second-order modulator: an integrator over the error, one more over that, and a comparator. The real
    /// ones are of fourth order, which moves more noise out of hearing; a data sheet's noise is added instead.
    fn bit(&mut self, input: f64) -> bool {
        let high = self.second >= 0.0;
        let out = if high { 1.0 } else { -1.0 };
        // clamped: a sound beyond full scale must not wind them up
        self.first = (self.first + input - out).clamp(-4.0, 4.0);
        self.second = (self.second + self.first - out).clamp(-8.0, 8.0);
        high
    }
    fn judge_clock(&self, ctx: &mut Ctx, hz: f64) {
        if self.clocks.iter().any(|[low, high]| (low * 0.97..=high * 1.03).contains(&hz)) {
            return;
        }
        let name = ctx.reference();
        let ranges: Vec<String> = self.clocks.iter().map(|[low, high]| format!("{} to {}", low / 1e6, high / 1e6)).collect();
        ctx.report(Severity::Warning, Kind::Silent, &[&name, "clock"], || {
            let effect = if hz <= self.sleep_hz { "it sleeps and says nothing" } else { "what it says then is not specified" };
            format!("{name} is clocked at {} MHz but works from {} MHz: {effect}", hz / 1e6, ranges.join(" and from "))
        });
    }
}

impl Part for PdmMic {
    fn start(&mut self, ctx: &mut Ctx) {
        self.body.start(ctx);
        self.pins = ctx.pin("CLK").zip(ctx.pin("DATA")).map(|(clock, data)| [clock, data]);
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        (self.first, self.second, self.clock_hz) = (0.0, 0.0, 0);
        let pins = self.pins.map_or([None; 2], |pins| pins.map(Some));
        self.body.power(ctx, on, &pins);
    }
    fn on_level(&mut self, _ctx: &mut Ctx, pin: PinId, level: Level) {
        self.body.level(pin, level);
    }
    fn pdm(&mut self) -> Option<&mut dyn PdmTarget> {
        self.pins.is_some().then_some(self as &mut dyn PdmTarget)
    }
    fn describe(&self) -> Value {
        self.body.describe("clock_hz", self.clock_hz)
    }
    fn settings(&self) -> Vec<Setting> {
        Heard::settings()
    }
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        self.body.set(key, value)
    }
}

impl PdmTarget for PdmMic {
    fn pins(&self) -> [PinId; 2] {
        self.pins.unwrap_or([PinId(u32::MAX); 2])
    }
    fn rising(&self) -> bool {
        self.body.second
    }
    fn bits(&mut self, ctx: &mut Ctx, clock_hz: u32, out: &mut [u8]) {
        let hz = f64::from(clock_hz.max(1));
        if clock_hz != self.clock_hz {
            self.clock_hz = clock_hz;
            self.judge_clock(ctx, hz);
        }
        let step = 8e9 / hz;
        let (begin, sounds_from) = self.body.clocked(ctx, (out.len() as f64 * step) as Ns);
        // the data sheet counts noise up to 20 kHz only; one value per byte spreads it up to a 16th of the clock
        let noise = self.body.noise * self.body.noise_share * (hz / 16.0 / 20e3).sqrt();
        for (index, byte) in out.iter_mut().enumerate() {
            let time = begin + (index as f64 * step) as Ns;
            if hz <= self.sleep_hz || time < sounds_from {
                *byte = 0; // high impedance; the line has lost its charge
                continue;
            }
            // sound changes little within the few microseconds of a byte
            let mut input = (self.body.heard.pascal(time) * self.body.per_pascal).clamp(-1.0, 1.0) + self.direct;
            if noise > 0.0 {
                input += noise * self.body.hiss.next();
            }
            *byte = (0..8).fold(0, |bits, _| bits << 1 | u8::from(self.bit(input)));
        }
    }
}

// ---- I2S -------------------------------------------------------------------------------------------------------

pub(super) struct I2sMic {
    body: Body,
    pins: Option<I2sPins>,
    /// Ranges of the sample rate in which it works.
    rates: Vec<[f64; 2]>,
    /// Bits of a sample.
    bits: u32,
    judged: Option<(u32, u8, bool)>,
    works: bool,
}

impl I2sMic {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        Self {
            body: Body::new(spec, &crate::I2SMIC),
            pins: None,
            rates: figures.list("sample_rate").as_chunks::<2>().0.to_vec(),
            bits: (figures.number("bits") as u32).clamp(1, 32),
            judged: None,
            works: false,
        }
    }
    fn judge(&self, ctx: &mut Ctx, frame: &I2sFrame) -> bool {
        let name = ctx.reference();
        let rate = f64::from(frame.rate);
        if frame.slot != 32 {
            let clocks = u32::from(frame.slot) * 2;
            ctx.report(Severity::Error, Kind::Silent, &[&name, "frame"], || {
                format!("{name} gets {clocks} bit clocks per frame but needs 64: it does not work")
            });
            return false;
        }
        if !self.rates.iter().any(|[low, high]| (low * 0.97..=high * 1.03).contains(&rate)) {
            let ranges: Vec<String> = self.rates.iter().map(|[low, high]| format!("{} to {}", low / 1e3, high / 1e3)).collect();
            ctx.report(Severity::Error, Kind::Silent, &[&name, "rate"], || {
                format!("{name} is read at {} kHz, but it only works from {} kHz", rate / 1e3, ranges.join(" and from "))
            });
            return false;
        }
        if !frame.delayed {
            ctx.report(Severity::Warning, Kind::Signal, &[&name], || {
                format!("{name} sends in Philips (standard I2S) format, but the firmware reads left-justified: every sample is one bit off")
            });
        }
        true
    }
}

impl Part for I2sMic {
    fn start(&mut self, ctx: &mut Ctx) {
        self.body.start(ctx);
        if let (Some(clock), Some(select), Some(data)) = (ctx.pin("SCK"), ctx.pin("WS"), ctx.pin("SD")) {
            self.pins = Some(I2sPins { clock, select, data, sends: true });
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.judged = None;
        let bus = self.pins.map_or([None; 3], |pins| [Some(pins.clock), Some(pins.select), Some(pins.data)]);
        self.body.power(ctx, on, &bus);
    }
    fn on_level(&mut self, _ctx: &mut Ctx, pin: PinId, level: Level) {
        self.body.level(pin, level);
    }
    fn i2s(&mut self) -> Option<&mut dyn I2sTarget> {
        self.pins.is_some().then_some(self as &mut dyn I2sTarget)
    }
    fn describe(&self) -> Value {
        self.body.describe("sample_rate", self.judged.map_or(0, |(rate, ..)| rate))
    }
    fn settings(&self) -> Vec<Setting> {
        Heard::settings()
    }
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        self.body.set(key, value)
    }
}

impl I2sTarget for I2sMic {
    fn pins(&self) -> I2sPins {
        self.pins.unwrap_or(I2sPins { clock: PinId(u32::MAX), select: PinId(u32::MAX), data: PinId(u32::MAX), sends: true })
    }
    fn frames(&mut self, ctx: &mut Ctx, frames: &[I2sFrame], answers: &mut [[Option<i32>; 2]]) {
        let Some(first) = frames.first() else { return };
        let format = (first.rate, first.slot, first.delayed);
        if self.judged != Some(format) {
            self.judged = Some(format);
            self.works = self.judge(ctx, first);
        }
        let step = 1e9 / f64::from(first.rate.max(1));
        let (begin, sounds_from) = self.body.clocked(ctx, (frames.len() as f64 * step) as Ns);
        if !self.works {
            return;
        }
        let noise = self.body.noise * self.body.noise_share;
        let scale = f64::from(1_u32 << (self.bits - 1));
        for (index, answer) in answers.iter_mut().enumerate() {
            let time = begin + (index as f64 * step) as Ns;
            let mut value = 0.0;
            if time >= sounds_from {
                value = self.body.heard.pascal(time) * self.body.per_pascal;
                if noise > 0.0 {
                    value += noise * self.body.hiss.next();
                }
            }
            let sample = ((value * scale).round().clamp(-scale, scale - 1.0) as i32) << (32 - self.bits);
            // read a clock too early, the first bit is what was on the line before
            answer[usize::from(self.body.second)] = Some(if first.delayed { sample } else { (sample as u32 >> 1) as i32 });
        }
    }
}

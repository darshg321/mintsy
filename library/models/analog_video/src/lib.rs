//! Analog FPV camera and an IRC Tramp video transmitter.
use board::{Ctx, Kind, Model, Ns, Part, PartSpec, PinId, SerialByte, Setting, Severity, VideoSignal};
use kit::uart::{Transmitter, supply_range};
use serde_json::{Value, json};

pub(crate) struct AnalogCamera {
    supply_range: (f64, f64),
    pal: bool,
    name: String,
    video: Option<PinId>,
    on: bool,
    menu_volts: Option<f64>,
}

impl AnalogCamera {
    pub fn new(spec: &PartSpec) -> Self {
        let pal = spec.params.get("pal").and_then(Value::as_bool).unwrap_or(false);
        // typical micro FPV cameras take 3.3 to 5.5 V, larger ones up to a 4S battery
        Self {
            supply_range: supply_range(spec, 3.2, 17.0),
            pal,
            name: spec.reference.clone(),
            video: None,
            on: false,
            menu_volts: None,
        }
    }
    fn show(&self, ctx: &mut Ctx) {
        if let Some(video) = self.video {
            let signal = VideoSignal { source: self.name.clone(), pal: self.pal, ..VideoSignal::default() };
            ctx.set_video(video, self.on.then_some(signal));
        }
    }
}

impl Part for AnalogCamera {
    fn start(&mut self, ctx: &mut Ctx) {
        self.video = ctx.soldered_pin("VIDEO");
        if let (Some(supply), Some(ground)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(supply, ground, self.supply_range.0, self.supply_range.1);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.on = on;
        self.show(ctx);
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: board::Level) {
        if ctx.pin("OSD") == Some(pin) {
            self.menu_volts = ctx.volts(pin);
        }
    }
    fn describe(&self) -> Value {
        json!({ "on": self.on, "standard": if self.pal { "PAL" } else { "NTSC" }, "pal": self.pal, "menu_volts": self.menu_volts })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("pal", "PAL instead of NTSC")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match (key, value.as_bool()) {
            ("pal", Some(pal)) => {
                self.pal = pal;
                self.show(ctx);
                Ok(())
            }
            ("pal", None) => Err("pal must be true or false".into()),
            _ => Err(format!("no setting named {key}")),
        }
    }
}

/// IRC Tramp: 16 byte frames at 9600 baud, both directions on one wire. 0x0F, command, 12 bytes, sum of the 13
/// bytes before it, 0x00. Lower-case commands ask, upper-case ones set.
pub(crate) struct VtxTramp {
    supply_range: (f64, f64),
    data: Option<PinId>,
    video: Option<PinId>,
    tx: Transmitter,
    incoming: Vec<u8>,
    last_byte: Ns,
    answer: Option<u8>,
    frequency: u16,
    power_mw: u16,
    pit: bool,
    temperature: u16,
    watching: Option<VideoSignal>,
    commands: u64,
    errors: u64,
}

const TRAMP_BAUD: u32 = 9600;
const FRAME_BYTES: usize = 16;
const FREQUENCY_RANGE: [u16; 2] = [5000, 5999];
const POWER_MAX: u16 = 600;
const SEND: u32 = 1;
const REPLY: u32 = 2;
/// The transmitter turns the line around after a few milliseconds.
const REPLY_DELAY: Ns = 5_000_000;

pub(crate) fn tramp_sum(frame: &[u8]) -> u8 {
    frame[1..14].iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

impl VtxTramp {
    pub fn new(spec: &PartSpec) -> Self {
        Self {
            supply_range: supply_range(spec, 3.2, 27.0),
            data: None,
            video: None,
            tx: Transmitter::new(TRAMP_BAUD, SEND),
            incoming: Vec::new(),
            last_byte: 0,
            answer: None,
            frequency: spec.param_f64("frequency", 5800.0) as u16,
            power_mw: 25,
            pit: false,
            temperature: 35,
            watching: None,
            commands: 0,
            errors: 0,
        }
    }

    fn command(&mut self, ctx: &mut Ctx, frame: &[u8]) {
        self.commands += 1;
        let value = u16::from_le_bytes([frame[2], frame[3]]);
        match frame[1] {
            query @ (b'r' | b'v' | b's') => {
                self.answer = Some(query);
                ctx.after(REPLY_DELAY, REPLY);
            }
            b'F' if (FREQUENCY_RANGE[0]..=FREQUENCY_RANGE[1]).contains(&value) => self.frequency = value,
            b'P' => self.power_mw = value.min(POWER_MAX),
            b'I' => self.pit = value == 0,
            _ => {}
        }
    }

    fn reply(&self, query: u8) -> [u8; FRAME_BYTES] {
        let mut frame = [0; FRAME_BYTES];
        (frame[0], frame[1]) = (0x0F, query);
        let mut put = |at: usize, value: u16| frame[at..at + 2].copy_from_slice(&value.to_le_bytes());
        match query {
            b'r' => {
                put(2, FREQUENCY_RANGE[0]);
                put(4, FREQUENCY_RANGE[1]);
                put(6, POWER_MAX);
            }
            b'v' => {
                put(2, self.frequency);
                put(4, self.power_mw);
                put(6, u16::from(self.pit) << 8); // control mode 0, pit mode
                put(8, if self.pit { 0 } else { self.power_mw });
            }
            _ => put(6, self.temperature),
        }
        frame[14] = tramp_sum(&frame);
        frame
    }
}

impl Part for VtxTramp {
    fn start(&mut self, ctx: &mut Ctx) {
        self.data = ctx.soldered_pin("DATA");
        self.video = ctx.soldered_pin("VIDEO");
        self.tx.attach(self.data);
        if let (Some(supply), Some(ground)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(supply, ground, self.supply_range.0, self.supply_range.1);
            if let Some(data) = self.data {
                ctx.limit_volts(data, -0.3, 5.5);
            }
        }
        if let Some(data) = self.data {
            ctx.listen(data, TRAMP_BAUD, false);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.tx.reset(ctx, TRAMP_BAUD);
        ctx.cancel(REPLY);
        self.incoming.clear();
        self.answer = None;
        self.watching = None;
        if on {
            self.watching = self.video.and_then(|pin| ctx.video(pin));
            if let Some(data) = self.data {
                ctx.drive(data, 3.3, 10e3); // both ends only pull the shared wire up
            }
        }
    }
    fn on_video(&mut self, ctx: &mut Ctx, pin: PinId) {
        self.watching = ctx.video(pin).filter(|_| ctx.powered());
    }
    fn on_serial(&mut self, ctx: &mut Ctx, pin: PinId, byte: SerialByte) {
        if self.data != Some(pin) {
            return;
        }
        // a pause starts a new frame
        if ctx.now().saturating_sub(self.last_byte) > 10 * byte.duration() {
            self.incoming.clear();
        }
        self.last_byte = ctx.now();
        if self.incoming.is_empty() && byte.value != 0x0F {
            return;
        }
        self.incoming.push(byte.value);
        if self.incoming.len() == FRAME_BYTES {
            let frame = std::mem::take(&mut self.incoming);
            if frame[14] == tramp_sum(&frame) && frame[15] == 0 {
                self.command(ctx, &frame);
            } else {
                self.errors += 1;
                let name = ctx.reference();
                ctx.report(Severity::Warning, Kind::Signal, &[&name], || format!("{name} received a damaged Tramp command"));
            }
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == SEND {
            self.tx.on_timer(ctx);
        } else if let Some(query) = self.answer.take() {
            let reply = self.reply(query);
            self.tx.send(ctx, reply);
        }
    }
    fn describe(&self) -> Value {
        json!({
            "frequency_mhz": self.frequency, "power_mw": self.power_mw, "pit": self.pit, "transmitting": self.watching,
            "commands": self.commands, "errors": self.errors,
        })
    }
}

pub const ANALOGCAMERA: Model = Model {
    name: "AnalogCamera",
    roles: &["VCC", "GND", "VIDEO", "OSD"],
    supplies: &[("VCC", "GND")],
    outputs: &["VIDEO"],
    ..Model::PLUG
};

pub const VTXTRAMP: Model =
    Model { name: "VtxTramp", roles: &["VCC", "GND", "VIDEO", "DATA"], supplies: &[("VCC", "GND")], ..Model::PLUG };

board::module! { parts: { &ANALOGCAMERA => |spec| Some(Box::new(AnalogCamera::new(spec))), &VTXTRAMP => |spec| Some(Box::new(VtxTramp::new(spec))) } }

//! Buzzers: one that sounds by itself as soon as it gets its voltage, and one that needs its tone as pulses, as a small speaker does.
use board::{Branch, Ctx, Model, Ns, Part, PartSpec, PinId, Sound};
use kit::electrical::{MS, rounded};
use serde_json::{Value, json};

const TICK: u32 = 1;
/// The sound is made in pieces of this length.
const PIECE: Ns = 10 * MS;
const RATE: u32 = 48_000;
/// Pieces that are kept for a listener who does not come.
const KEPT: usize = 6_000;
/// Less than this share of its voltage does nothing.
const LEAST: f64 = 0.3;

struct Buzzer {
    /// Its tone if it has an oscillator of its own.
    own_hz: Option<f64>,
    volts: f64,
    ohms: f64,
    pins: Option<[PinId; 2]>,
    coil: Option<Branch>,
    /// Voltage now, and its changes in this piece: time since its beginning and the new voltage.
    now: f64,
    changes: Vec<(Ns, f64)>,
    begun: Ns,
    running: bool,
    phase: f64,
    hz: f64,
    loud: bool,
    pieces: Vec<Sound>,
}

impl Buzzer {
    fn new(spec: &PartSpec) -> Self {
        let hz = spec.param_f64("hz", 2700.0);
        Self {
            own_hz: spec.params.get("active").and_then(Value::as_bool).unwrap_or(false).then_some(hz),
            volts: spec.param_f64("volts", 5.0).max(0.1),
            ohms: spec.param_f64("ohms", 42.0).max(1.0),
            pins: None,
            coil: None,
            now: 0.0,
            changes: Vec::new(),
            begun: 0,
            running: false,
            phase: 0.0,
            hz: 0.0,
            loud: false,
            pieces: Vec::new(),
        }
    }
    fn across(&self, ctx: &Ctx) -> f64 {
        self.pins.and_then(|[one, two]| Some(ctx.volts(one)? - ctx.volts(two)?)).unwrap_or(0.0)
    }
    /// The piece that ends now: what the membrane does, without the steady part.
    fn piece(&mut self, ctx: &Ctx) {
        let start = self.changes.first().map_or(self.now, |(_, volts)| *volts);
        let samples = (PIECE * u64::from(RATE) / 1_000_000_000) as usize;
        let mut wave = Vec::with_capacity(samples);
        if let Some(hz) = self.own_hz {
            let step = hz / f64::from(RATE);
            let (mut at, mut level) = (0, start);
            for n in 0..samples {
                let time = n as u64 * 1_000_000_000 / u64::from(RATE);
                while let Some((_, volts)) = self.changes.get(at).filter(|(change, _)| *change <= time) {
                    (level, at) = (*volts, at + 1);
                }
                self.phase = (self.phase + step).fract();
                let sounds = level.abs() > LEAST * self.volts;
                wave.push(if sounds { (level.abs() * if self.phase < 0.5 { 0.5 } else { -0.5 }) as f32 } else { 0.0 });
            }
            self.hz = hz;
            self.loud = wave.iter().any(|sample| *sample != 0.0);
        } else {
            let (mut at, mut level, mut ups) = (0, start, 0);
            for n in 0..samples {
                let time = n as u64 * 1_000_000_000 / u64::from(RATE);
                while let Some((_, volts)) = self.changes.get(at).filter(|(change, _)| *change <= time) {
                    (level, at) = (*volts, at + 1);
                }
                wave.push(level as f32);
            }
            let middle = LEAST * self.volts;
            self.changes.windows(2).for_each(|pair| ups += usize::from(pair[0].1 < middle && pair[1].1 >= middle));
            let mean = wave.iter().sum::<f32>() / samples.max(1) as f32;
            for sample in &mut wave {
                *sample -= mean;
            }
            self.hz = ups as f64 * 1e9 / PIECE as f64;
            self.loud = ups > 0;
        }
        if self.loud {
            if self.pieces.len() >= KEPT {
                self.pieces.remove(0);
            }
            self.pieces.push(Sound { start: ctx.now() - PIECE, rate: RATE, volts: wave.into(), ohms: 0.0 });
        }
    }
}

impl Part for Buzzer {
    fn start(&mut self, ctx: &mut Ctx) {
        let [one, two] = ["PLUS", "MINUS"].map(|name| ctx.soldered_pin(name));
        self.pins = one.zip(two).map(|(one, two)| [one, two]);
        self.coil = self.pins.map(|[one, two]| ctx.branch(one, two));
        if let Some(coil) = self.coil {
            ctx.close_branch(coil, self.ohms, 0.0);
        }
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let volts = self.across(ctx);
        if (volts - self.now).abs() < 0.05 * self.volts {
            return;
        }
        if !std::mem::replace(&mut self.running, true) {
            (self.begun, self.changes) = (ctx.now(), vec![(0, self.now)]);
            ctx.after(PIECE, TICK);
        }
        self.now = volts;
        self.changes.push((ctx.now() - self.begun, volts));
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.piece(ctx);
        (self.begun, self.changes) = (ctx.now(), vec![(0, self.now)]);
        self.running = self.loud;
        if self.running {
            ctx.after(PIECE, TICK);
        }
    }
    fn take_sound(&mut self) -> Vec<Sound> {
        std::mem::take(&mut self.pieces)
    }
    fn describe(&self) -> Value {
        json!({ "sounds": self.loud, "hz": if self.loud { rounded(self.hz) } else { 0.0 }, "volts": rounded(self.now) })
    }
}

pub const BUZZER: Model = Model { name: "Buzzer", roles: &["PLUS", "MINUS"], required: &["PLUS", "MINUS"], ..Model::CHIP };

board::module! { parts: { &BUZZER => |spec| Some(Box::new(Buzzer::new(spec))) } }

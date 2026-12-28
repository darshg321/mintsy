//! LEDs with a controller inside, one behind the other on a single wire: WS2812B and what is made like it (SK6812). A bit is a pulse, long or short;
//! each LED keeps the first 24 bits after a pause and passes on the rest. Numbers from the WS2812B data sheet of Worldsemi.
//!
//! A part may be a whole strip: `count` LEDs that share supply and wire.
use board::{Ctx, Kind, Level, Model, Ns, Part, PartSpec, PinId, Severity, Wave};
use kit::electrical::{Consumer, rounded, wired};
use serde_json::{Value, json};
use std::rc::Rc;

/// Green, red, blue, the highest bit first.
const BITS: usize = 24;
const CHANNELS: usize = 3;
/// Timer token.
const RESET: u32 = 1;
/// An input as this chip really switches it: half of the supply. The data sheet promises less, see `high_share`.
const SWITCHES_AT: f64 = 0.5;
/// How strong the output is that feeds the next LED; the data sheet does not say.
const OUTPUT_OHMS: f64 = 100.0;

pub struct Ws2812 {
    supply: [f64; 2],
    /// A pulse longer than this is a one; shorter than the second it is none at all.
    one_ns: Ns,
    least_ns: Ns,
    reset_ns: Ns,
    /// VIH as a share of the supply.
    high_share: f64,
    channel_amps: f64,
    idle_amps: f64,

    pins: Option<Pins>,
    /// What shines, and what has come in since the last pause.
    shown: Vec<[u8; CHANNELS]>,
    next: Vec<[u8; CHANNELS]>,
    bits: usize,
    high: bool,
    changed: Ns,
    waits: bool,
    frames: u64,
    consumer: Consumer,
    checked: bool,
}

struct Pins {
    supply: PinId,
    ground: PinId,
    input: PinId,
    output: Option<PinId>,
}

#[allow(clippy::unnecessary_wraps)] // what a module wants
pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let number = |key: &str, fallback: f64| spec.param_f64(key, fallback);
    let pair = |key: &str, fallback: [f64; 2]| {
        let list = spec.params.get(key).and_then(Value::as_array);
        let numbers: Option<Vec<f64>> = list.map(|list| list.iter().filter_map(Value::as_f64).collect());
        numbers.and_then(|numbers| numbers.try_into().ok()).unwrap_or(fallback)
    };
    let count = number("count", 1.0).clamp(1.0, 10_000.0) as usize;
    let [short, long] = pair("high_ns", [400.0, 800.0]);
    Some(Box::new(Ws2812 {
        supply: pair("supply", [3.5, 5.3]),
        one_ns: f64::midpoint(short, long) as Ns,
        least_ns: (short / 3.0) as Ns,
        reset_ns: (number("reset_us", 50.0) * 1e3) as Ns,
        high_share: number("high_share", 0.7),
        channel_amps: number("channel_ma", 12.0) / 1e3,
        idle_amps: number("idle_ma", 0.6) / 1e3,
        pins: None,
        shown: vec![[0; CHANNELS]; count],
        next: vec![[0; CHANNELS]; count],
        bits: 0,
        high: false,
        changed: 0,
        waits: false,
        frames: 0,
        consumer: Consumer::default(),
        checked: false,
    }))
}

impl Ws2812 {
    /// A pulse is over.
    fn bit(&mut self, length: Ns) {
        if length < self.least_ns {
            return;
        }
        let place = self.bits / BITS;
        if let Some(led) = self.next.get_mut(place) {
            let (channel, one) = (self.bits % BITS / 8, u8::from(length > self.one_ns));
            // green comes first, then red
            let slot = &mut led[[1, 0, 2][channel]];
            *slot = *slot << 1 | one;
            self.bits += 1;
        }
    }
    fn edge(&mut self, ctx: &mut Ctx, high: bool, at: Ns) {
        if high == self.high {
            return;
        }
        if high && self.bits > 0 && at.saturating_sub(self.changed) >= self.reset_ns {
            self.latch(ctx);
        }
        // what is not for this part goes on to the next one
        if self.bits >= self.next.len() * BITS
            && let Some(output) = self.pins.as_ref().and_then(|pins| pins.output)
        {
            ctx.drive_logic(output, high);
        }
        if !high {
            self.bit(at.saturating_sub(self.changed));
        }
        (self.high, self.changed) = (high, at);
        if !self.waits {
            self.waits = true;
            ctx.after(self.reset_ns, RESET);
        }
    }
    /// The pause: what came in is shown. LEDs that got nothing keep what they had.
    fn latch(&mut self, ctx: &mut Ctx) {
        let whole = self.bits / BITS;
        self.shown[..whole].copy_from_slice(&self.next[..whole]);
        self.next.fill([0; CHANNELS]);
        self.bits = 0;
        self.frames += 1;
        self.draw(ctx);
    }
    fn draw(&mut self, ctx: &mut Ctx) {
        let light: f64 = self.shown.iter().flatten().map(|level| f64::from(*level) / 255.0).sum();
        self.consumer.set(ctx, self.idle_amps * self.shown.len() as f64 + self.channel_amps * light);
    }
    /// Once, with the first pulse that is held long enough to measure it.
    fn check_level(&mut self, ctx: &mut Ctx) {
        let Some(pins) = &self.pins else { return };
        let (Some(volts), Some(supply), Some(ground)) = (ctx.volts(pins.input), ctx.volts(pins.supply), ctx.volts(pins.ground))
        else {
            return;
        };
        self.checked = true;
        let (level, needed) = (volts - ground, (supply - ground) * self.high_share);
        if level < needed - 0.02 {
            let (name, net) = (ctx.reference(), ctx.net_name(pins.input));
            ctx.report(Severity::Warning, Kind::Level, &[&name, &net], || {
                format!(
                    "{net} is only {level:.2} V high, but {name} at {supply:.1} V promises to take it for high from {needed:.2} V on: it \
                     works with most of these LEDs and not with all"
                )
            });
        }
    }
}

impl Part for Ws2812 {
    fn start(&mut self, ctx: &mut Ctx) {
        let [supply, ground, input, output] = ["VDD", "GND", "DIN", "DOUT"].map(|name| wired(ctx, name));
        let (Some(supply), Some(ground), Some(input)) = (supply, ground, input) else { return };
        ctx.require_power(supply, ground, self.supply[0], self.supply[1]);
        ctx.want_edges(input, true);
        self.consumer = Consumer::new(Some(supply));
        self.pins = Some(Pins { supply, ground, input, output });
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.shown.fill([0; CHANNELS]);
        self.next.fill([0; CHANNELS]);
        (self.bits, self.high, self.waits, self.checked) = (0, false, false, false);
        self.consumer.forget();
        let Some(pins) = &self.pins else { return };
        let (input, output) = (pins.input, pins.output);
        if on {
            let volts = ctx.volts(pins.supply).unwrap_or(5.0) - ctx.volts(pins.ground).unwrap_or(0.0);
            ctx.set_io(volts, 0.3 * volts, SWITCHES_AT * volts);
            if let Some(output) = output {
                ctx.drive(output, 0.0, OUTPUT_OHMS);
            }
            self.high = ctx.level(input) == Level::High;
            self.changed = ctx.now();
            self.draw(ctx);
        }
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        if self.pins.as_ref().is_none_or(|pins| pins.input != pin) || level == Level::Floating {
            return;
        }
        let at = ctx.at();
        self.edge(ctx, level == Level::High, at);
        if level == Level::High && !self.checked {
            self.check_level(ctx);
        }
    }
    fn on_wave(&mut self, _: &mut Ctx, _: PinId, _: &Rc<Wave>) {} // the same comes as edges
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token != RESET || !std::mem::take(&mut self.waits) {
            return;
        }
        let quiet = ctx.now().saturating_sub(self.changed);
        if self.high || quiet < self.reset_ns {
            self.waits = true;
            ctx.after(if self.high { self.reset_ns } else { self.reset_ns - quiet }, RESET);
        } else if self.bits > 0 {
            self.latch(ctx);
        }
    }
    fn describe(&self) -> Value {
        let colors: Vec<String> =
            self.shown.iter().map(|[red, green, blue]| format!("#{red:02x}{green:02x}{blue:02x}")).collect();
        let lit = self.shown.iter().flatten().any(|level| *level > 0);
        json!({
            "lit": lit, "color": colors.first(), "colors": colors, "frames": self.frames,
            "milliamps": rounded(self.consumer.amps() * 1e3),
        })
    }
}

pub const WS2812: Model = Model {
    name: "Ws2812",
    roles: &["VDD", "GND", "DIN", "DOUT", "NC"],
    required: &["VDD", "GND", "DIN"],
    supplies: &[("VDD", "GND")],
    needs: &["supply", "high_ns", "reset_us", "high_share"],
    ..Model::CHIP
};

board::module! { parts: { &WS2812 => new } }

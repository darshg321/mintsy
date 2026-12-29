//! `HdmiMonitor`: a monitor or television with a digital input, HDMI or DVI, on four pairs of wires.
//!
//! It knows nothing about the source. The clock pair tells the pixel rate, the control characters in the gaps between lines
//! where characters begin, and the sync levels in them where lines and frames do. A chip may hand over the bits of a lane in
//! pieces (`Part::on_stream`); one that moves its pins edge by edge is understood as well.
mod link;
mod tmds;

use board::{Clock, Ctx, Kind, Level, Model, Ns, Part, PinId, Screen, Severity, Stream};
use kit::electrical::{MS, rounded, wired};
use link::{CLOCK, LANES, Link, Timing};
use serde_json::{Value, json};
use std::rc::Rc;

/// The monitor looks at its inputs this often. Without a frame in between it shows "no signal".
const LOOK: Ns = 100 * MS;
const LOOK_TIMER: u32 = 1;
/// Looks without a frame before it is reported: when something else arrives, and when nothing does.
const LOOKS_WITH_SOMETHING: u32 = 3;
const LOOKS_WITH_NOTHING: u32 = 20;
/// "TMDS Clock frequency: 25 MHz minimum" (HDMI 1.3a, table 4-24), 340 MHz at most. Monitors take a little less.
const PIXEL_MHZ: [f64; 2] = [24.5, 340.0];
/// The source feels a monitor by 1 kohm between +5V and HPD (HDMI 1.3a, table 4-29).
const PLUGGED_OHMS: f64 = 1_000.0;

const PLUS: [&str; LANES] = ["D0+", "D1+", "D2+", "CK+"];
const MINUS: [&str; LANES] = ["D0-", "D1-", "D2-", "CK-"];

/// How bits arrive at present.
#[derive(Default)]
enum Source {
    #[default]
    Nothing,
    /// In pieces, by the numbers of this clock; the next bit of each lane.
    Pieces(Clock, [u64; LANES]),
    /// Edge by edge.
    Edges,
}

/// A wire that moves edge by edge.
#[derive(Default)]
struct Wire {
    level: bool,
    /// Edges since the last rising edge of the clock.
    edges: Vec<(Ns, bool)>,
}

#[derive(Default)]
pub struct HdmiMonitor {
    plus: [Option<PinId>; LANES],
    minus: [Option<PinId>; LANES],
    source: Source,
    link: Link,
    wires: [Wire; LANES],
    /// The clock lane, when it is announced as a clock.
    clock: Option<Clock>,
    /// Both halves of the clock lane carry an announced clock.
    clocked: [bool; 2],
    /// The last rising edge of the clock, and a running average of its period in ns.
    rose: Option<Ns>,
    period: f64,
    timing: Option<Timing>,
    pixel_hz: f64,
    ragged: bool,
    frames: u64,
    /// Bits or edges since the last look, on each half of the pairs.
    moves: [[u32; 2]; LANES],
    quiet_looks: u32,
    screen: Screen,
}

impl HdmiMonitor {
    fn lane(pins: &[Option<PinId>; LANES], pin: PinId) -> Option<usize> {
        pins.iter().position(|own| *own == Some(pin))
    }

    fn decode(&mut self) {
        let (screen, timing, ragged) = (&mut self.screen, &mut self.timing, &mut self.ragged);
        self.link.decode(|frame| {
            (*timing, *ragged) = (Some(frame.timing), frame.is_ragged);
            let size = (frame.timing.width, frame.timing.height);
            if size != (screen.width, screen.height) || frame.rgb != screen.rgb {
                (screen.width, screen.height) = size;
                screen.rgb.clear();
                screen.rgb.extend(frame.rgb);
                screen.version += 1;
            }
        });
    }
    fn interrupted(&mut self) {
        self.link.reset();
        self.learn_clock();
        (self.rose, self.period) = (None, 0.0);
        self.wires.iter_mut().for_each(|wire| wire.edges.clear());
    }

    /// An announced clock says how many bits of a piece belong to a pixel.
    fn learn_clock(&mut self) {
        (self.link.cells, self.link.has_clock) = (0, false);
        let (Some(clock), Source::Pieces(bits, _)) = (&self.clock, &self.source) else { return };
        self.link.has_clock = true;
        let cells = 2.0 * bits.hz() / clock.hz() / 10.0;
        if (cells - cells.round()).abs() < 1e-6 && (cells.round() == 1.0 || cells.round() == 2.0) {
            self.link.cells = cells.round() as usize;
        }
    }

    /// The clock rose: the bits of the period that is over are known now.
    fn rise(&mut self, at: Ns) {
        let Some(before) = self.rose.replace(at) else { return };
        let period = at.saturating_sub(before) as f64;
        // times are whole nanoseconds, so the average is what counts
        self.period = if self.period == 0.0 { period } else { self.period + (period - self.period) / 64.0 };
        if (period / self.period - 1.0).abs() > 0.3 {
            self.interrupted();
            return;
        }
        self.pixel_hz = 1e9 / self.period;
        self.link.cells = 1;
        for (lane, wire) in self.wires.iter_mut().enumerate() {
            let mut edges = wire.edges.iter().peekable();
            let mut bits = 0;
            for bit in 0..10 {
                let middle = before as f64 + (f64::from(bit) + 0.5) * period / 10.0;
                while let Some((_, level)) = edges.next_if(|(time, _)| (*time as f64) <= middle) {
                    wire.level = *level;
                }
                bits |= u64::from(wire.level) << bit;
            }
            wire.level = wire.edges.last().map_or(wire.level, |edge| edge.1);
            wire.edges.clear();
            self.link.push(lane, bits, 10);
        }
        self.decode();
    }

    /// No frame since the last look.
    fn miss(&mut self, ctx: &mut Ctx) {
        self.timing = None;
        if self.screen.rgb.iter().any(|value| *value != 0) {
            self.screen.rgb.fill(0);
            self.screen.version += 1;
        }
        self.quiet_looks += 1;
        let name = ctx.reference();
        let still: Vec<&str> = (0..LANES).filter(|lane| self.moves[*lane][0] < 2).map(|lane| PLUS[lane]).collect();
        if still.len() == LANES {
            if self.quiet_looks == LOOKS_WITH_NOTHING {
                ctx.report(Severity::Info, Kind::Silent, &[&name], || {
                    format!("nothing moves on the wires to {name}, so it shows \"no signal\"")
                });
            }
        } else if self.quiet_looks == LOOKS_WITH_SOMETHING {
            let what = if !still.is_empty() {
                format!("nothing moves on {}", still.join(" and "))
            } else if self.link.cells == 0 {
                "the clock does not go with the data".to_string()
            } else if self.link.is_aligned() {
                "its sync levels do not make up frames".to_string()
            } else {
                "it holds no control characters".to_string()
            };
            ctx.report(Severity::Warning, Kind::Silent, &[&name], || {
                format!("{name} gets a signal, but {what}, so it shows \"no signal\"")
            });
        }
    }
    /// What a picture that does arrive has against it.
    fn judge(&self, ctx: &mut Ctx) {
        let name = ctx.reference();
        let megahertz = self.pixel_hz / 1e6;
        if !(PIXEL_MHZ[0]..=PIXEL_MHZ[1]).contains(&megahertz) {
            ctx.report(Severity::Warning, Kind::Signal, &[&name, "clock"], || {
                format!(
                    "{name} gets a pixel clock of {megahertz:.2} MHz; {} to {} MHz are allowed, and many monitors show nothing",
                    PIXEL_MHZ[0], PIXEL_MHZ[1]
                )
            });
        }
        if self.ragged {
            ctx.report(Severity::Warning, Kind::Signal, &[&name, "lines"], || {
                format!("the lines that arrive at {name} are not all of the same width")
            });
        }
        for lane in 0..LANES {
            if self.moves[lane][1] < 2
                && let Some(pin) = self.plus[lane]
            {
                let net = ctx.net_name(pin);
                ctx.report(Severity::Warning, Kind::Signal, &[&name, &net], || {
                    format!("only one wire of the pair {} and {} to {name} moves", PLUS[lane], MINUS[lane])
                });
            }
        }
    }
    fn signal(&self) -> String {
        match &self.timing {
            None => "none".into(),
            Some(timing) => format!("{}x{} at {:.0} Hz", timing.width, timing.height, self.frame_hz(timing)),
        }
    }
    fn frame_hz(&self, timing: &Timing) -> f64 {
        self.pixel_hz / f64::from(timing.line.max(1)) / f64::from(timing.lines.max(1))
    }
}

impl Part for HdmiMonitor {
    fn start(&mut self, ctx: &mut Ctx) {
        self.plus = PLUS.map(|name| wired(ctx, name));
        self.minus = MINUS.map(|name| wired(ctx, name));
        for pin in self.plus.iter().chain(&self.minus).flatten() {
            ctx.take_stream(*pin, true);
        }
        if let (Some(sense), Some(supply)) = (wired(ctx, "HPD"), wired(ctx, "+5V")) {
            ctx.pull(sense, supply, PLUGGED_OHMS);
        }
        ctx.after(LOOK, LOOK_TIMER);
    }

    fn on_stream(&mut self, _ctx: &mut Ctx, pin: PinId, bits: &Rc<Stream>) {
        let Some(lane) = Self::lane(&self.plus, pin) else {
            if let Some(lane) = Self::lane(&self.minus, pin) {
                self.moves[lane][1] += bits.words.first().map_or(0, |word| u32::from(*word != 0 && *word != u64::MAX) * 2);
            }
            return;
        };
        self.moves[lane][0] += bits.words.first().map_or(0, |word| u32::from(*word != 0 && *word != u64::MAX) * 2);
        let expected = match &self.source {
            Source::Pieces(clock, next) if *clock == bits.clock => Some(next[lane]),
            _ => None,
        };
        if expected != Some(bits.first) {
            // a new clock, or a gap: all lanes start again with the numbers of this piece
            let starts = match &self.source {
                Source::Pieces(clock, next) => *clock == bits.clock && next.iter().any(|next| *next == bits.first),
                _ => false,
            };
            if !starts {
                self.source = Source::Pieces(bits.clock, [bits.first; LANES]);
                self.interrupted();
            }
        }
        for (index, word) in bits.words.iter().enumerate() {
            let count = (bits.count as usize - 64 * index).min(64);
            self.link.push(lane, *word, count);
        }
        if let Source::Pieces(clock, next) = &mut self.source {
            next[lane] = bits.first + u64::from(bits.count);
            if self.link.cells > 0 {
                self.pixel_hz = 2.0 * clock.hz() / (10 * self.link.cells) as f64;
            }
            // whatever is complete is decoded
            let lanes = if self.link.has_clock { CLOCK } else { LANES };
            if next[..lanes].iter().all(|other| *other == next[lane]) {
                self.decode();
            }
        }
    }

    fn on_clock(&mut self, ctx: &mut Ctx, pin: PinId, clock: Option<&Clock>) {
        for (half, pins) in [&self.plus, &self.minus].into_iter().enumerate() {
            if pins[CLOCK] == Some(pin) {
                self.clocked[half] = clock.is_some();
                self.moves[CLOCK][half] += 2;
            }
        }
        if self.plus[CLOCK] != Some(pin) {
            return;
        }
        self.clock = clock.copied();
        self.interrupted();
        // data that come edge by edge need the edges of the clock as well
        ctx.want_edges(pin, self.clock.is_some() && matches!(self.source, Source::Edges));
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        let at = ctx.at();
        if let Some(lane) = Self::lane(&self.minus, pin) {
            self.moves[lane][1] += 1;
        }
        let Some(lane) = Self::lane(&self.plus, pin).filter(|_| level != Level::Floating) else { return };
        self.moves[lane][0] += 1;
        if !matches!(self.source, Source::Edges) {
            // one edge is what remains of a link that ends
            if self.moves[lane][0] < 4 {
                return;
            }
            self.source = Source::Edges;
            self.interrupted();
            if let Some(clock) = self.plus[CLOCK].filter(|_| self.clock.is_some()) {
                ctx.want_edges(clock, true);
            }
        }
        if lane == CLOCK && level == Level::High {
            self.rise(at);
        }
        self.wires[lane].edges.push((at, level == Level::High));
        // without a clock nothing would ever empty this
        if self.wires[lane].edges.len() > 1_000 {
            self.wires[lane].edges.clear();
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        ctx.after(LOOK, LOOK_TIMER);
        if self.link.frames == self.frames {
            self.miss(ctx);
        } else {
            self.quiet_looks = 0;
            self.judge(ctx);
        }
        self.frames = self.link.frames;
        self.moves = [[0; 2]; LANES];
        // an announced clock runs until it ends
        self.moves[CLOCK] = self.clocked.map(|is_clocked| if is_clocked { 2 } else { 0 });
    }

    fn describe(&self) -> Value {
        let polarity = |positive: bool| if positive { "positive" } else { "negative" };
        let timing = self.timing.as_ref();
        json!({
            "signal": self.signal(),
            "kind": timing.map(|_| if self.link.is_hdmi { "HDMI" } else { "DVI" }),
            "pixel_mhz": timing.map(|_| rounded(self.pixel_hz / 1e6)),
            "frame_hz": timing.map(|t| rounded(self.frame_hz(t))),
            "pixels_per_line": timing.map(|t| t.line),
            "lines": timing.map(|t| t.lines),
            "hsync": timing.map(|t| polarity(t.positive[0])),
            "vsync": timing.map(|t| polarity(t.positive[1])),
            "frames": self.link.frames,
            "leaves_out": "voltages, jitter and skew of the lanes, sound and data packets, EDID, encryption",
        })
    }
    fn screen(&mut self) -> Option<&Screen> {
        Some(&self.screen)
    }
}

pub const HDMIMONITOR: Model = Model {
    name: "HdmiMonitor",
    roles: &["D2+", "D2-", "D1+", "D1-", "D0+", "D0-", "CK+", "CK-", "SDA", "SCL", "CEC", "HPD", "+5V", "GND"],
    ..Model::PLUG
};

board::module! { parts: { &HDMIMONITOR => |_spec| Some(Box::new(HdmiMonitor::default())) } }

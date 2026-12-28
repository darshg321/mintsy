//! `VgaMonitor`: a monitor with an analog input, on red, green, blue and two sync wires.
//!
//! It knows nothing about the source. Lines and frames are what lies between sync pulses, and the pulse is the level a
//! wire has for the shorter part of the time. From the rates it recognises one of the timings in `modes`, which tells
//! where the picture lies between the pulses, and it finds the pixel clock from where the colours change, as the auto
//! adjustment of a real monitor does.
//!
//! Colours may change at every pixel, so a change only makes a note of its time. The picture is drawn from the notes once
//! per frame.
mod modes;
mod picture;

use board::{Ctx, Kind, Level, Model, Ns, Part, PartSpec, PinId, Screen, Severity};
use kit::electrical::{MS, rounded, wired};
use modes::Mode;
use picture::{Fit, Notes};
use serde_json::{Value, json};

/// VESA Video Signal Standard 1 rev. 2: 75 Ohm inputs, 0.700 V for full brightness.
const INPUT_OHMS: f64 = 75.0;
const FULL_VOLTS: f64 = 0.7;
/// A source without its resistors gives 3.3 V. The standard allows 0.77 V.
const TOO_BRIGHT_VOLTS: f64 = 1.0;
/// What a usual 60 to 75 Hz flat screen takes; board files can set `line_khz` and `frame_hz`.
const LINE_KHZ: [f64; 2] = [30.0, 83.0];
const FRAME_HZ: [f64; 2] = [56.0, 75.0];
/// Limits are printed rounded.
const SLACK: f64 = 0.01;
/// Frames of a steady signal differ by less.
const STEADY: f64 = 0.01;

/// The monitor looks at its sync wires this often. Without a frame in between it shows "no signal".
const LOOK: Ns = 100 * MS;
const LOOK_TIMER: u32 = 1;
/// Looks without a frame before it is reported: when something else arrives, and when nothing does.
const LOOKS_WITH_SOMETHING: u32 = 3;
const LOOKS_WITH_NOTHING: u32 = 20;

/// A sync wire. Its pulse is the level that lasts shorter.
struct Sync {
    level: Level,
    since: Ns,
    /// How long the level before this one lasted.
    before: Ns,
    positive: bool,
    /// Levels since the last look.
    moves: u32,
}

impl Default for Sync {
    fn default() -> Self {
        Self { level: Level::Floating, since: 0, before: 0, positive: false, moves: 0 }
    }
}

impl Sync {
    /// The wire went to `level`. Returns when the pulse started, if that was the end of one.
    fn edge(&mut self, at: Ns, level: Level) -> Option<Ns> {
        if level == Level::Floating || std::mem::replace(&mut self.level, level) == level {
            return None;
        }
        let (start, lasted) = (self.since, at.saturating_sub(self.since));
        let is_pulse = lasted < self.before / 2;
        (self.since, self.before) = (at, lasted);
        self.moves += 1;
        if is_pulse {
            self.positive = level == Level::Low;
        }
        is_pulse.then_some(start)
    }
}

/// What a whole frame says about the signal.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Timing {
    line_ns: f64,
    frame_ns: f64,
    positive: [bool; 2],
}

impl Timing {
    fn line_khz(&self) -> f64 {
        1e6 / self.line_ns
    }
    fn frame_hz(&self) -> f64 {
        1e9 / self.frame_ns
    }
    fn lines(&self) -> u32 {
        (self.frame_ns / self.line_ns).round() as u32
    }
}

pub(crate) struct VgaMonitor {
    line_khz: [f64; 2],
    frame_hz: [f64; 2],
    colours: [Option<PinId>; 3],
    syncs: [Option<PinId>; 2],
    line: Sync,
    frame: Sync,
    /// Start of the frame that is being received, and the length of the one before.
    started: Option<Ns>,
    frame_ns: f64,
    notes: Notes,
    shade: [u8; 3],
    brightest: [f64; 3],
    /// Colour changes since the last look.
    changes: u32,
    timing: Option<Timing>,
    mode: Option<&'static Mode>,
    fit: Fit,
    in_range: bool,
    frames: u64,
    quiet_looks: u32,
    screen: Screen,
    /// The next picture, to see whether it is a new one.
    draft: Vec<u8>,
}

impl VgaMonitor {
    pub fn new(spec: &PartSpec) -> Self {
        let range = |key: &str, usual: [f64; 2]| {
            let number = |index: usize| spec.params.get(key)?.get(index)?.as_f64();
            number(0).zip(number(1)).map_or(usual, |(low, high)| [low, high])
        };
        Self {
            line_khz: range("line_khz", LINE_KHZ),
            frame_hz: range("frame_hz", FRAME_HZ),
            colours: [None; 3],
            syncs: [None; 2],
            line: Sync::default(),
            frame: Sync::default(),
            started: None,
            frame_ns: 0.0,
            notes: Notes::default(),
            shade: [0; 3],
            brightest: [0.0; 3],
            changes: 0,
            timing: None,
            mode: None,
            fit: Fit::default(),
            in_range: false,
            frames: 0,
            quiet_looks: 0,
            screen: Screen::default(),
            draft: Vec::new(),
        }
    }

    /// A vertical pulse started at `start`: what came before it is one frame.
    fn end_frame(&mut self, ctx: &mut Ctx, start: Ns) {
        if let Some(begun) = self.started.replace(start) {
            let frame_ns = start.saturating_sub(begun) as f64;
            let before = std::mem::replace(&mut self.frame_ns, frame_ns);
            // a source that has just started gives an odd first frame
            let steady = (frame_ns / before - 1.0).abs() < STEADY;
            if let Some(line_ns) = self.notes.line_ns(start).filter(|_| steady) {
                self.frames += 1;
                self.show(ctx, Timing { line_ns, frame_ns, positive: [self.line.positive, self.frame.positive] });
            }
        }
        self.notes.restart(start, self.shade);
    }

    fn show(&mut self, ctx: &mut Ctx, timing: Timing) {
        let mode = Mode::find(timing.lines(), timing.line_khz(), timing.positive);
        if mode != self.mode || self.timing.is_none_or(|old| old.lines() != timing.lines()) {
            self.mode = mode;
            self.fit = Fit::default();
        }
        self.timing = Some(timing);
        let inside = |value: f64, [low, high]: [f64; 2]| value >= low * (1.0 - SLACK) && value <= high * (1.0 + SLACK);
        self.in_range = inside(timing.line_khz(), self.line_khz) && inside(timing.frame_hz(), self.frame_hz);
        if !self.in_range {
            self.blank();
            let (name, [low, high], [slow, fast]) = (ctx.reference(), self.line_khz, self.frame_hz);
            ctx.report(Severity::Warning, Kind::Signal, &[&name], || {
                format!(
                    "{name} gets {:.1} kHz and {:.1} Hz. It takes {low} to {high} kHz and {slow} to {fast} Hz, so it shows \
                     \"out of range\"",
                    timing.line_khz(),
                    timing.frame_hz()
                )
            });
            return;
        }
        let Some(window) = self.fit.window(&self.notes, mode, timing.line_ns) else { return };
        self.notes.draw(&window, &mut self.draft);
        let size = (window.width, window.height);
        if size != (self.screen.width, self.screen.height) || self.draft != self.screen.rgb {
            (self.screen.width, self.screen.height) = size;
            std::mem::swap(&mut self.draft, &mut self.screen.rgb);
            self.screen.version += 1;
        }
    }

    fn blank(&mut self) {
        if self.screen.rgb.iter().any(|value| *value != 0) {
            self.screen.rgb.fill(0);
            self.screen.version += 1;
        }
    }

    /// No frame since the last look.
    fn miss(&mut self, ctx: &mut Ctx) {
        self.blank();
        (self.timing, self.mode, self.started) = (None, None, None);
        self.notes.restart(ctx.at(), self.shade);
        self.quiet_looks += 1;
        let name = ctx.reference();
        let moves = [self.line.moves, self.frame.moves].map(|moves| moves > 1);
        if self.changes == 0 && moves == [false; 2] {
            if self.quiet_looks == LOOKS_WITH_NOTHING {
                ctx.report(Severity::Info, Kind::Silent, &[&name], || {
                    format!("nothing moves on the wires to {name}, so it shows \"no signal\"")
                });
            }
            return;
        }
        if self.quiet_looks != LOOKS_WITH_SOMETHING {
            return;
        }
        let missing: Vec<String> = self
            .syncs
            .iter()
            .zip(["HSYNC", "VSYNC"])
            .zip(moves)
            .filter(|(_, moves)| !moves)
            .map(|((pin, role), _)| {
                pin.map_or_else(
                    || format!("{role} is not connected"),
                    |pin| format!("nothing moves on {role} (net {})", ctx.net_name(pin)),
                )
            })
            .collect();
        let what = if missing.is_empty() { "HSYNC and VSYNC do not make up frames".to_owned() } else { missing.join(" and ") };
        ctx.report(Severity::Warning, Kind::Silent, &[&name], || {
            format!("{name} gets a signal, but {what}, so it shows \"no signal\"")
        });
    }

    fn signal(&self) -> String {
        match (&self.timing, self.mode) {
            (None, _) => "none".into(),
            (Some(_), _) if !self.in_range => "out of range".into(),
            (Some(timing), Some(mode)) => {
                format!("{}x{} at {:.0} Hz", mode.line.active, mode.frame.active, timing.frame_hz())
            }
            (Some(timing), None) => format!("{} lines at {:.0} Hz, no usual timing", timing.lines(), timing.frame_hz()),
        }
    }
}

impl Part for VgaMonitor {
    fn start(&mut self, ctx: &mut Ctx) {
        self.colours = ["RED", "GREEN", "BLUE"].map(|name| wired(ctx, name));
        self.syncs = ["HSYNC", "VSYNC"].map(|name| wired(ctx, name));
        let ground = wired(ctx, "GND");
        for pin in self.colours.into_iter().flatten() {
            if let Some(ground) = ground {
                ctx.pull(pin, ground, INPUT_OHMS);
            }
            ctx.watch_volts(pin);
        }
        // a pulse train may come as one announcement
        self.colours.into_iter().chain(self.syncs).flatten().for_each(|pin| ctx.want_edges(pin, true));
        ctx.after(LOOK, LOOK_TIMER);
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        let at = ctx.at();
        if self.syncs[0] == Some(pin) {
            if let Some(start) = self.line.edge(at, level) {
                self.notes.line(start);
            }
        } else if self.syncs[1] == Some(pin)
            && let Some(start) = self.frame.edge(at, level)
        {
            self.end_frame(ctx, start);
        }
    }

    fn on_volts(&mut self, ctx: &mut Ctx, pin: PinId, volts: Option<f64>) {
        let Some(colour) = self.colours.iter().position(|p| *p == Some(pin)) else { return };
        let volts = volts.unwrap_or(0.0);
        let shade = (volts * (255.0 / FULL_VOLTS)).round().clamp(0.0, 255.0) as u8;
        if volts > self.brightest[colour] {
            self.brightest[colour] = volts;
            if volts > TOO_BRIGHT_VOLTS {
                let (name, label, net) = (ctx.reference(), ctx.pin_label(pin), ctx.net_name(pin));
                ctx.report(Severity::Warning, Kind::Limits, &[&name, &net], || {
                    format!("{label} gets {volts:.1} V from {net}; full brightness is 0.7 V")
                });
            }
        }
        if self.shade[colour] == shade {
            return;
        }
        self.shade[colour] = shade;
        self.changes = self.changes.saturating_add(1);
        if self.started.is_some() {
            self.notes.colour(ctx.at(), self.shade);
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        ctx.after(LOOK, LOOK_TIMER);
        if self.started.is_some_and(|started| started + LOOK > ctx.now()) {
            self.quiet_looks = 0;
        } else {
            self.miss(ctx);
        }
        (self.changes, self.line.moves, self.frame.moves) = (0, 0, 0);
    }

    fn describe(&self) -> Value {
        let polarity = |positive: bool| if positive { "positive" } else { "negative" };
        let timing = self.timing.as_ref();
        json!({
            "signal": self.signal(),
            "line_khz": timing.map(|t| rounded(t.line_khz())),
            "frame_hz": timing.map(|t| rounded(t.frame_hz())),
            "lines": timing.map(Timing::lines),
            "pixel_mhz": timing.zip(self.fit.clocks()).map(|(t, clocks)| rounded(f64::from(clocks) * t.line_khz() / 1e3)),
            "clocks_per_line": self.fit.clocks(),
            "hsync": timing.map(|t| polarity(t.positive[0])),
            "vsync": timing.map(|t| polarity(t.positive[1])),
            "brightest_volts": self.brightest.map(rounded),
            "frames": self.frames,
            "leaves_out": "blur, noise, colour correction, power saving, interlaced signals, sync on green",
        })
    }

    fn screen(&mut self) -> Option<&Screen> {
        Some(&self.screen)
    }
}

pub const VGAMONITOR: Model =
    Model { name: "VgaMonitor", roles: &["RED", "GREEN", "BLUE", "HSYNC", "VSYNC", "GND"], ..Model::PLUG };

board::module! { parts: { &VGAMONITOR => |spec| Some(Box::new(VgaMonitor::new(spec))) } }

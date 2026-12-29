//! The receiving end of an I2S bus: checks clocks and format, and turns frames into volts.
use super::stretch::{Done, Stretch};
use board::{Ctx, Figures, I2sFrame, Kind, Ns, Severity};

/// Collected samples are handed on after this time even if their stretch is not full: the sound has stopped.
const FLUSH_AFTER: Ns = 25_000_000;
/// Without a clock for this long, a receiver has to lock on to it again.
const LOST: Ns = 1_000_000;

struct Sheet {
    /// Frames per second: the lowest and the highest, or every one that works.
    rates: Vec<f64>,
    exact_rates: bool,
    /// Bit clocks per half frame that it understands.
    slots: Vec<f64>,
    /// Frames until it has locked on to the clocks.
    lock_frames: u32,
}

pub(super) struct Receiver {
    sheet: Sheet,
    /// Data starts one clock after the word select moves (Philips), else at once (left-justified).
    pub philips: bool,
    /// Format of the last frames, and whether they can be played.
    judged: Option<(u32, u8, bool)>,
    playable: bool,
    frames: u64,
    locked: u32,
    until: Ns,
    stretch: Stretch,
}

impl Receiver {
    pub fn new(figures: &Figures) -> Self {
        let exact = figures.list("sample_rates");
        let sheet = Sheet {
            exact_rates: !exact.is_empty(),
            rates: if exact.is_empty() { figures.range("sample_rate").to_vec() } else { exact },
            slots: figures.list("slots"),
            lock_frames: figures.number("lock_frames") as u32,
        };
        Self { sheet, philips: true, judged: None, playable: false, frames: 0, locked: 0, until: 0, stretch: Stretch::default() }
    }
    /// Power-up, or something changed on which the clocks depend.
    pub fn restart(&mut self) {
        (self.judged, self.locked) = (None, 0);
    }
    pub fn frames(&self) -> u64 {
        self.frames
    }
    pub fn rate(&self) -> u32 {
        self.judged.map_or(0, |(rate, ..)| rate)
    }

    /// Takes frames. `also` looks at what else the chip wants of the clocks when their format is new; `play` gets the
    /// samples, 1.0 = full scale, and returns volts. Finished stretches go to `done`.
    pub fn take(
        &mut self,
        ctx: &mut Ctx,
        frames: &[I2sFrame],
        flush: u32,
        also: impl FnOnce(&mut Ctx, &I2sFrame) -> bool,
        mut play: impl FnMut([f32; 2]) -> [f32; 2],
        mut done: impl FnMut(&mut Ctx, Done),
    ) {
        let Some(first) = frames.first() else { return };
        let format = (first.rate, first.slot, first.delayed);
        if self.judged != Some(format) {
            (self.judged, self.locked) = (Some(format), 0);
            self.playable = self.understands(ctx, first) && also(ctx, first);
        }
        let begin = ctx.now().saturating_sub(frames.len() as u64 * 1_000_000_000 / u64::from(first.rate.max(1)));
        if begin > self.until + LOST {
            self.locked = 0;
        }
        self.until = ctx.now();
        self.frames += frames.len() as u64;
        if !self.playable {
            return;
        }
        if let Some(stretch) = self.stretch.begin(begin, first.rate) {
            done(ctx, stretch);
        }
        for frame in frames {
            let heard = if self.locked < self.sheet.lock_frames {
                self.locked += 1;
                [0.0; 2]
            } else {
                [frame.left, frame.right].map(|sample| self.sample(sample, first.delayed) as f32 / 2_147_483_648.0)
            };
            if let Some(stretch) = self.stretch.push(play(heard)) {
                done(ctx, stretch);
            }
        }
        ctx.cancel(flush);
        if !self.stretch.is_empty() {
            ctx.after(FLUSH_AFTER, flush);
        }
    }
    /// What is left when no more frames come.
    pub fn flush(&mut self) -> Option<Done> {
        self.stretch.take()
    }

    /// A chip that expects the first bit a clock earlier or later than it comes is one bit off.
    fn sample(&self, sample: i32, delayed: bool) -> i32 {
        match (delayed, self.philips) {
            (true, false) => (sample as u32 >> 1) as i32,
            (false, true) => sample << 1,
            _ => sample,
        }
    }

    fn understands(&self, ctx: &mut Ctx, frame: &I2sFrame) -> bool {
        let name = ctx.reference();
        let rate = f64::from(frame.rate);
        let wanted = &self.sheet.rates;
        let near = |known: &f64| (rate - known).abs() <= known * 0.03;
        let known = if self.sheet.exact_rates {
            wanted.iter().any(near)
        } else {
            matches!(wanted[..], [low, high] if (low * 0.97..=high * 1.03).contains(&rate))
        };
        if !known {
            let list = wanted.iter().map(|rate| (rate / 1e3).to_string()).collect::<Vec<_>>();
            let list = list.join(if self.sheet.exact_rates { ", " } else { " to " });
            ctx.report(Severity::Error, Kind::Silent, &[&name, "rate"], || {
                format!("{name} gets {} kHz sound, but it only takes {list} kHz: no sound", rate / 1e3)
            });
            return false;
        }
        if !self.sheet.slots.contains(&f64::from(frame.slot)) {
            let frames = self.sheet.slots.iter().map(|slot| (slot * 2.0).to_string()).collect::<Vec<_>>().join(", ");
            ctx.report(Severity::Error, Kind::Silent, &[&name, "frame"], || {
                let clocks = u32::from(frame.slot) * 2;
                format!("{name} gets {clocks} bit clocks per frame, but it only takes {frames}: no sound")
            });
            return false;
        }
        if frame.delayed != self.philips {
            let formats = ["left-justified", "Philips (standard I2S)"];
            let (sent, expected) = (formats[usize::from(frame.delayed)], formats[usize::from(self.philips)]);
            ctx.report(Severity::Warning, Kind::Signal, &[&name], || {
                format!("the firmware sends sound in {sent} format, but {name} is set to {expected}: every sample is one bit off, which sounds like loud noise")
            });
        }
        true
    }
}

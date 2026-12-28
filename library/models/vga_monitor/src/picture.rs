//! What happened on the colour wires during a frame, and how it becomes a picture.
use super::modes::Mode;
use board::Ns;

/// From this time after the start of the frame on, the colour is this.
#[derive(Debug, Clone, Copy)]
struct Note {
    at: u32,
    rgb: [u8; 3],
}

/// More changes than the pixels of the largest picture can only come from a source gone wild.
const MOST_NOTES: usize = 1 << 22;
const MOST_LINES: usize = 1 << 14;

/// Times are nanoseconds after the start of the frame. The monitor drops a frame long before they run over.
#[derive(Debug, Default)]
pub(super) struct Notes {
    base: Ns,
    colours: Vec<Note>,
    lines: Vec<u32>,
}

/// Where the picture lies: its size, the length of a pixel, and the way from the start of a line to the first one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Window {
    pub width: u32,
    pub height: u32,
    pixel_ns: f64,
    left_ns: f64,
    first_line: usize,
}

impl Notes {
    fn after_start(&self, at: Ns) -> u32 {
        u32::try_from(at.saturating_sub(self.base)).unwrap_or(u32::MAX)
    }

    pub fn colour(&mut self, at: Ns, rgb: [u8; 3]) {
        let at = self.after_start(at);
        if let Some(last) = self.colours.last_mut().filter(|last| last.at >= at) {
            last.rgb = rgb; // the bits of a pixel come one by one
        } else if self.colours.len() < MOST_NOTES {
            self.colours.push(Note { at, rgb });
        }
    }

    /// A horizontal pulse started here.
    pub fn line(&mut self, start: Ns) {
        if self.lines.len() < MOST_LINES {
            self.lines.push(self.after_start(start));
        }
    }

    /// Forgets everything before `start`, where the next frame begins.
    pub fn restart(&mut self, start: Ns, now: [u8; 3]) {
        let cut = self.after_start(start);
        let kept = self.colours.partition_point(|note| note.at <= cut);
        let first = kept.checked_sub(1).map_or(now, |last| self.colours[last].rgb);
        self.colours.drain(..kept);
        self.colours.insert(0, Note { at: 0, rgb: first });
        self.lines.drain(..self.lines.partition_point(|line| *line < cut));
        for at in self.colours[1..].iter_mut().map(|note| &mut note.at).chain(&mut self.lines) {
            *at -= cut;
        }
        self.base = start;
    }

    /// Length of a line of the frame that ends at `end`. Pulses that are missing or too many, as some sources have them
    /// during the vertical pulse, do not matter.
    pub fn line_ns(&self, end: Ns) -> Option<f64> {
        let end = self.after_start(end);
        let lines = &self.lines[..self.lines.partition_point(|line| *line <= end)];
        let mut steps: Vec<u32> = lines.windows(2).map(|pair| pair[1] - pair[0]).collect();
        steps.sort_unstable();
        let usual = f64::from(*steps.get(steps.len() / 2)?);
        let (sum, count) = steps
            .iter()
            .map(|step| f64::from(*step))
            .filter(|step| (step / usual - 1.0).abs() < 0.02)
            .fold((0.0, 0_u32), |(sum, count), step| (sum + step, count + 1));
        (usual > 0.0).then(|| sum / f64::from(count))
    }

    /// Fills `out` with the picture in the window, sampled in the middle of each pixel.
    pub fn draw(&self, window: &Window, out: &mut Vec<u8>) {
        let width = window.width as usize;
        out.clear();
        out.resize(width * window.height as usize * 3, 0);
        let Some(mut now) = self.colours.first() else { return };
        let mut coming = self.colours[1..].iter().peekable();
        for (y, row) in out.chunks_exact_mut(width * 3).enumerate() {
            let Some(line) = self.lines.get(window.first_line + y) else { return };
            let start = f64::from(*line) + window.left_ns;
            let mut x = 0;
            while x < width {
                let end = coming.peek().map_or(width, |next| {
                    let pixels = (f64::from(next.at) - start) / window.pixel_ns - 0.5;
                    pixels.ceil().clamp(0.0, width as f64) as usize
                });
                if end > x {
                    row[x * 3..end * 3].as_chunks_mut::<3>().0.fill(now.rgb);
                    x = end;
                }
                if x < width
                    && let Some(next) = coming.next()
                {
                    now = next;
                }
            }
        }
    }

    /// Up to `count` colour changes, spread over the frame, as shares of the line they are in.
    fn shares(&self, line_ns: f64, count: usize) -> Vec<f64> {
        let step = (self.colours.len() / count).max(1);
        let mut line = 0;
        let mut shares = Vec::with_capacity(count + 1);
        for note in self.colours.iter().skip(1).step_by(step) {
            while self.lines.get(line + 1).is_some_and(|next| *next <= note.at) {
                line += 1;
            }
            match self.lines.get(line) {
                Some(start) if *start <= note.at => shares.push(f64::from(note.at - start) / line_ns),
                _ => {}
            }
        }
        shares
    }

    /// First and last line with light, and the earliest and latest light in any line, in nanoseconds.
    fn lit(&self, line_ns: f64) -> Option<([usize; 2], [f64; 2])> {
        let mut line = 0;
        let mut found: Option<([usize; 2], [f64; 2])> = None;
        let ends = self.colours.iter().skip(1).map(|note| note.at);
        for (note, end) in self.colours.iter().zip(ends).filter(|(note, _)| note.rgb != [0; 3]) {
            while self.lines.get(line + 1).is_some_and(|next| *next <= note.at) {
                line += 1;
            }
            let start = f64::from(*self.lines.get(line)?);
            let from = (f64::from(note.at) - start).max(0.0);
            let to = (f64::from(end) - start).min(line_ns);
            let (rows, columns) = found.get_or_insert(([line; 2], [from, to]));
            rows[1] = line;
            *columns = [columns[0].min(from), columns[1].max(to)];
        }
        found
    }
}

/// Colour changes that are looked at to find the pixel clock, and how many it takes at least.
const SAMPLES: usize = 512;
const FEWEST_SAMPLES: usize = 32;
/// How well they must fall on the pixels: 1 is all exactly, 0 is anywhere.
const GOOD_FIT: f64 = 0.9;
/// Pixels per line that are tried, as a share of the usual number to both sides.
const SEARCH: f64 = 0.06;
/// Searches before a signal is taken to have no pixels.
const PATIENCE: u32 = 30;
/// Frames between two looks at which part of the frame is lit, which takes a walk through all changes.
const LOOK_EVERY: u32 = 16;

/// How the picture is cut out of the signal.
#[derive(Debug, Default)]
pub(super) struct Fit {
    clocks: Option<u32>,
    /// Searches in a row that found nothing.
    tries: u32,
    frames: u32,
    /// The part of the frame that has been lit so far: lines, and nanoseconds of the line.
    lit: Option<([usize; 2], [f64; 2])>,
}

impl Fit {
    /// Pixels per line, with those between the pictures.
    pub fn clocks(&self) -> Option<u32> {
        self.clocks
    }

    /// `None` until something can be seen.
    pub fn window(&mut self, notes: &Notes, mode: Option<&Mode>, line_ns: f64) -> Option<Window> {
        if self.frames.is_multiple_of(LOOK_EVERY) {
            self.look(notes, line_ns);
        }
        self.frames = self.frames.wrapping_add(1);
        let Some(mode) = mode else { return self.around_light() };
        let clocks = self.count_clocks(&notes.shares(line_ns, SAMPLES), mode.line.total);
        let pixel_ns = line_ns / f64::from(clocks);
        let mut left = f64::from(mode.line.sync + mode.line.back_porch);
        let above = f64::from(mode.frame.sync + mode.frame.back_porch) * line_ns;
        // In a standard signal both pulses start together. Sources that count from the first pixel move VSYNC there
        // instead, `left` pixels after a horizontal pulse. Half way between the two leaves the most room for either.
        let wanted = above - left * pixel_ns / 2.0;
        let mut top = notes.lines.iter().position(|line| f64::from(*line) >= wanted - line_ns / 2.0)?;
        if let Some((rows, columns)) = self.lit {
            left = moved_in(left, mode.line.active, columns.map(|ns| ns / pixel_ns));
            top = moved_in(top as f64, mode.frame.active, [rows[0] as f64, rows[1] as f64 + 1.0]) as usize;
        }
        Some(Window { width: mode.line.active, height: mode.frame.active, pixel_ns, left_ns: left * pixel_ns, first_line: top })
    }

    fn look(&mut self, notes: &Notes, line_ns: f64) {
        let Some((rows, columns)) = notes.lit(line_ns) else { return };
        let (all_rows, all_columns) = self.lit.get_or_insert((rows, columns));
        *all_rows = [all_rows[0].min(rows[0]), all_rows[1].max(rows[1])];
        *all_columns = [all_columns[0].min(columns[0]), all_columns[1].max(columns[1])];
    }

    /// Pixels per line: what fits the changes, as long as there are enough of them, else the usual number.
    fn count_clocks(&mut self, shares: &[f64], usual: u32) -> u32 {
        let mut clocks = self.clocks.unwrap_or(usual);
        if shares.len() >= FEWEST_SAMPLES {
            if fits(shares, clocks) {
                self.tries = 0;
            } else if self.tries < PATIENCE {
                self.tries += 1;
                clocks = nearest_fit(shares, usual).unwrap_or(clocks);
            }
        }
        self.clocks = Some(clocks);
        clocks
    }

    /// For a timing that is in no table: everything that is ever lit, with square pixels on a 4:3 picture.
    fn around_light(&self) -> Option<Window> {
        let ([top, bottom], [left_ns, right_ns]) = self.lit?;
        let height = (bottom - top + 1) as u32;
        let width = (height * 4 / 3).max(1);
        Some(Window { width, height, pixel_ns: (right_ns - left_ns) / f64::from(width), left_ns, first_line: top })
    }
}

/// Where a picture of this size starts when light that sticks out over its edge is moved in. More light than fits says
/// nothing: the source does not go dark between the pictures.
fn moved_in(start: f64, size: u32, [from, to]: [f64; 2]) -> f64 {
    let size = f64::from(size);
    let (from, to) = (from.round(), to.round());
    if to - from > size { start } else { start.min(from).max(to - size) }
}

/// With this many pixels per line the changes all have the same place within their pixel: the mean of unit vectors that
/// point to it is nearly as long as one of them.
fn fits(shares: &[f64], clocks: u32) -> bool {
    let turn = std::f64::consts::TAU * f64::from(clocks);
    let (sin, cos) = shares.iter().map(|share| (share * turn).sin_cos()).fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
    sin.hypot(cos) > GOOD_FIT * shares.len() as f64
}

/// The number of pixels per line closest to the usual one that fits.
fn nearest_fit(shares: &[f64], usual: u32) -> Option<u32> {
    let reach = (f64::from(usual) * SEARCH) as u32;
    (0..=reach).flat_map(|off| [usual + off, usual - off]).find(|clocks| fits(shares, *clocks))
}

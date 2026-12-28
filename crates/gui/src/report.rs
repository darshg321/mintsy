//! `--report`: how the app does in a real window, measured while somebody uses it, for whoever works on it. A short text with no
//! names and no paths, which stays on this computer.
use crate::clock::Instant;
use eframe::egui;
use egui::Context;
use std::fmt::Write as _;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// Two pictures farther apart than this were not made because something moved.
const PAUSE: Duration = Duration::from_millis(100);
/// Parts of a second in which the system counts processor time.
const TICKS: f64 = 100.0;

/// What to try, each for a few seconds.
pub const TRY: [&str; 8] = [
    "drag the board with the mouse, turn the wheel, and use two fingers and a pinch on the touchpad",
    "resize the window by its edges and corners, and move it by the bar at the top",
    "double-click the bar at the top, and use the three buttons at its right",
    "move the window to another screen, if there is one",
    "press a button on the board, hold one down with shift and a click, pull the USB plug out and put it in",
    "Ctrl with +, - and 0, and switch the desktop between light and dark",
    "press F5 to pause, and leave it alone for ten seconds; then run it for ten seconds without touching anything",
    "close it once with its button and once with Ctrl-C in the terminal; if you like, once after the computer has slept",
];

/// Complaints of the libraries, and which graphics adapter they found.
static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
struct Listener;
impl log::Log for Listener {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        let text = record.args().to_string();
        let is_adapter = text.contains("opengl renderer");
        if !is_adapter && record.level() > log::Level::Warn {
            return;
        }
        let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
        let text = if is_adapter {
            text.trim().replace('\n', ", ")
        } else {
            format!("{}: {text}", record.level().as_str().to_lowercase())
        };
        if said.len() < 30 && !said.contains(&text) {
            said.push(text);
        }
    }
    fn flush(&self) {}
}

/// Listens to what the libraries have to say. Before the window is made, or it misses the graphics adapter.
pub fn listen() {
    if log::set_logger(&Listener).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
}

/// What the window was busy with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// The board is paused and nobody touches anything.
    Idle,
    /// The board runs and nobody touches anything.
    Running,
    /// Somebody moves the board or its size.
    Moving,
}

/// Time on the wall and on the processor, for one kind of being busy.
#[derive(Debug, Clone, Copy, Default)]
struct Spent {
    wall: Duration,
    window: f64,
    all: f64,
    pictures: usize,
}

#[derive(Debug)]
pub struct Report {
    start: Instant,
    first: Option<Duration>,
    board: Option<Duration>,
    last: Option<(Instant, Busy, f64, f64)>,
    spent: [Spent; 3],
    /// Milliseconds from one picture to the next while something moves, and what each took of the processor.
    gaps: Vec<f32>,
    works: Vec<f32>,
    sizes: Vec<String>,
}

impl Report {
    /// `start`: when the program began.
    pub fn new(start: Instant) -> Self {
        Self {
            start,
            first: None,
            board: None,
            last: None,
            spent: [Spent::default(); 3],
            gaps: Vec::new(),
            works: Vec::new(),
            sizes: Vec::new(),
        }
    }

    /// Once for every picture. `work`: seconds that the last one took of the processor.
    pub fn picture(&mut self, ctx: &Context, busy: Busy, has_board: bool, work: Option<f32>) {
        let now = Instant::now();
        // the first one is only on the screen when the second begins
        if self.last.is_some() && self.first.is_none() {
            self.first = Some(self.start.elapsed());
        }
        if has_board && self.board.is_none() {
            self.board = Some(self.start.elapsed());
        }
        let (window, all) = (processor_time("/proc/thread-self/stat"), processor_time("/proc/self/stat"));
        if let Some((then, was, window_then, all_then)) = self.last {
            let gap = now - then;
            let spent = &mut self.spent[was as usize];
            spent.wall += gap;
            spent.window += window - window_then;
            spent.all += all - all_then;
            spent.pictures += 1;
            if was == Busy::Moving && busy == Busy::Moving && gap < PAUSE {
                self.gaps.push(gap.as_secs_f32() * 1000.0);
                self.works.extend(work.map(|work| work * 1000.0));
            }
        }
        self.last = Some((now, busy, window, all));
        let window = ctx.content_rect().size() * ctx.pixels_per_point();
        let size = format!("{:.0}x{:.0} at {:.2}", window.x, window.y, ctx.pixels_per_point());
        if self.sizes.last() != Some(&size) {
            if self.sizes.len() > 7 {
                self.sizes.remove(1);
            }
            self.sizes.push(size);
        }
    }

    /// The text, with everything until now.
    pub fn text(&self) -> String {
        let mut out = String::from("boardsim-gui in a real window\n");
        let time =
            |time: Option<Duration>| time.map_or("never".to_owned(), |time| format!("{:.0} ms", time.as_secs_f64() * 1000.0));
        let _ = writeln!(out, "first picture after         {}", time(self.first));
        let _ = writeln!(out, "first picture of a board    {}", time(self.board));
        let _ = writeln!(out, "while something moves       {}", moving(&self.gaps, &self.works));
        for (busy, name) in [(Busy::Idle, "paused, not touched         "), (Busy::Running, "running, not touched        ")] {
            let Spent { wall, window, all, pictures } = self.spent[busy as usize];
            let seconds = wall.as_secs_f64();
            if seconds < 1.0 {
                let _ = writeln!(out, "{name}not tried");
                continue;
            }
            let share = |ticks: f64| 100.0 * ticks / TICKS / seconds;
            let _ = writeln!(
                out,
                "{name}window {:.1} % of a core, everything {:.0} %, {:.1} pictures a second, over {seconds:.0} s",
                share(window),
                share(all),
                pictures as f64 / seconds
            );
        }
        let _ = writeln!(out, "sizes in pixels and scale   {}", self.sizes.join("; "));
        let _ = writeln!(
            out,
            "kind of session             {}",
            if std::env::var_os("WAYLAND_DISPLAY").is_some() { "Wayland" } else { "X11" }
        );
        let said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
        for text in said.iter() {
            let _ = writeln!(out, "{text}");
        }
        if !said.iter().any(|text| !text.contains("opengl")) {
            let _ = writeln!(out, "nothing went wrong that the libraries know of");
        }
        out
    }
}

/// The middle, and what one picture in a hundred is worse than.
fn moving(gaps: &[f32], works: &[f32]) -> String {
    if gaps.len() < 10 {
        return "not tried".into();
    }
    let at = |values: &[f32], share: f32| {
        let mut sorted = values.to_vec();
        sorted.sort_by(f32::total_cmp);
        sorted.get(((sorted.len() - 1) as f32 * share) as usize).copied().unwrap_or(0.0)
    };
    let work = if works.is_empty() {
        String::new()
    } else {
        format!("; {:.1} ms of work for each, {:.1} ms at worst", at(works, 0.5), at(works, 0.99))
    };
    format!(
        "{:.0} pictures a second, {:.1} ms between two, {:.1} ms at worst{work}, over {} pictures",
        1000.0 / at(gaps, 0.5).max(0.01),
        at(gaps, 0.5),
        at(gaps, 0.99),
        gaps.len()
    )
}

/// Ticks of the processor that a program or thread has used, from the text that the kernel has about it. 0 where there is none.
fn processor_time(file: &str) -> f64 {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    ticks(&text).unwrap_or(0.0)
}
/// The name is in brackets and may have spaces in it; user and system time are the 12th and 13th word after it.
fn ticks(text: &str) -> Option<f64> {
    let words: Vec<&str> = text.rsplit_once(')')?.1.split_whitespace().collect();
    Some(words.get(11)?.parse::<f64>().ok()? + words.get(12)?.parse::<f64>().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_of_the_processor_is_read_whatever_the_name() {
        assert_eq!(ticks("77 (a ) b) S 1 2 3 4 5 6 7 8 9 10 120 34 0 0 20"), Some(154.0));
        assert_eq!(ticks("nonsense"), None);
    }

    #[test]
    fn the_text_says_what_was_measured_and_what_was_not() {
        let mut report = Report::new(Instant::now());
        report.gaps = vec![16.0; 60];
        report.works = vec![2.5; 60];
        report.spent[Busy::Running as usize] = Spent { wall: Duration::from_secs(10), window: 20.0, all: 900.0, pictures: 15 };
        let text = report.text();
        assert!(text.contains("62 pictures a second, 16.0 ms between two, 16.0 ms at worst; 2.5 ms of work for each"), "{text}");
        assert!(
            text.contains(
                "running, not touched        window 2.0 % of a core, everything 90 %, 1.5 pictures a second, over 10 s"
            ),
            "{text}"
        );
        assert!(text.contains("paused, not touched         not tried"), "{text}");
        let home = std::env::home_dir().map_or_default(|home| home.to_string_lossy().into_owned());
        assert!(home.is_empty() || !text.contains(&home));
    }
}

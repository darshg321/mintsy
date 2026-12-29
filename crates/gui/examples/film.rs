//! Clips and pictures of the app for the site, without a window: `film BOARD WIDTHxHEIGHT@SCALE [light] [theme=NAME] [schematic|both] STEP...`
//!
//! What a step is, in real time, in which the board runs as well:
//! `wait:0.5` (seconds), `until:WORDS` (until something says that), `key:Ctrl+P`, `text:u5`, `go:TO,0.6` and `by:0,-50,0.6` (the pointer moves there, or by so much, in that time), `down` and `up` (its button; `down:Shift` and `up:Shift`), `click`,
//! `zoom:1.5`, `away` (no pointer), `left:300`, `right:300`, `bottom:300` (sizes of the docks, 0 closes), `tool:Review` (what is open below),
//! `record:NET,NET`, `do:press {"part":"SW1"}` (any command), `save:FILE.png`, `film:FILE.mkv` (from here on) and `cut` (until here).
//! TO is `600,300` or the name that a screen reader gets, like `Button SW1`. Sizes are those of a screen of scale 1.
//!
//! Films hold every picture as it was, with its time. `ffmpeg` has to be there. The pointer is drawn into them, because it is part of what is shown.
use eframe::egui;
use egui::{Color32, Event, Key, LayerId, Modifiers, PointerButton, Pos2, Shape, Stroke, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use gui::app::App;
use gui::middle::Middle;
use gui::shelf::Shelf;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

type Fault = Box<dyn std::error::Error>;

#[derive(Default)]
struct State {
    app: Option<App>,
    /// Where the pointer is drawn, and whether its button is down.
    pointer: Option<(Pos2, bool)>,
}

struct Studio {
    harness: Harness<'static, State>,
    film: Option<Film>,
}

/// Pictures on their way to `ffmpeg`, which has a thread of its own, so that the next one can be drawn meanwhile.
struct Film {
    pictures: SyncSender<Vec<u8>>,
    writer: JoinHandle<std::io::Result<()>>,
    ffmpeg: Child,
}

fn main() -> Result<(), Fault> {
    linked::register();
    control::keep_apart();
    let words: Vec<String> = std::env::args().skip(1).collect();
    let [board, size, rest @ ..] = &words[..] else { return Err("film BOARD WIDTHxHEIGHT@SCALE STEP...".into()) };
    let (width, height, scale) = size
        .split_once('@')
        .and_then(|(size, scale)| size.split_once('x').map(|(w, h)| (w, h, scale)))
        .ok_or("a size is like 1240x775@2")?;
    let harness = Harness::builder()
        .with_size(vec2(width.parse()?, height.parse()?))
        .with_pixels_per_point(scale.parse()?)
        // About as long as a picture takes: with the quarter of a second that is usual in tests no click would be short enough for one.
        .with_step_dt(0.03)
        .with_context_setup(gui::theme::set_up)
        .wgpu()
        .build_ui_state(draw, State::default());
    let mut studio = Studio { harness, film: None };
    let is = |word: &str| rest.iter().any(|other| other == word);
    let mut app = App::new(&studio.harness.ctx, Shelf::none());
    let kind = if is("light") { "light" } else { "dark" };
    app.set("appearance.theme", Some(&kind.into()));
    if let Some(name) = rest.iter().find_map(|word| word.strip_prefix("theme=")) {
        app.set(&format!("appearance.{kind}"), Some(&name.into()));
    }
    let middle = if is("both") {
        Middle::Both
    } else if is("schematic") {
        Middle::Schematic
    } else {
        Middle::Board
    };
    studio.harness.state_mut().app = Some(app);
    studio.app()?.look(board);
    let begin = Instant::now();
    while studio.app()?.board.is_none() {
        studio.pass(0.02)?;
        if begin.elapsed() > Duration::from_secs(90) {
            return Err(format!("{board} did not come up").into());
        }
    }
    studio.app()?.docks.middle = middle;
    studio.pass(0.5)?;
    for word in rest.iter().filter(|word| !matches!(word.as_str(), "light" | "both" | "schematic") && !word.starts_with("theme="))
    {
        let (step, given) = word.split_once(':').unwrap_or((word, ""));
        studio.step(step, given).map_err(|why| format!("{word}: {why}"))?;
    }
    studio.cut()
}

fn draw(ui: &mut egui::Ui, state: &mut State) {
    // In the whole window: the harness leaves an edge free.
    let mut whole = ui.new_child(egui::UiBuilder::new().max_rect(ui.content_rect()));
    whole.set_clip_rect(ui.content_rect());
    if let Some(app) = &mut state.app {
        app.show(&mut whole);
    }
    let Some((at, is_down)) = state.pointer else { return };
    let painter = ui.ctx().layer_painter(LayerId::new(egui::Order::Debug, egui::Id::unique("pointer")));
    let size = if is_down { 0.92 } else { 1.0 };
    let arrow = [(0.0, 0.0), (0.0, 17.0), (4.2, 13.2), (7.2, 19.8), (9.8, 18.6), (6.9, 12.2), (12.4, 12.0)];
    let corners: Vec<Pos2> = arrow.iter().map(|(x, y)| at + vec2(*x, *y) * size).collect();
    // The arrow is not convex: two shapes fill it, one line goes around.
    let fill = |part: &[usize]| Shape::convex_polygon(part.iter().map(|at| corners[*at]).collect(), Color32::WHITE, Stroke::NONE);
    painter.add(Shape::closed_line(corners.clone(), Stroke::new(3.0, Color32::from_black_alpha(200))));
    painter.add(fill(&[0, 1, 2, 5, 6]));
    painter.add(fill(&[2, 3, 4, 5]));
}

impl Studio {
    fn app(&mut self) -> Result<&mut App, Fault> {
        self.harness.state_mut().app.as_mut().ok_or_else(|| "no app".into())
    }

    fn step(&mut self, step: &str, given: &str) -> Result<(), Fault> {
        match step {
            "wait" => self.pass(given.parse()?)?,
            "key" => self.key(given)?,
            "text" => self.harness.event(Event::Text(given.to_owned())),
            "go" => {
                let (to, seconds) = given.rsplit_once(',').ok_or("go:TO,SECONDS")?;
                let to = self.place(to)?;
                self.go(to, seconds.parse()?)?;
            }
            "by" => {
                let numbers: Vec<f32> = given.split(',').filter_map(|number| number.parse().ok()).collect();
                let ([x, y, seconds], Some((at, _))) = (&numbers[..], self.harness.state().pointer) else {
                    return Err("by:X,Y,SECONDS, once the pointer is somewhere".into());
                };
                self.go(at + vec2(*x, *y), f64::from(*seconds))?;
            }
            "down" => self.button(true, given)?,
            "up" => self.button(false, given)?,
            "click" => {
                self.button(true, given)?;
                self.pass(0.12)?;
                self.button(false, given)?;
            }
            "until" => {
                let begin = Instant::now();
                while self.harness.query_all_by_label_contains(given).next().is_none() {
                    self.pass(0.1)?;
                    if begin.elapsed() > Duration::from_secs(60) {
                        return Err("it did not come".into());
                    }
                }
            }
            "away" => {
                self.harness.state_mut().pointer = None;
                self.harness.remove_cursor();
            }
            "zoom" => {
                // In small steps, as a wheel does it.
                let factor = given.parse::<f32>()?.powf(1.0 / 12.0);
                for _ in 0..12 {
                    self.harness.event(Event::Zoom(factor));
                    self.pass(0.03)?;
                }
            }
            "left" | "right" | "bottom" => {
                let size: f32 = given.parse()?;
                let docks = &mut self.app()?.docks;
                match step {
                    "left" => (docks.left, docks.left_size) = (size > 0.0, size),
                    "right" => (docks.right, docks.right_size) = (size > 0.0, size),
                    _ => docks.bottom_size = size,
                }
            }
            "tool" => {
                let docks = &mut self.app()?.docks;
                docks.tool = gui::tools::Tool::ALL.into_iter().find(|tool| tool.title() == given);
            }
            "record" => {
                let nets: Vec<String> = given.split(',').map(str::to_owned).collect();
                self.app()?.record(&nets);
            }
            "do" => {
                let (command, given) =
                    given.split_once(" {").map_or((given, "{}".to_owned()), |(name, rest)| (name, format!("{{{rest}")));
                // The table of commands wants names that stay; there are only a few in a film.
                let command: &'static str = Box::leak(command.to_owned().into_boxed_str());
                self.app()?.link.call(command, serde_json::from_str(&given)?)?;
            }
            "save" => {
                self.pass(0.05)?;
                self.harness.render()?.save(given)?;
                println!("{given}");
            }
            "film" => {
                let picture = self.harness.render()?;
                let mut ffmpeg = Command::new("ffmpeg")
                    .args([
                        "-y",
                        "-loglevel",
                        "error",
                        "-use_wallclock_as_timestamps",
                        "1",
                        "-f",
                        "rawvideo",
                        "-pix_fmt",
                        "rgba",
                        "-s",
                    ])
                    .arg(format!("{}x{}", picture.width(), picture.height()))
                    .args(["-i", "-", "-fps_mode", "vfr", "-c:v", "libx264rgb", "-qp", "0", "-preset", "ultrafast", given])
                    .stdin(Stdio::piped())
                    .spawn()?;
                let mut input = ffmpeg.stdin.take().ok_or("ffmpeg does not listen")?;
                let (pictures, come) = sync_channel::<Vec<u8>>(2);
                let writer = std::thread::spawn(move || come.iter().try_for_each(|picture| input.write_all(&picture)));
                self.film = Some(Film { pictures, writer, ffmpeg });
            }
            "cut" => self.cut()?,
            _ => return Err("no such step".into()),
        }
        self.pass(0.02)
    }

    /// Lets real time pass, in which the board runs, and keeps the pictures if a film is being made.
    fn pass(&mut self, seconds: f64) -> Result<(), Fault> {
        let start = Instant::now();
        loop {
            let begin = Instant::now();
            self.harness.step();
            if let Some(film) = &self.film {
                let picture = self.harness.render()?;
                film.pictures.send(picture.into_raw()).map_err(|_| "ffmpeg gave up")?;
                std::thread::sleep(Duration::from_millis(33).saturating_sub(begin.elapsed()));
            } else {
                std::thread::sleep(Duration::from_millis(8));
            }
            if start.elapsed().as_secs_f64() >= seconds {
                return Ok(());
            }
        }
    }

    fn cut(&mut self) -> Result<(), Fault> {
        let Some(Film { pictures, writer, mut ffmpeg }) = self.film.take() else { return Ok(()) };
        drop(pictures);
        writer.join().map_err(|_| "the writer fell over")??;
        if ffmpeg.wait()?.success() { Ok(()) } else { Err("ffmpeg gave up".into()) }
    }

    fn place(&mut self, to: &str) -> Result<Pos2, Fault> {
        if let Some((x, y)) = to.split_once(',')
            && let (Ok(x), Ok(y)) = (x.parse(), y.parse())
        {
            return Ok(pos2(x, y));
        }
        let found: Vec<_> = self.harness.query_all_by_label_contains(to).map(|node| node.rect().center()).collect();
        found.first().copied().ok_or_else(|| format!("nothing here is called {to}").into())
    }

    /// Fast at first, slow before it arrives, like a hand.
    fn go(&mut self, to: Pos2, seconds: f64) -> Result<(), Fault> {
        let from = self.harness.state().pointer.map_or(to, |(at, _)| at);
        let is_down = self.harness.state().pointer.is_some_and(|(_, is_down)| is_down);
        let start = Instant::now();
        loop {
            let share = if seconds > 0.0 { (start.elapsed().as_secs_f64() / seconds).min(1.0) } else { 1.0 };
            let at = from.lerp(to, (1.0 - (1.0 - share).powi(3)) as f32);
            self.harness.state_mut().pointer = Some((at, is_down));
            self.harness.event(Event::PointerMoved(at));
            self.pass(0.0)?;
            if share >= 1.0 {
                return Ok(());
            }
        }
    }

    fn button(&mut self, pressed: bool, held: &str) -> Result<(), Fault> {
        let pointer = self.harness.state_mut().pointer.as_mut().ok_or("the pointer is nowhere yet: go first")?;
        pointer.1 = pressed;
        let modifiers = modifiers(held.split('+'));
        let event = Event::PointerButton { pos: pointer.0, button: PointerButton::Primary, pressed, modifiers };
        self.harness.event_modifiers(event, modifiers);
        self.pass(0.0)
    }

    fn key(&mut self, words: &str) -> Result<(), Fault> {
        let (held, name) =
            words.rsplit_once('+').filter(|(before, after)| !before.is_empty() && !after.is_empty()).unwrap_or(("", words));
        let key = Key::from_name(name).ok_or("no such key")?;
        self.harness.key_press_modifiers(modifiers(held.split('+')), key);
        self.pass(0.0)
    }
}

fn modifiers<'a>(names: impl Iterator<Item = &'a str>) -> Modifiers {
    names.fold(Modifiers::NONE, |held, name| match name {
        "Ctrl" => held | Modifiers::CTRL | Modifiers::COMMAND,
        "Shift" => held | Modifiers::SHIFT,
        "Alt" => held | Modifiers::ALT,
        _ => held,
    })
}

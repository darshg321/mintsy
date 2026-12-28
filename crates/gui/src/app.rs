//! The window: a thin bar above, a thin bar below, docks that open and close, and the board in all the room that is left.
use crate::controls::Sliders;
use crate::hands::{Finger, Hands};
use crate::keys::{Action, Keys};
use crate::link::{Asked, Link, Wake};
use crate::live::{Board, Now};
use crate::palette::Palette;
use crate::report::{Busy, Report};
use crate::shelf::Shelf;
use crate::stage::{Done, Scene, Stage, Thing};
use crate::tools::console::Console;
use crate::tools::faults::Faults;
use crate::tools::programs::Programs;
use crate::tools::signals::Signals;
use crate::tools::{self, Tool};
use crate::{chosen, list, sound, start, status, theme, title};
use eframe::egui;
use egui::{CentralPanel, Context, Frame, Margin, Panel, Theme, ThemePreference, Ui, Vec2, vec2};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a message stays.
const NOTICE: Duration = Duration::from_secs(12);
/// Points that an arrow key moves the board by.
const STEP: f32 = 60.0;
const PANEL: Frame = Frame { inner_margin: Margin { left: 12, right: 12, top: 8, bottom: 8 }, ..Frame::NONE };

/// Which docks are open, and how large.
#[derive(Debug, Clone, PartialEq)]
pub struct Docks {
    pub left: bool,
    pub right: bool,
    pub tool: Option<Tool>,
    /// The one that the key for the bottom dock opens again.
    pub last_tool: Tool,
    pub left_size: f32,
    pub right_size: f32,
    pub bottom_size: f32,
}

pub struct App {
    pub link: Link,
    pub shelf: Shelf,
    pub board: Option<Arc<Board>>,
    pub now: Arc<Now>,
    pub stage: Stage,
    pub hands: Hands,
    pub chosen: Option<Thing>,
    pub docks: Docks,
    pub keys: Keys,
    pub palette: Option<Palette>,
    /// The problem that F8 went to last, by its sentence: the list changes while the board runs.
    pub problem: Option<String>,
    pub theme: ThemePreference,
    /// Of text, bars and signs, on top of the system's own scale. The board only has its zoom.
    pub size: f32,
    pub list: list::List,
    pub detail: chosen::Detail,
    pub start: start::Start,
    pub sound: sound::Sound,
    // the tools
    pub console: Console,
    pub signals: Signals,
    pub power: Meter,
    pub sliders: Sliders,
    pub programs: Programs,
    pub faults: Faults,
    /// The part of the `consumption` that the status bar shows.
    pub supplied: Meter,
    /// Shown for a while, until something else happens or somebody closes it.
    pub notice: Option<(String, Instant)>,
    /// Commands whose answer only matters if they fail.
    errands: Vec<Asked>,
    /// Measured in a real window, if somebody asks for it.
    pub report: Option<Report>,
    /// Kept for each board by name: nets of the recorder, the serial port.
    pub kept: Map<String, Value>,
    saved: Map<String, Value>,
}

/// Something that is measured again and again while somebody looks at it.
#[derive(Debug, Default)]
pub struct Meter {
    asked: Option<Asked>,
    when: Option<Instant>,
    pub reads: Option<Value>,
}
impl Meter {
    /// Asks every so often, and never a second time before there was an answer.
    pub fn look(&mut self, link: &Link, every: Duration, command: &'static str, given: impl FnOnce() -> Value) -> Option<&Value> {
        if let Some(answer) = self.asked.as_ref().and_then(Asked::take) {
            self.asked = None;
            self.reads = answer.ok().or_else(|| self.reads.take());
        }
        if self.asked.is_none() && self.when.is_none_or(|when| when.elapsed() >= every) {
            self.when = Some(Instant::now());
            self.asked = Some(link.ask(command, given()));
        }
        self.reads.as_ref()
    }
    pub fn forget(&mut self) {
        *self = Self::default();
    }
}

impl App {
    pub fn new(ctx: &Context, shelf: Shelf) -> Self {
        theme::set_up(ctx);
        let wake: Wake = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        let kept = shelf.window();
        let size = |name: &str, usual: f32| kept.get(name).and_then(Value::as_f64).map_or(usual, |size| size as f32);
        let is_open = |name: &str| kept.get(name).and_then(Value::as_bool).unwrap_or(false);
        let tool = |name: &str| kept.get(name).and_then(Value::as_str).and_then(Tool::named);
        let theme = match kept.get("theme").and_then(Value::as_str) {
            Some("dark") => ThemePreference::Dark,
            Some("light") => ThemePreference::Light,
            _ => ThemePreference::System,
        };
        ctx.set_theme(theme);
        // a system that says nothing gets the dark one
        ctx.options_mut(|options| {
            options.fallback_theme = Theme::Dark;
            // the keys for the size of the interface are among those of the app
            options.zoom_with_keyboard = false;
        });
        Self {
            link: Link::new(wake),
            board: None,
            now: Arc::default(),
            stage: Stage::default(),
            hands: Hands::default(),
            chosen: None,
            docks: Docks {
                left: is_open("left"),
                right: is_open("right"),
                tool: tool("tool"),
                last_tool: tool("last_tool").unwrap_or(Tool::Problems),
                left_size: size("left_size", 300.0),
                right_size: size("right_size", 370.0),
                bottom_size: size("bottom_size", 290.0),
            },
            keys: Keys::new(&shelf.keys()),
            palette: None,
            problem: None,
            theme,
            size: size("size", 1.0).clamp(theme::SIZES[0], theme::SIZES[theme::SIZES.len() - 1]),
            list: list::List::default(),
            detail: chosen::Detail::default(),
            start: start::Start::new(&shelf),
            sound: sound::Sound::default(),
            console: Console::default(),
            signals: Signals::default(),
            power: Meter::default(),
            sliders: Sliders::default(),
            programs: Programs::default(),
            faults: Faults::default(),
            supplied: Meter::default(),
            notice: None,
            errands: Vec::new(),
            report: None,
            saved: kept.clone(),
            kept,
            shelf,
        }
    }

    // ---- what happens -----------------------------------------------------------------------------------------------------
    /// Carries out a command and says only if it fails.
    pub fn tell(&mut self, command: &'static str, given: Value) {
        self.errands.push(self.link.ask(command, given));
    }
    /// Opens the form of a command.
    pub fn show_form(&mut self, command: &str) {
        self.palette = Some(Palette::form(command));
    }
    pub fn say(&mut self, message: impl Into<String>) {
        self.notice = Some((message.into(), Instant::now()));
    }
    /// Loads the board of a file or folder.
    pub fn load(&mut self, path: &str) {
        self.start.load(&self.link, path);
    }

    /// Makes something the chosen thing and shows it beside the board.
    pub fn choose(&mut self, thing: Option<Thing>) {
        if let Some(Thing::Part { name, .. }) = &thing {
            self.stage.reveal = Some(name.clone());
        }
        self.docks.right |= thing.is_some();
        if thing != self.chosen {
            self.detail = chosen::Detail::default();
        }
        self.chosen = thing;
    }
    /// Puts nets into the recorder and opens it.
    pub fn record(&mut self, nets: &[String]) {
        let Some(board) = self.board.clone() else { return };
        tools::signals::prepare(self, &board);
        for net in nets {
            if !self.signals.nets.contains(net) {
                self.signals.nets.push(net.clone());
            }
        }
        let nets = json!(self.signals.nets);
        self.keep("nets", nets);
        self.open(Some(Tool::Signals));
    }
    pub fn open(&mut self, tool: Option<Tool>) {
        self.docks.tool = tool;
        self.docks.last_tool = tool.unwrap_or(self.docks.last_tool);
    }

    /// Everything that the app can do by itself. `down` is false when the key comes up again.
    pub fn act(&mut self, action: Action, down: bool) {
        if action == Action::Press {
            if let Some(name) = self.chosen_button() {
                self.hands.finger(&self.link, &self.now, &name, Finger::Key, down);
            }
            return;
        }
        if !down {
            return;
        }
        let board = self.board.clone();
        match action {
            Action::Commands => self.palette = Some(Palette::commands()),
            Action::Find if board.is_some() => self.palette = Some(Palette::things()),
            Action::Close => self.close(),
            Action::RunPause => self.tell(if self.now.running { "pause" } else { "run" }, json!({})),
            Action::Step => self.tell("step", json!({})),
            Action::Restart => self.tell("reset", json!({})),
            Action::PowerCycle => self.tell("power", json!({ "to": "cycle" })),
            Action::SwitchOff if board.is_some() => self.tell("stop", json!({})),
            Action::Load => self.start.is_open = !self.start.is_open,
            Action::LeftDock => self.docks.left = !self.docks.left,
            Action::RightDock => self.docks.right = !self.docks.right,
            Action::BottomDock => {
                let last = self.docks.last_tool;
                self.open(if self.docks.tool.is_some() { None } else { Some(last) });
            }
            Action::Open(tool) => self.open(if self.docks.tool == Some(tool) { None } else { Some(tool) }),
            Action::Hold => {
                if let Some(name) = self.chosen_button() {
                    self.hands.hold(&self.link, &self.now, &name);
                }
            }
            Action::Larger => self.size = theme::SIZES.into_iter().find(|size| *size > self.size + 0.01).unwrap_or(self.size),
            Action::Smaller => {
                self.size = theme::SIZES.into_iter().rev().find(|size| *size < self.size - 0.01).unwrap_or(self.size);
            }
            Action::UsualSize => self.size = 1.0,
            Action::Keys => self.palette = Some(Palette::keys()),
            Action::Theme => {
                self.theme = match self.theme {
                    ThemePreference::System => ThemePreference::Dark,
                    ThemePreference::Dark => ThemePreference::Light,
                    ThemePreference::Light => ThemePreference::System,
                };
            }
            _ => {}
        }
        let Some(board) = board else { return };
        match action {
            Action::Usb => {
                for plug in board.main_plugs() {
                    self.hands.plug(&self.link, &plug.name, !self.now.is_in(&plug.name));
                }
            }
            Action::Record => {
                tools::signals::prepare(self, &board);
                self.open(Some(Tool::Signals));
                self.signals.record(&self.link);
            }
            Action::NextProblem => self.go_to_problem(1),
            Action::LastProblem => self.go_to_problem(-1),
            Action::Whole => self.stage.fit(&board),
            Action::Closer => self.stage.zoom(1.3, None, &board),
            Action::Farther => self.stage.zoom(1.0 / 1.3, None, &board),
            Action::GoLeft => self.stage.go(vec2(STEP, 0.0), &board),
            Action::GoRight => self.stage.go(vec2(-STEP, 0.0), &board),
            Action::GoUp => self.stage.go(vec2(0.0, STEP), &board),
            Action::GoDown => self.stage.go(vec2(0.0, -STEP), &board),
            Action::TurnOver => self.stage.turn(&board),
            _ => {}
        }
    }
    /// One thing after the other, from the top.
    fn close(&mut self) {
        if self.palette.take().is_some() || self.notice.take().is_some() {
            return;
        }
        if self.start.is_open && self.board.is_some() {
            self.start.is_open = false;
        } else if self.chosen.is_some() || self.docks.right {
            self.chosen = None;
            self.docks.right = false;
        } else {
            self.docks.tool = None;
        }
    }
    fn chosen_button(&self) -> Option<String> {
        let name = self.chosen.as_ref()?.name();
        let control = self.board.as_ref()?.control(name)?;
        (control.is == crate::live::Grip::Button).then(|| name.to_owned())
    }
    fn go_to_problem(&mut self, by: isize) {
        let now = self.now.clone();
        let serious: Vec<_> = now.serious().collect();
        if serious.is_empty() {
            self.problem = None;
            return self.say("Nothing is wrong so far.");
        }
        let count = serious.len() as isize;
        let last = self.problem.as_ref().and_then(|last| serious.iter().position(|problem| problem.message == *last));
        let next = last.map_or(if by > 0 { 0 } else { count - 1 }, |last| (last as isize + by).rem_euclid(count));
        let problem = serious[next as usize];
        self.problem = Some(problem.message.clone());
        let thing = problem.parts.first().map(|part| Thing::part(part)).or_else(|| problem.nets.first().cloned().map(Thing::Net));
        self.choose(thing);
    }

    // ---- one picture ----------------------------------------------------------------------------------------------------------
    fn catch_up(&mut self, ctx: &Context) {
        let seen = self.link.seen();
        let is_new = match (&self.board, &seen.board) {
            (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
            (None, None) => false,
            _ => true,
        };
        self.now = seen.now;
        if is_new {
            self.meet(seen.board.as_ref());
        }
        self.board = seen.board;
        self.console.update(&self.now);
        if let Some(trouble) = seen.trouble {
            self.say(trouble);
        }
        if let Some(board) = self.board.clone()
            && let Some(trouble) = self.hands.catch_up(&board, &self.now)
        {
            self.say(trouble);
        }
        start::catch_up(self);
        let mut failed = None;
        self.errands.retain(|errand| match errand.take() {
            None => true,
            Some(answer) => {
                failed = answer.err().or(failed.take());
                false
            }
        });
        if let Some(failed) = failed {
            self.say(failed);
        }
        if let Some((_, since)) = &self.notice {
            let left = NOTICE.saturating_sub(since.elapsed());
            if left.is_zero() { self.notice = None } else { ctx.request_repaint_after(left) }
        }
        if !ctx.input(|input| input.focused) {
            self.hands.let_go(&self.link);
        }
        let open = self.chosen.as_ref().filter(|_| self.docks.right).map(Thing::name);
        self.link.look_at(open);
    }
    /// A board is there that was not before, or has been built again.
    fn meet(&mut self, board: Option<&Arc<Board>>) {
        let name = |board: Option<&Arc<Board>>| board.map(|board| board.name.clone());
        if name(board) != name(self.board.as_ref()) {
            self.chosen = None;
            self.problem = None;
            self.hands = Hands::default();
            self.console = Console::default();
        }
        self.detail = chosen::Detail::default();
        self.supplied.forget();
        self.power.forget();
        if let Some(board) = board {
            self.start.is_open = false;
            let is_there = |thing: &Thing| match thing {
                Thing::Part { name, .. } => board.part(name).is_some() || board.picture.find(name).is_some(),
                Thing::Net(name) => board.net(name).is_some(),
            };
            self.chosen = self.chosen.take().filter(is_there);
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.catch_up(&ctx);
        if ctx.options(|options| options.theme_preference) != self.theme {
            ctx.set_theme(self.theme);
        }
        if (ctx.zoom_factor() - self.size).abs() > 0.001 {
            ctx.set_zoom_factor(self.size);
        }
        if self.palette.is_none() || ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            for (action, down) in self.keys.take(&ctx) {
                self.act(action, down);
            }
        }
        let c = theme::of(ui);
        let bar = Frame::NONE.fill(c.panel).inner_margin(Margin::symmetric(8, 0));
        Panel::top("title").exact_size(theme::TITLE_HEIGHT).frame(bar).show(ui, |ui| title::show(self, ui));
        Panel::bottom("status").exact_size(theme::STATUS_HEIGHT).frame(bar).show(ui, |ui| status::show(self, ui));
        let board = self.board.clone().filter(|_| !self.start.is_open);
        let Some(board) = board else {
            CentralPanel::no_frame().show(ui, |ui| start::show(self, ui));
            self.finish(ui);
            return;
        };
        let now = self.now.clone();
        let fill = PANEL.fill(c.panel);
        if self.docks.left {
            let size = Panel::left("left")
                .resizable(true)
                .default_size(self.docks.left_size)
                .size_range(180.0..=560.0)
                .frame(fill)
                .show(ui, |ui| list::show(self, ui, &board, &now));
            self.docks.left_size = size.response.rect.width();
        }
        if self.docks.right {
            let size = Panel::right("right")
                .resizable(true)
                .default_size(self.docks.right_size)
                .size_range(260.0..=720.0)
                .frame(fill)
                .show(ui, |ui| chosen::show(self, ui, &board, &now));
            self.docks.right_size = size.response.rect.width();
        }
        if let Some(tool) = self.docks.tool.filter(|tool| tool.is_offered(&board, &now)) {
            let most = (ui.available_height() - 120.0).max(120.0);
            let size = Panel::bottom("bottom")
                .resizable(true)
                .default_size(self.docks.bottom_size)
                .size_range(100.0..=most)
                .frame(fill.inner_margin(0))
                .show(ui, |ui| tools::dock(self, ui, tool, &board, &now));
            self.docks.bottom_size = size.response.rect.height();
        }
        CentralPanel::no_frame().show(ui, |ui| {
            let side = board.picture.side(self.stage.back);
            let coat = theme::coat(side.mask_colour.as_deref(), side.silk_colour.as_deref());
            let scene = Scene { board: &board, now: &now, link: &self.link, chosen: self.chosen.as_ref(), coat: &coat };
            for done in self.stage.show(ui, &scene, &mut self.hands) {
                match done {
                    Done::Chose(thing) => self.choose(thing),
                }
            }
        });
        self.finish(ui);
    }

    /// What lies over everything else, and keeping what has changed.
    fn finish(&mut self, ui: &mut Ui) {
        status::notice(self, ui);
        crate::palette::show(self, ui);
        title::borders(ui);
        let mut window = self.kept.clone();
        let docks = &self.docks;
        let theme = match self.theme {
            ThemePreference::Dark => "dark",
            ThemePreference::Light => "light",
            ThemePreference::System => "system",
        };
        let size = |size: f32| json!(size.round());
        window.extend([
            ("left".to_owned(), json!(docks.left)),
            ("right".to_owned(), json!(docks.right)),
            ("tool".to_owned(), json!(docks.tool.map(Tool::title))),
            ("last_tool".to_owned(), json!(docks.last_tool.title())),
            ("left_size".to_owned(), size(docks.left_size)),
            ("right_size".to_owned(), size(docks.right_size)),
            ("bottom_size".to_owned(), size(docks.bottom_size)),
            ("theme".to_owned(), json!(theme)),
            ("size".to_owned(), json!((f64::from(self.size) * 100.0).round() / 100.0)),
        ]);
        // not while an edge is being dragged
        if window != self.saved && !ui.input(|input| input.pointer.any_down()) {
            self.shelf.keep_window(window.clone());
            self.saved = window;
        }
    }
    /// What is kept for this board.
    pub fn keep(&mut self, key: &str, value: Value) {
        let Some(board) = &self.board else { return };
        let own = self.kept.entry(format!("board {}", board.spec.name)).or_insert_with(|| json!({}));
        own[key] = value;
    }
    pub fn kept(&self, key: &str) -> &Value {
        static NOTHING: Value = Value::Null;
        let own = self.board.as_ref().and_then(|board| self.kept.get(&format!("board {}", board.spec.name)));
        own.and_then(|own| own.get(key)).unwrap_or(&NOTHING)
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        if let Some(report) = &mut self.report {
            let moves = ui.input(|input| {
                input.pointer.is_moving() && input.pointer.any_down()
                    || input.smooth_scroll_delta() != Vec2::ZERO
                    || input.zoom_delta() != 1.0
            });
            let busy = match self.now.running {
                _ if moves => Busy::Moving,
                true => Busy::Running,
                false => Busy::Idle,
            };
            report.picture(ui.ctx(), busy, self.board.is_some(), frame.info().cpu_usage);
        }
        self.show(ui);
    }
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
    /// The board is switched off with its window, and its USB devices leave the computer.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.link.end();
        if let Some(report) = &self.report {
            let text = report.text();
            println!("\n{text}");
            if let Some(file) = self.shelf.keep_report(&text) {
                println!("Kept in {}", file.display());
            }
        }
    }
    fn persist_egui_memory(&self) -> bool {
        false
    }
}

/// The size of the window at the start.
pub const SIZE: Vec2 = vec2(1280.0, 800.0);

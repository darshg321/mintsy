//! The window: a thin bar above, a thin bar below, docks that open and close, and the board in all the room that is left.
use crate::clock::Instant;
use crate::controls::Sliders;
use crate::describe::{self, Describe};
use crate::hands::{Finger, Hands, after_a_click};
use crate::keys::{Action, Keys};
use crate::link::{Asked, Link, Wake};
use crate::live::{Board, Now, Problem};
use crate::looks::Looks;
use crate::middle::Middle;
use crate::palette::Palette;
use crate::report::{Busy, Report};
use crate::ruler::Ruler;
use crate::schematic::Sheets;
use crate::settings::{Page, Settings};
use crate::shelf::Shelf;
use crate::stage::{Done, Stage, Thing};
use crate::tools::compared::Compared;
use crate::tools::console::Console;
use crate::tools::faults::Faults;
use crate::tools::feed::Feed;
use crate::tools::harsh::Harsh;
use crate::tools::programs::Programs;
use crate::tools::radiation::Radiation;
use crate::tools::review::Review;
use crate::tools::signals::Signals;
use crate::tools::{self, Tool};
use crate::{chosen, layers, list, sound, start, status, theme, title};
use eframe::egui;
use egui::{CentralPanel, Context, Frame, Margin, Panel, Theme, Ui, Vec2, vec2};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;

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
    /// The left one shows layers instead of parts and nets.
    pub layers: bool,
    pub tool: Option<Tool>,
    /// The one that the key for the bottom dock opens again.
    pub last_tool: Tool,
    pub left_size: f32,
    pub right_size: f32,
    /// 0 until somebody has opened it: then it takes a share of the window.
    pub bottom_size: f32,
    pub middle: Middle,
    /// The share of the schematic when it is beside the board.
    pub sheet_share: f32,
}

pub struct App {
    pub ctx: Context,
    pub link: Link,
    pub shelf: Shelf,
    pub board: Option<Arc<Board>>,
    pub now: Arc<Now>,
    pub stage: Stage,
    pub sheets: Sheets,
    /// The mouse was over the schematic last, so keys for looking around are for that.
    pub on_sheets: bool,
    pub hands: Hands,
    /// What the window has told too early for this picture.
    later: Vec<egui::Event>,
    pub chosen: Option<Thing>,
    pub docks: Docks,
    pub keys: Keys,
    pub palette: Option<Palette>,
    /// The problem that F8 went to last.
    pub problem: Option<Problem>,
    pub settings: Settings,
    /// The key for the menu was pressed.
    pub opens_menu: bool,
    pub is_about: bool,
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
    pub review: Review,
    pub radiation: Radiation,
    pub harsh: Harsh,
    pub compared: Compared,
    pub feed: Feed,
    /// The entry of a part that is being written, and whether it is what is seen in the middle.
    pub describe: Option<Describe>,
    pub writes: bool,
    /// The list of parts that the library lacks is to be in sight.
    pub shows_lacks: bool,
    /// The part of the `consumption` that the status bar shows.
    pub supplied: Meter,
    /// Shown for a while, until something else happens or somebody closes it.
    pub notice: Option<(String, Instant)>,
    /// Commands whose answer only matters if they fail.
    errands: Vec<Asked>,
    /// Measured in a real window, if somebody asks for it.
    pub report: Option<Report>,
    /// Kept for the window.
    pub kept: Map<String, Value>,
    saved: Map<String, Value>,
    /// Kept with the project: how the board was looked at. Of one without a project it is only known until it is switched off.
    pub looks: Looks,
}

/// Something that is measured again and again while somebody looks at it.
#[derive(Debug, Default)]
pub struct Meter {
    asked: Option<Asked>,
    /// When it was asked last, and how the board was then.
    last: Option<(Instant, Arc<Now>)>,
    pub reads: Option<Value>,
}
impl Meter {
    /// Asks every so often, on a paused board also as soon as something about it has changed, and never a second time before there was
    /// an answer.
    pub fn look(
        &mut self,
        link: &Link,
        now: &Arc<Now>,
        every: Duration,
        command: &'static str,
        given: impl FnOnce() -> Value,
    ) -> Option<&Value> {
        if let Some(answer) = self.asked.as_ref().and_then(Asked::take) {
            self.asked = None;
            self.reads = answer.ok().or_else(|| self.reads.take());
        }
        let is_old = |(when, seen): &(Instant, Arc<Now>)| {
            let has_changed = !now.running && !Arc::ptr_eq(seen, now);
            has_changed || when.elapsed() >= if now.running { every } else { every * 5 }
        };
        if self.asked.is_none() && self.last.as_ref().is_none_or(is_old) {
            self.last = Some((Instant::now(), now.clone()));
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
        let mut kept = shelf.window();
        kept.retain(|name, _| !name.starts_with("board ")); // how boards were looked at is with their projects now
        let size = |name: &str, usual: f32| kept.get(name).and_then(Value::as_f64).map_or(usual, |size| size as f32);
        let is_open = |name: &str| kept.get(name).and_then(Value::as_bool).unwrap_or(false);
        let tool = |name: &str| kept.get(name).and_then(Value::as_str).and_then(Tool::named);
        ctx.options_mut(|options| {
            // a system that says nothing gets the dark theme
            options.fallback_theme = Theme::Dark;
            // the keys for the size of the interface are among those of the app
            options.zoom_with_keyboard = false;
        });
        let mut app = Self {
            ctx: ctx.clone(),
            link: Link::new(wake, shelf.watched()),
            board: None,
            now: Arc::default(),
            stage: Stage::default(),
            sheets: Sheets::default(),
            on_sheets: false,
            hands: Hands::default(),
            later: Vec::new(),
            chosen: None,
            docks: Docks {
                left: is_open("left"),
                right: is_open("right"),
                layers: is_open("layers"),
                tool: tool("tool"),
                last_tool: tool("last_tool").unwrap_or(Tool::Problems),
                left_size: size("left_size", 300.0),
                right_size: size("right_size", 370.0),
                bottom_size: size("bottom_size", 0.0),
                middle: Middle::Board,
                sheet_share: size("sheet_share", 0.5),
            },
            keys: Keys::default(),
            palette: None,
            problem: None,
            list: list::List::default(),
            detail: chosen::Detail::default(),
            start: start::Start::new(),
            sound: sound::Sound::default(),
            console: Console::default(),
            signals: Signals::default(),
            power: Meter::default(),
            sliders: Sliders::default(),
            programs: Programs::default(),
            faults: Faults::default(),
            review: Review::default(),
            radiation: Radiation::default(),
            harsh: Harsh::default(),
            compared: Compared::default(),
            feed: Feed::default(),
            describe: None,
            writes: false,
            shows_lacks: false,
            supplied: Meter::default(),
            notice: None,
            errands: Vec::new(),
            report: None,
            saved: kept.clone(),
            kept,
            looks: Looks::default(),
            settings: Settings::new(&shelf),
            opens_menu: false,
            is_about: false,
            shelf,
        };
        app.wear_settings();
        app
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
        self.notice = Some((crate::glance::sentence(&message.into()), Instant::now()));
    }
    /// Opens a project, by its folder or by the `KiCad` project it comes from. A board that has none yet gets asked for one.
    pub fn load(&mut self, path: &str) {
        self.start.load(&self.link, path, json!({}), self.shown());
    }
    /// Makes the project of a board in this folder and opens it.
    pub fn load_into(&mut self, path: &str, folder: &std::path::Path) {
        self.start.load(&self.link, path, json!({ "project": folder }), self.shown());
    }
    /// Loads a board without keeping anything of it.
    pub fn look(&mut self, path: &str) {
        self.start.load(&self.link, path, json!({ "temporary": true }), self.shown());
    }
    /// The board in the window.
    pub fn shown(&self) -> Option<String> {
        self.board.as_ref().map(|board| board.name.clone())
    }

    /// Makes something the chosen thing and shows it beside the board.
    pub fn choose(&mut self, thing: Option<Thing>) {
        self.stage.reveal.clone_from(&thing);
        self.sheets.reveal.clone_from(&thing);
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
    /// Shows what the pins on a net see when it moves.
    pub fn show_edge(&mut self, net: &str) {
        let Some(board) = self.board.clone() else { return };
        tools::signals::prepare(self, &board);
        self.signals.shows_edge = true;
        self.choose(Some(Thing::Net(net.to_owned())));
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
            Action::Load => {
                self.start.is_open = !self.start.is_open || self.board.is_none();
                self.start.is_typing = self.start.is_open;
                self.start.refresh();
            }
            Action::LeftDock | Action::Layers => {
                let layers = action == Action::Layers;
                // the key for what is open already closes it
                self.docks.left = !self.docks.left || self.docks.layers != layers;
                self.docks.layers = layers;
            }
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
            Action::Larger | Action::Smaller => {
                let size = json!(self.settings.size_after(action == Action::Larger));
                self.set("appearance.size", Some(&size));
            }
            Action::UsualSize => self.set("appearance.size", None),
            Action::Theme => {
                let next = match self.settings.config.text("appearance.theme").as_str() {
                    "system" => "dark",
                    "dark" => "light",
                    _ => "system",
                };
                self.set("appearance.theme", Some(&json!(next)));
            }
            Action::Units => {
                let is_mil = self.settings.config.is("appearance.units", "mil");
                self.set("appearance.units", Some(&json!(if is_mil { "mm" } else { "mil" })));
            }
            Action::Copy => {
                if let Some(thing) = &self.chosen {
                    self.ctx.copy_text(crate::glance::plain(thing.name()).to_owned());
                }
            }
            Action::Quit => self.ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Action::Settings => self.settings.open(Page::Group(0)),
            Action::Keys => self.settings.open(Page::Keys),
            Action::Menu => self.opens_menu = true,
            Action::About => self.is_about = true,
            _ => {}
        }
        let Some(board) = board else { return };
        match action {
            Action::ShowFiles => match &board.project {
                Some(folder) => self.link.show_in_files(folder),
                None => self.say("This board is only looked at, so there is no folder of it."),
            },
            Action::Keep if board.project.is_none() => {
                let from = self.start.from.clone();
                self.start.ask_for_a_place(&from);
            }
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
            Action::Copper | Action::Compare if board.picture.is_sketch => self.say("This board has no layout."),
            Action::Copper => {
                self.say(if board.laid {
                    "The board is switched on again, with ideal wires."
                } else {
                    "The board is switched on again, with its copper. The first time takes some seconds."
                });
                self.tell("physics", json!({ "level": if board.laid { "ideal" } else { "real" } }));
            }
            Action::Compare => {
                self.compared.ask(&self.link);
                self.open(Some(Tool::Problems));
            }
            Action::NextProblem => self.go_to_problem(1),
            Action::LastProblem => self.go_to_problem(-1),
            Action::BoardView => self.see(Middle::Board),
            Action::SchematicView => self.see(Middle::Schematic),
            Action::BothViews => self.see(Middle::Both),
            Action::LeaveSheet => self.leave_sheet(&board),
            Action::Whole => self.fit(&board),
            Action::Highlight => self.toggle_highlight(&board),
            Action::Ruler if self.middle() == Middle::Schematic => self.say("The ruler measures on the board."),
            Action::Ruler => self.stage.ruler = if self.stage.ruler.is_some() { None } else { Some(Ruler::default()) },
            Action::Zero if self.on_sheets => {}
            Action::Zero => self.stage.zero = if self.stage.pointer.is_some() { self.stage.pointer } else { None },
            Action::Closer => self.zoom(1.3, &board),
            Action::Farther => self.zoom(1.0 / 1.3, &board),
            Action::GoLeft => self.go(vec2(STEP, 0.0), &board),
            Action::GoRight => self.go(vec2(-STEP, 0.0), &board),
            Action::GoUp => self.go(vec2(0.0, STEP), &board),
            Action::GoDown => self.go(vec2(0.0, -STEP), &board),
            Action::TurnOver if self.middle() == Middle::Schematic => {}
            Action::TurnOver => self.stage.turn(&board),
            _ => {}
        }
    }
    /// One thing after the other, from the top.
    fn close(&mut self) {
        if std::mem::take(&mut self.is_about) || self.settings.page.take().is_some() {
            return;
        }
        if self.palette.take().is_some() || self.notice.take().is_some() {
            return;
        }
        if self.stage.ruler.take().is_some() || self.stage.highlight.take().is_some() || self.stage.zero.take().is_some() {
            return;
        }
        if self.start.question.take().is_some() || self.start.is_open && self.board.is_some() {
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
        let last = self.problem.as_ref().and_then(|last| serious.iter().position(|problem| problem.is_still(last)));
        let next = last.map_or(if by > 0 { 0 } else { count - 1 }, |last| (last as isize + by).rem_euclid(count));
        let problem = serious[next as usize];
        self.problem = Some(problem.clone());
        self.choose(tools::problems::place_of(problem));
    }

    // ---- one picture ----------------------------------------------------------------------------------------------------------
    fn catch_up(&mut self, ctx: &Context) {
        let seen = self.link.seen();
        let is_new = match (&self.board, &seen.board) {
            (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
            (None, None) => false,
            _ => true,
        };
        if let Some(why) = seen.now.unsaved.as_ref().filter(|why| self.now.unsaved.as_ref() != Some(why)) {
            self.say(format!("This project cannot be saved: {why}"));
        }
        let news = seen.now.kept_out.clone().filter(|text| self.now.kept_out.as_ref() != Some(text));
        self.now = seen.now;
        if let Some(news) = news {
            self.say(news);
        }
        if is_new {
            if let Some(old) = self.board.as_ref().filter(|old| old.is_elsewhere && seen.board.is_none()) {
                self.say(format!("{} has been switched off.", old.name));
            }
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
        describe::catch_up(self);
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
        if !self.errands.is_empty() {
            // what takes long says how far it is, which wakes nobody
            ctx.request_repaint_after(Duration::from_millis(250));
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
        let is_other = name(board) != name(self.board.as_ref());
        if is_other {
            self.chosen = None;
            self.problem = None;
            self.hands = Hands::default();
            self.console = Console::default();
            (self.programs, self.faults, self.sliders) = (Programs::default(), Faults::default(), Sliders::default());
            (self.radiation, self.harsh, self.compared) = (Radiation::default(), Harsh::default(), Compared::default());
            self.feed = Feed::default();
            self.close_entry();
        }
        self.detail = chosen::Detail::default();
        self.console.begin_again();
        // where nothing is typed the field shows what runs, which may be something else now
        self.programs.typed.retain(|_, typed| !typed.is_empty());
        self.supplied.forget();
        self.power.forget();
        self.start.refresh();
        if let Some(board) = board {
            if is_other {
                self.look_again(board);
            }
            self.link.ignore(self.looks.get("ignored").as_array().cloned().unwrap_or_default());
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
        if self.link.files_changed() {
            self.wear_settings();
        }
        // whoever types into a window over the others means that one
        let is_typing = self.palette.is_some() || self.settings.page.is_some();
        let escapes = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        // a menu or a list lies over everything, so it goes first and alone
        if escapes && egui::Popup::is_any_open(&ctx) {
            egui::Popup::close_all(&ctx);
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        }
        if !is_typing || ctx.input(|input| input.key_pressed(egui::Key::Escape)) && !self.settings.waits_for_a_key() {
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
                .show(
                    ui,
                    |ui| if self.docks.layers { layers::show(self, ui, &board) } else { list::show(self, ui, &board, &now) },
                );
            self.docks.left_size = size.response.rect.width();
        }
        // an entry takes the room, and has what is needed of the part in it
        if self.docks.right && !(self.writes && self.describe.is_some()) {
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
            if self.docks.bottom_size == 0.0 {
                self.docks.bottom_size = (0.3 * ui.available_height()).clamp(180.0, 300.0);
            }
            let size = Panel::bottom("bottom")
                .resizable(true)
                .default_size(self.docks.bottom_size)
                .size_range(100.0..=most)
                .frame(fill.inner_margin(0))
                .show(ui, |ui| tools::dock(self, ui, tool, &board, &now));
            self.docks.bottom_size = size.response.rect.height();
        }
        self.stage.notes = if self.docks.tool == Some(Tool::Review) { self.review.notes() } else { Vec::new() };
        if self.writes && self.describe.is_some() {
            describe::show(self, ui);
        } else {
            crate::next::show(self, ui, &board, &now);
            self.show_middle(ui, &board, &now);
        }
        self.finish(ui);
    }

    /// What somebody did on the board or in a menu.
    pub fn carry_out(&mut self, done: Done) {
        match done {
            Done::Chose(thing) => self.choose(thing),
            Done::Act(action) => self.act(action, true),
            Done::Tell(command, given) => self.tell(command, given),
            Done::Record(net) => self.record(&[net]),
            Done::Edge(net) => self.show_edge(&net),
            Done::Join(net) => {
                self.faults.join(&net);
                self.open(Some(Tool::Faults));
            }
            Done::Hold(part) => self.hands.hold(&self.link, &self.now, &part),
            Done::Switch(part, position) => self.hands.switch(&self.link, &part, &position),
            Done::Plug(plug, into) => self.hands.plug(&self.link, &plug, into),
            Done::Connect(part) => {
                self.choose(Some(Thing::part(&part)));
                self.detail.connect = Some(crate::connect::Connect::new(&self.link, &part));
            }
            Done::Describe(part) => self.describe(&part),
            Done::Copy(text) => self.ctx.copy_text(text),
            Done::Remark(remark) => self.review.open(remark),
        }
    }

    /// What lies over everything else, and keeping what has changed.
    fn finish(&mut self, ui: &mut Ui) {
        status::notice(self, ui);
        crate::palette::show(self, ui);
        crate::settings::show(self, ui);
        crate::about::show(self, ui);
        start::drops(self, ui);
        title::borders(ui);
        #[cfg(target_arch = "wasm32")]
        crate::online::hint(self, ui);
        self.note_looks(ui, false);
        let mut window = self.kept.clone();
        let docks = &self.docks;
        let size = |size: f32| json!(size.round());
        window.extend([
            ("left".to_owned(), json!(docks.left)),
            ("right".to_owned(), json!(docks.right)),
            ("layers".to_owned(), json!(docks.layers)),
            ("tool".to_owned(), json!(docks.tool.map(Tool::title))),
            ("last_tool".to_owned(), json!(docks.last_tool.title())),
            ("left_size".to_owned(), size(docks.left_size)),
            ("right_size".to_owned(), size(docks.right_size)),
            ("bottom_size".to_owned(), size(docks.bottom_size)),
            ("sheet_share".to_owned(), json!((f64::from(docks.sheet_share) * 100.0).round() / 100.0)),
        ]);
        // not while an edge is being dragged
        if window != self.saved && !ui.input(|input| input.pointer.any_down()) {
            self.shelf.keep_window(window.clone());
            self.saved = window;
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &Context, input: &mut egui::RawInput) {
        input.events.splice(0..0, std::mem::take(&mut self.later));
        if let Some(place) = after_a_click(&input.events) {
            self.later = input.events.split_off(place);
            ctx.request_repaint();
        }
    }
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
        self.keep_looks_at_the_end();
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

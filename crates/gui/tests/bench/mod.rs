//! The app without a window, with a board, for the tests of what a person does.
#![allow(clippy::unwrap_used, dead_code)] // every test program has its own copy and uses a part of it
use eframe::egui;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use gui::app::App;
use gui::shelf::Shelf;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub const PATIENCE: Duration = Duration::from_secs(30);

/// The app with a board: USB socket, regulator, processor, an LED, and two buttons, on its reset and its boot pin.
pub struct Bench {
    pub harness: Harness<'static, Option<App>>,
    pub folder: PathBuf,
}
impl Drop for Bench {
    fn drop(&mut self) {
        if let Some(app) = self.harness.state() {
            app.link.end();
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

pub fn folder() -> PathBuf {
    static NUMBER: AtomicUsize = AtomicUsize::new(0);
    let folder =
        std::env::temp_dir().join(format!("boardsim-gui-{}-{}", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}
/// The board of the tests of `boardsim`, with a second button from the supply to the boot pin.
pub fn demo(folder: &Path) -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/tests/demo/demo.net");
    let part = "(comp (ref \"SW2\") (value \"SW_Push\") (footprint \"Button_Switch_SMD:SW_SPST_B3U-1000P\") (libsource (lib \"Switch\") (part \"SW_Push\") (description \"\")))";
    let demo = std::fs::read_to_string(file).unwrap();
    let demo = demo.replace("(components", &format!("(components {part}"));
    let demo = demo.replace("(name \"+3V3\")", "(name \"+3V3\") (node (ref \"SW2\") (pin \"1\") (pintype \"passive\"))");
    let demo = demo.replace("(name \"/BOOT0\")", "(name \"/BOOT0\") (node (ref \"SW2\") (pin \"2\") (pintype \"passive\"))");
    let path = folder.join("demo.net");
    std::fs::write(&path, demo).unwrap();
    path.to_string_lossy().into_owned()
}
/// In the whole window: the harness leaves an edge free.
fn draw(ui: &mut egui::Ui, app: &mut Option<App>) {
    let mut whole = ui.new_child(egui::UiBuilder::new().max_rect(ui.content_rect()));
    whole.set_clip_rect(ui.content_rect());
    if let Some(app) = app {
        app.show(&mut whole);
    }
}

impl Bench {
    /// Without a board.
    pub fn empty(shelf: Shelf) -> Self {
        linked::register();
        control::keep_apart();
        let mut harness = Harness::builder()
            .with_size(vec2(1366.0, 768.0))
            .with_step_dt(1.0 / 60.0)
            .with_context_setup(gui::theme::set_up)
            .build_ui_state(draw, None);
        *harness.state_mut() = Some(App::new(&harness.ctx, shelf));
        harness.step();
        Self { harness, folder: folder() }
    }
    pub fn new() -> Self {
        let mut bench = Self::empty(Shelf::none());
        let board = demo(&bench.folder);
        bench.app_mut().look(&board);
        bench.wait("the board", |app| app.board.is_some());
        // its supplies come up
        bench.wait("3.3 V", |app| volts(app, "+3V3").is_some_and(|volts| volts > 3.2));
        bench
    }
    pub fn app(&self) -> &App {
        self.harness.state().as_ref().unwrap()
    }
    pub fn app_mut(&mut self) -> &mut App {
        self.harness.state_mut().as_mut().unwrap()
    }
    pub fn wait(&mut self, what: &str, is_so: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !is_so(self.app()) {
            assert!(
                start.elapsed() < PATIENCE,
                "waited in vain for {what}; the app says: {:?}; down: {:?}; at {:?}",
                self.app().notice,
                ["SW1", "SW2"].map(|part| self.app().now.is_closed(part)),
                ["/BOOT0", "/BUTTON", "+3V3"].map(|net| volts(self.app(), net))
            );
            self.harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        self.harness.step();
    }
    pub fn wait_for(&mut self, label: &str) {
        let start = Instant::now();
        while !self.is_there(label) {
            assert!(start.elapsed() < PATIENCE, "waited in vain for the words {label}");
            self.pass(20);
        }
    }
    /// Some real time passes, and nothing should happen in it.
    pub fn pass(&mut self, milliseconds: u64) {
        let start = Instant::now();
        let mut pictures = 0;
        while start.elapsed() < Duration::from_millis(milliseconds) || pictures < 3 {
            pictures += 1;
            self.harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn place(&self, label: &str) -> Rect {
        self.harness.get_by_label(label).rect()
    }
    /// Of several with this label, like the sign beside the board and the button of what is chosen, the one right above another thing.
    pub fn place_above(&self, label: &str, below: &str) -> Rect {
        let below = self.place(below);
        let all = self.harness.query_all_by_label(label).map(|node| node.rect());
        let above = all.filter(|rect| rect.bottom() <= below.top() + 1.0);
        above.min_by(|a, b| a.center().distance(below.center()).total_cmp(&b.center().distance(below.center()))).unwrap()
    }
    pub fn is_there(&self, label: &str) -> bool {
        self.harness.query_all_by_label_contains(label).next().is_some()
    }
    pub fn pointer(&mut self, at: Pos2, pressed: bool, held: Modifiers) {
        self.harness.event(Event::PointerMoved(at));
        self.harness.step();
        self.harness
            .event_modifiers(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: held }, held);
        self.harness.step();
    }
    pub fn click(&mut self, at: Pos2) {
        self.pointer(at, true, Modifiers::NONE);
        self.pointer(at, false, Modifiers::NONE);
        self.harness.step();
    }
    pub fn click_on(&mut self, label: &str) {
        let at = self.place(label).center();
        self.click(at);
    }
    pub fn key(&mut self, held: Modifiers, key: Key) {
        self.harness.key_press_modifiers(held, key);
        self.harness.step();
        self.harness.step();
    }
    pub fn write(&mut self, text: &str) {
        self.harness.event(Event::Text(text.to_owned()));
        self.harness.step();
        self.harness.step();
    }
    /// Opens the list of commands and takes the first that fits.
    pub fn command(&mut self, name: &str) {
        self.key(CTRL_SHIFT, Key::P);
        self.write(name);
        self.key(Modifiers::NONE, Key::Enter);
    }
}
pub const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
pub const CTRL_SHIFT: Modifiers = Modifiers { shift: true, ..CTRL };

pub fn volts(app: &App, net: &str) -> Option<f32> {
    app.now.volts(app.board.as_ref()?.net(net)?)
}

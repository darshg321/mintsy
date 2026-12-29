//! Without a board: the projects, and a way to another one.
use crate::app::App;
use crate::clock::Instant;
use crate::icons::{self, Icon};
use crate::link::{Asked, Link};
use crate::live::Board;
use crate::palette::Palette;
use crate::place::{self, Decision, Question};
use crate::shelf::{self, expand};
use crate::theme;
use crate::thumbs::{Paper, Thumbs};
use crate::title::short_path;
use crate::widgets::{cut_label, dim, link};
use eframe::egui;
use egui::{Align, Button, Layout, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, vec2};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Of a project in the list, and of its small picture.
const HIGH: f32 = 72.0;
const PICTURE: egui::Vec2 = vec2(88.0, 60.0);

/// A line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub folder: String,
    /// The `KiCad` project it comes from.
    from: String,
    drawing: Option<PathBuf>,
    /// "2026-12-28 01:15"
    used: String,
    errors: Option<u64>,
    /// The name of its session, which can be one of another program.
    running: Option<String>,
    trouble: Option<String>,
}
impl Project {
    /// A board that another program runs without a project.
    fn is_only_running(&self) -> bool {
        self.folder.is_empty()
    }
    fn read(line: &Value) -> Self {
        let text = |key: &str| line[key].as_str().map(str::to_owned);
        let run = &line["last_run"];
        Self {
            name: text("name").unwrap_or_default(),
            folder: text("folder").unwrap_or_default(),
            from: text("from").unwrap_or_default(),
            drawing: text("drawing").map(PathBuf::from),
            used: text("last_used").unwrap_or_default(),
            errors: run["errors"].as_u64(),
            running: text("running"),
            trouble: text("trouble"),
        }
    }
}

#[derive(Debug)]
struct Loading {
    asked: Asked,
    path: String,
    since: Instant,
    /// What the window showed when this was asked for. By the time of the answer it can show the new board already.
    before: Option<String>,
}

#[derive(Default)]
pub struct Start {
    /// Shown although there is a board.
    pub is_open: bool,
    /// Used last first.
    pub projects: Vec<Project>,
    /// The projects, and the boards that run on this computer.
    listing: Option<(Asked, Asked)>,
    /// The list has to be asked for again.
    is_old: bool,
    /// Something lay over the page that may have changed the list.
    was_covered: bool,
    #[cfg(not(target_arch = "wasm32"))]
    path: String,
    /// Somebody wants to type a path now.
    pub is_typing: bool,
    loading: Option<Loading>,
    failed: Option<String>,
    /// Boards that come with the program.
    examples: Vec<(String, PathBuf)>,
    /// The file dialog of the system is open.
    asked: Option<Asked>,
    pub question: Option<Question>,
    thumbs: Thumbs,
    /// What the board that is shown was loaded from.
    pub from: String,
}

impl Start {
    pub fn new() -> Self {
        Self { is_old: true, examples: shelf::examples(), ..Self::default() }
    }
    /// `more`: what `load` is told besides the board.
    pub fn load(&mut self, link: &Link, path: &str, more: Value, before: Option<String>) {
        (self.failed, self.question) = (None, None);
        crate::link::forget_work();
        let path = expand(path.trim()).to_string_lossy().into_owned();
        let mut given = more;
        given["board"] = json!(path);
        self.loading = Some(Loading { asked: link.ask("load", given), path, since: Instant::now(), before });
    }
    /// Shows a board that another program runs, without a project of it.
    fn join(&mut self, link: &Link, name: &str, before: Option<String>) {
        self.failed = None;
        let asked = link.ask("use", json!({ "name": name }));
        self.loading = Some(Loading { asked, path: String::new(), since: Instant::now(), before });
    }
    pub const fn is_loading(&self) -> bool {
        self.loading.is_some()
    }
    /// The projects besides the one that is open.
    pub fn others<'a>(&'a self, board: Option<&Arc<Board>>) -> impl Iterator<Item = &'a Project> {
        let own = board.and_then(|board| board.project.clone());
        let is_other = move |project: &&Project| own.as_ref().is_none_or(|own| own.as_path() != Path::new(&project.folder));
        self.projects.iter().filter(|project| project.trouble.is_none() && !project.is_only_running()).filter(is_other)
    }
    /// Names of the boards that run, whoever has switched them on.
    pub fn running(&self) -> impl Iterator<Item = &str> {
        self.projects.iter().filter_map(|project| project.running.as_deref())
    }
    pub fn fail(&mut self, error: String) {
        (self.failed, self.is_open) = (Some(error), true);
    }
    pub fn is_choosing(&self) -> bool {
        self.asked.is_some()
    }
    /// The answer is what to open.
    pub fn choose(&mut self, asked: Asked) {
        self.asked = Some(asked);
    }
    pub fn refresh(&mut self) {
        self.is_old = true;
    }
    pub fn ask_for_a_place(&mut self, board: &str) {
        self.question = Some(Question::about(board));
        self.is_open = true;
    }
}

/// Sees what has come of loading a board or choosing a file, whether or not anybody looks at this page.
pub fn catch_up(app: &mut App) {
    #[cfg(target_arch = "wasm32")]
    crate::online::catch_up(app);
    if let Some(answer) = app.start.loading.as_ref().and_then(|loading| loading.asked.take())
        && let Some(loading) = app.start.loading.take()
    {
        loaded(app, loading, answer);
    }
    if let Some(answer) = app.start.asked.as_ref().and_then(Asked::take) {
        app.start.asked = None;
        match answer {
            Ok(path) => path.as_str().into_iter().for_each(|path| app.load(path)),
            Err(error) => app.start.failed = Some(error),
        }
    }
    if let Some((projects, running)) = app.start.listing.take_if(|(projects, running)| projects.is_there() && running.is_there())
    {
        match projects.take().unwrap_or(Ok(Value::Null)) {
            Ok(list) => {
                app.start.projects = list["projects"].as_array().into_iter().flatten().map(Project::read).collect();
                let running = running.take().and_then(Result::ok).unwrap_or_default();
                let others = without_project(&app.link, &app.start.projects, &running);
                app.start.projects.splice(0..0, others);
            }
            Err(error) => app.start.failed = Some(error),
        }
    }
    if app.link.boards_changed(app.start.is_open || app.board.is_none()) {
        app.start.is_old = true;
    }
    if app.start.is_old && app.start.listing.is_none() {
        app.start.is_old = false;
        app.start.listing = Some((app.link.ask("projects", json!({})), app.link.ask("sessions", json!({}))));
    }
}
/// Boards that other programs run and keep nothing of.
fn without_project(link: &Link, projects: &[Project], sessions: &Value) -> Vec<Project> {
    let sessions = sessions["sessions"].as_array().into_iter().flatten().filter(|session| session["trouble"].is_null());
    let names = sessions.filter_map(|session| session["name"].as_str());
    let is_new = |name: &&str| !link.has(name) && projects.iter().all(|project| project.running.as_deref() != Some(name));
    names.filter(is_new).map(|name| Project::read(&json!({ "name": name, "running": name }))).collect()
}
/// What is good to know about a board that a terminal or an agent has switched on.
pub const ELSEWHERE: &str = "Another program runs this board, a terminal or an agent. You both see and do the same, and it goes on when this window is closed.";

fn loaded(app: &mut App, loading: Loading, answer: Result<Value, String>) {
    let Loading { path, before, .. } = loading;
    match answer {
        Ok(board) => {
            // the window shows one board, and what nobody sees should not go on running
            let name = board["name"].as_str().or(board["current"].as_str()).unwrap_or_default();
            let others =
                if host::IN_BROWSER { before.into_iter().filter(|old| old != name).collect() } else { app.link.others(name) };
            for old in others {
                app.tell("stop", json!({ "name": old }));
            }
            if !app.link.has(name) {
                app.say(ELSEWHERE);
            } else if board["attached"] == true {
                // whoever opens again what is open wants it as its files are now: they were changed in KiCad, or dropped on the page once more
                app.tell("reset", json!({}));
            }
            app.start.from = path;
            app.start.is_open = false;
            app.start.refresh();
            // it has been read again, so its small picture may be an old one
            let drawings: Vec<PathBuf> = app.start.projects.iter().filter_map(|project| project.drawing.clone()).collect();
            for drawing in &drawings {
                app.start.thumbs.forget(drawing);
            }
        }
        #[cfg(target_arch = "wasm32")]
        Err(error) if error.starts_with("no project yet") => {
            let project = crate::online::place(&path);
            app.start.load(&app.link, &path, json!({ "project": project }), before);
        }
        #[cfg(not(target_arch = "wasm32"))]
        Err(error) if error.starts_with("no project yet") => app.start.ask_for_a_place(&path),
        Err(error) => {
            app.start.failed = Some(error);
            app.start.is_open = true;
        }
    }
}

/// The files among which somebody has to choose, if that is all that is wrong.
fn several(failed: &str) -> Vec<&str> {
    let is_so = failed.starts_with("there are several projects");
    let list = failed.split_once("name one of them: ").filter(|_| is_so).map(|(_, list)| list.split(", ").collect());
    list.unwrap_or_default()
}

/// What was chosen on the page.
enum Wish {
    Open(String),
    /// Without a project of its own.
    Look(String),
    Pick,
    Show(PathBuf),
    Form(&'static str, String),
    /// A board of another program that has no project.
    Join(String),
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let c = theme::of(ui);
    let area = ui.max_rect();
    ui.painter().rect_filled(area, 0.0, c.ground);
    let is_covered = app.palette.is_some();
    if std::mem::replace(&mut app.start.was_covered, is_covered) && !is_covered {
        app.start.refresh();
    }
    let wide = 660.0_f32.min(area.width() - 40.0);
    let top = area.top() + (area.height() * 0.1).min(72.0);
    let column = Rect::from_min_max(
        egui::pos2(area.center().x - wide / 2.0, top),
        egui::pos2(area.center().x + wide / 2.0, area.bottom() - 8.0),
    );
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(column).layout(Layout::top_down(Align::Min)));
    if app.start.is_loading() {
        progress(app, &mut inner);
        return;
    }
    if app.start.question.is_some() {
        if let Some((board, decision)) = place::show(app, &mut inner) {
            let more = match decision {
                // back to where one came from
                Decision::Cancel => {
                    app.start.is_open = false;
                    return;
                }
                Decision::Look => json!({ "temporary": true }),
                Decision::Create(folder, next) => {
                    app.kept.insert("projects".into(), json!(next));
                    json!({ "project": folder })
                }
            };
            app.start.load(&app.link, &board, more, app.shown());
        }
        return;
    }
    let wish = page(app, &mut inner);
    match wish {
        None => {}
        Some(Wish::Open(path)) => app.load(&path),
        Some(Wish::Look(path)) => app.look(&path),
        Some(Wish::Pick) => {
            app.start.asked = Some(app.link.pick("KiCad project", &["kicad_pro", "kicad_sch", "kicad_pcb", "toml"]));
        }
        Some(Wish::Show(folder)) => app.link.show_in_files(&folder),
        Some(Wish::Form(command, name)) => app.palette = Some(Palette::form(command).with("name", &name)),
        Some(Wish::Join(name)) => app.start.join(&app.link, &name, app.shown()),
    }
}

/// Files can be dropped anywhere on the window.
pub fn drops(app: &mut App, ui: &Ui) {
    let (hovers, dropped) = ui.input(|input| {
        let dropped: Vec<PathBuf> = input.raw.dropped_files.iter().map(|file| file.path().to_owned()).collect();
        (!input.raw.hovered_files.is_empty(), dropped)
    });
    if hovers {
        let room = ui.content_rect().shrink(8.0);
        ui.painter().rect_stroke(room, 6.0, Stroke::new(2.0, theme::of(ui).accent), StrokeKind::Inside);
    }
    if let Some(path) = dropped.first().filter(|_| !app.start.is_loading() && !app.offer_programs(&dropped)) {
        app.load(&path.to_string_lossy());
    }
}

fn progress(app: &App, ui: &mut Ui) {
    let Some(Loading { path, since, .. }) = &app.start.loading else { return };
    ui.label(RichText::new(format!("Loading {}", short_path(path))).font(theme::strong()));
    if let Some(progress) = loader::progress() {
        ui.label(format!("Building {} of the library, {} done", crate::glance::count(progress.total, "part"), progress.done));
        let share = progress.done as f32 / progress.total.max(1) as f32;
        ui.add(egui::ProgressBar::new(share).desired_height(4.0).fill(theme::of(ui).accent));
        let now = progress.now.replace('_', " ");
        let text = dim(ui, format!("Now {now}, for {} s. This is needed once, and after an update.", since.elapsed().as_secs()));
        ui.label(text);
    } else if let Some((says, done)) = crate::link::work() {
        ui.label(says);
        if let Some(done) = done {
            ui.add(egui::ProgressBar::new(done).desired_height(4.0).fill(theme::of(ui).accent));
            let text = dim(ui, "How its traces delay, ring and couple. This is needed once for a layout.");
            ui.label(text);
            // only where it is worth a thought, and where the work can go on beside the board
            if since.elapsed().as_secs() >= 8 && !host::IN_BROWSER {
                ui.add_space(6.0);
                let about = "The board starts at once and works as on paper. Its copper is worked out meanwhile, and takes part from the next start";
                if ui.add(Button::new("Go on with ideal wires")).on_hover_text(about).clicked() {
                    crate::link::skip_work();
                }
            }
        }
    }
    ui.request_repaint_after(std::time::Duration::from_millis(250));
}

/// A path to type, and the dialog of the system.
#[cfg(not(target_arch = "wasm32"))]
fn path_field(app: &mut App, ui: &mut Ui) -> Option<Wish> {
    let c = theme::of(ui);
    let mut wish = None;
    ui.horizontal(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(&mut app.start.path)
                .hint_text("Folder or file")
                .desired_width(ui.available_width() - 156.0)
                .background_color(c.panel)
                .margin(vec2(6.0, 4.0)),
        );
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Folder or file"));
        if std::mem::take(&mut app.start.is_typing) {
            field.request_focus();
        }
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let size = vec2(68.0, theme::ROW);
        if (ui.add(Button::new("Open").min_size(size)).clicked() || entered) && !app.start.path.trim().is_empty() {
            wish = Some(Wish::Open(app.start.path.clone()));
        }
        let choose = ui.add_enabled(app.start.asked.is_none(), Button::new("Choose").min_size(size));
        if choose.on_hover_text("With the dialog of the system").clicked() {
            wish = Some(Wish::Pick);
        }
    });
    wish
}

fn page(app: &mut App, ui: &mut Ui) -> Option<Wish> {
    let c = theme::of(ui);
    let mut wish = None;
    ui.label(RichText::new("Open a KiCad project").font(theme::strong()));
    let says = if host::IN_BROWSER {
        "Drop its folder here. It stays in this browser: nothing is sent anywhere. KiCad 7 or later."
    } else {
        "Drop its folder here, or choose one of its files. KiCad 7 or later, nothing else is needed."
    };
    let text = dim(ui, says);
    ui.add(egui::Label::new(text).wrap());
    ui.add_space(6.0);
    #[cfg(target_arch = "wasm32")]
    if crate::online::ways(app, ui) {
        wish = Some(Wish::Pick);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(found) = path_field(app, ui) {
        wish = Some(found);
    }
    let several = app.start.failed.as_deref().map_or_default(several);
    if !several.is_empty() {
        ui.add_space(6.0);
        ui.label("There are several projects in this folder. Which one?");
        for file in several {
            let name = Path::new(file).file_stem().map_or_default(|name| name.to_string_lossy().into_owned());
            if link(ui, &name).on_hover_text(file).clicked() {
                wish = Some(Wish::Open(file.to_owned()));
            }
        }
    } else if let Some(failed) = &app.start.failed {
        ui.add_space(4.0);
        ui.horizontal_top(|ui| {
            let (field, _) = ui.allocate_exact_size(vec2(18.0, 21.0), Sense::hover());
            icons::draw(ui.painter(), field, Icon::Error, c.error);
            ui.add(egui::Label::new(crate::glance::sentence(failed)).wrap().selectable(true));
        });
    }
    #[cfg(target_arch = "wasm32")]
    {
        ui.add_space(18.0);
        crate::online::note(ui);
    }
    if app.start.projects.is_empty() {
        ui.add_space(18.0);
        let about = "The board is switched on here as it would be on the bench: its processors run their real firmware, you press, plug and \
                     measure on its picture, and it says what is wrong with it.";
        ui.add(egui::Label::new(about).wrap());
        // in a browser they are above
        if !host::IN_BROWSER && !app.start.examples.is_empty() {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let text = dim(ui, "Nothing at hand? Look at an example:");
                ui.label(text);
                for (name, folder) in &app.start.examples {
                    if link(ui, &crate::glance::sentence(name)).clicked() {
                        wish = Some(Wish::Look(folder.to_string_lossy().into_owned()));
                    }
                }
            });
        }
        return wish;
    }
    ui.add_space(18.0);
    ui.label(RichText::new("Projects").font(theme::strong()));
    ui.add_space(2.0);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for project in app.start.projects.clone() {
            wish = line(app, ui, &project).or(wish.take());
        }
    });
    wish
}

const ONLY_RUNNING: &str = "In another program, a terminal or an agent, which keeps nothing of it";

/// A project in the list: its picture, what it is called and where it is, and how it was the last time.
fn line(app: &mut App, ui: &mut Ui, project: &Project) -> Option<Wish> {
    let c = theme::of(ui);
    let mut wish = None;
    let (field, response) = ui.allocate_exact_size(vec2(ui.available_width(), HIGH), Sense::click());
    let says = format!("{} {}", project.name, project.folder);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &says));
    if response.hovered() {
        ui.painter().rect_filled(field, 5.0, c.hover);
    }
    let room = Rect::from_min_size(field.min + vec2(8.0, (HIGH - PICTURE.y) / 2.0), PICTURE);
    if let Some(drawing) = &project.drawing
        && ui.is_rect_visible(field)
    {
        let dark = ui.visuals().dark_mode;
        let coat = app.settings.coat(dark, None, None);
        let paper = Paper { coat, is_own: app.settings.config.is("appearance.board", "theme"), ground: c.ground };
        app.start.thumbs.show(ui, &app.link, drawing, paper, room);
    }
    let text = Rect::from_min_max(egui::pos2(room.right() + 14.0, field.top() + 11.0), field.max - vec2(12.0, 8.0));
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(text).layout(Layout::top_down(Align::Min)));
    inner.spacing_mut().item_spacing.y = 3.0;
    let ink = if project.trouble.is_some() { c.dim } else { c.ink };
    inner.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (says, colour) = match (&project.running, project.errors) {
                (Some(_), _) => ("Running".to_owned(), c.accent),
                (None, Some(0)) => ("No errors".to_owned(), c.dim),
                (None, Some(errors)) => (crate::glance::count(errors as usize, "error"), c.error),
                (None, None) => (String::new(), c.dim),
            };
            ui.label(RichText::new(says).color(colour));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                cut_label(ui, RichText::new(&project.name).color(ink).font(theme::strong()));
            });
        });
    });
    inner.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let used = dim(ui, &project.used).font(theme::small());
            ui.label(used);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let about = || if project.is_only_running() { ONLY_RUNNING.to_owned() } else { short_path(&project.folder) };
                let text = project.trouble.clone().unwrap_or_else(about);
                let text = RichText::new(text).color(if project.trouble.is_some() { c.warning } else { c.dim });
                cut_label(ui, text);
            });
        });
    });
    icons::focus_ring(ui, &response);
    if project.is_only_running() {
        return response.clicked().then(|| Wish::Join(project.name.clone()));
    }
    response.context_menu(|ui| {
        ui.set_min_width(230.0);
        let mut entry = |ui: &mut Ui, says: &str, does: Wish| {
            if ui.add_sized(vec2(ui.available_width(), theme::ROW), Button::new(says).right_text("")).clicked() {
                wish = Some(does);
            }
        };
        let form = |command| Wish::Form(command, project.name.clone());
        if project.trouble.is_none() {
            entry(ui, "Open", Wish::Open(project.folder.clone()));
            entry(ui, crate::keys::SHOW, Wish::Show(PathBuf::from(&project.folder)));
            if !project.from.is_empty() {
                entry(ui, "Show its KiCad files", Wish::Show(PathBuf::from(&project.from)));
            }
            ui.separator();
            entry(ui, "Rename", form("project rename"));
            entry(ui, "Move", form("project move"));
            entry(ui, "Copy", form("project copy"));
            ui.separator();
            entry(ui, "Put into the trash", form("project delete"));
        }
        entry(ui, "Take off this list", form("project forget"));
    });
    if response.clicked() && project.trouble.is_none() {
        wish = Some(Wish::Open(project.folder.clone()));
    }
    wish
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_with_several_projects_is_a_question_and_no_error() {
        let says = "there are several projects in /a; name one of them: /a/one.kicad_pro, /a/two.kicad_pro";
        assert_eq!(several(says), ["/a/one.kicad_pro", "/a/two.kicad_pro"]);
        assert_eq!(several("there is no board.toml and no KiCad project in /a, /b"), [""; 0]);
    }
}

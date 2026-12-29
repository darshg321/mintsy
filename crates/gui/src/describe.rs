//! Describing a part that the library lacks: first what behaves like it, then the text of its entry, with what is wrong and what is missing beside it. It is kept
//! while one types, in the user's own library; the board uses it from its next start.
use crate::app::App;
use crate::clock::Instant;
use crate::glance::quoted;
use crate::link::{Asked, Link};
use crate::palette::Palette;
use crate::theme;
use crate::widgets::{dim, link, mono, row, rule};
use eframe::egui;
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{Align, Button, CentralPanel, Color32, Frame, Label, Layout, Margin, Panel, RichText, ScrollArea, TextEdit, Ui, vec2};
use serde_json::{Value, json};
use std::time::Duration;

/// After the last key, before the text is written and judged.
const PAUSE: Duration = Duration::from_millis(500);
const BESIDE: f32 = 380.0;
/// Models that are shown before somebody asks for more.
const FIRST: usize = 8;
/// Open places that are named one by one.
const MOST_OPEN: usize = 24;

pub struct Describe {
    /// Its reference on the board, unless an entry is only opened.
    pub part: Option<String>,
    board: String,
    pub title: String,
    step: Step,
    failed: Option<String>,
}

enum Step {
    /// What behaves like it.
    Models {
        asked: Option<Asked>,
        models: Vec<Model>,
        search: String,
        shows_all: bool,
    },
    /// The entry is being made.
    Making(Asked),
    Entry(Box<Draft>),
}

struct Model {
    name: String,
    about: String,
    pins: String,
    known: u64,
    of: u64,
    fits: bool,
}

struct Draft {
    entry: String,
    /// The library that it is in, if that is not the user's own.
    into: Option<String>,
    text: String,
    /// As it was last given away.
    sent: String,
    changed: Option<Instant>,
    asked: Option<Asked>,
    /// The document is being fetched, or taken from a file.
    fetches: Option<Asked>,
    picks: Option<Asked>,
    reads: Value,
    goes_to: Option<usize>,
    guide: Option<Asked>,
    explains: Option<String>,
}

fn words(value: &Value) -> String {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
}
fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

impl Draft {
    fn new(link: &Link, entry: String, into: Option<String>) -> Self {
        let mut given = json!({ "entry": entry });
        if let Some(into) = &into {
            given["into"] = json!(into);
        }
        let asked = Some(link.ask("parts edit", given));
        Self {
            entry,
            into,
            text: String::new(),
            sent: String::new(),
            changed: None,
            asked,
            fetches: None,
            picks: None,
            reads: Value::Null,
            goes_to: None,
            guide: None,
            explains: None,
        }
    }
    fn ask(&mut self, link: &Link, writes: bool) {
        let mut given = json!({ "entry": self.entry });
        if let Some(into) = &self.into {
            given["into"] = json!(into);
        }
        if writes {
            given["text"] = json!(self.text);
            self.sent.clone_from(&self.text);
        }
        self.changed = None;
        self.asked = Some(link.ask("parts edit", given));
    }
    /// Writes what was typed, reads what came of it. Returns what failed.
    fn catch_up(&mut self, link: &Link, ctx: &egui::Context) -> Option<String> {
        let mut failed = None;
        if let Some(answer) = self.asked.as_ref().and_then(Asked::take) {
            self.asked = None;
            match answer {
                Ok(reads) => {
                    // nobody has typed since: what is in the file may be more, like the sum of a document
                    if self.text == self.sent {
                        self.text = text(&reads["text"]);
                        self.sent.clone_from(&self.text);
                    }
                    self.reads = reads;
                }
                Err(why) => failed = Some(why),
            }
        }
        if let Some(answer) = self.fetches.as_ref().and_then(Asked::take) {
            self.fetches = None;
            failed =
                failed.or_else(|| answer.as_ref().err().cloned()).or_else(|| answer.ok().and_then(|answer| not_fetched(&answer)));
            if self.changed.is_none() {
                self.ask(link, false);
            }
        }
        if let Some(answer) = self.picks.as_ref().and_then(Asked::take) {
            self.picks = None;
            if let Ok(Value::String(file)) = answer {
                self.fetches = Some(link.ask("parts fetch", json!({ "what": [self.entry], "file": file })));
            }
        }
        if let Some(answer) = self.guide.as_ref().and_then(Asked::take) {
            self.guide = None;
            self.explains = answer.ok().map(|answer| text(&answer["guide"]));
        }
        if let Some(changed) = self.changed.filter(|_| self.asked.is_none()) {
            let left = PAUSE.saturating_sub(changed.elapsed());
            if left.is_zero() { self.ask(link, true) } else { ctx.request_repaint_after(left) }
        }
        failed
    }
    /// What was typed last goes out at once.
    fn finish(&mut self, link: &Link) {
        if self.text != self.sent && !self.sent.is_empty() {
            self.ask(link, true);
        }
    }
}

/// Why a document did not come, in the answer of `parts fetch`.
fn not_fetched(answer: &Value) -> Option<String> {
    let one = |entry: &Value| entry["trouble"].as_str().or_else(|| entry["error"].as_str()).map(str::to_owned);
    answer["failed"].as_array().into_iter().flatten().chain([answer]).find_map(one)
}

impl App {
    /// Opens the editor for a part of the board. `Describe it` leads here.
    pub fn describe(&mut self, part: &str) {
        if self.describe.as_ref().is_some_and(|open| open.part.as_deref() == Some(part) && open.failed.is_none()) {
            self.writes = true;
            return;
        }
        self.close_entry();
        self.writes = true;
        let board = self.start.from.clone();
        let value = self.board.as_ref().and_then(|board| {
            let lack = board.missing.iter().find(|lack| lack.parts.iter().any(|own| own == part));
            lack.map(|lack| lack.value.clone()).filter(|value| !value.is_empty())
        });
        let asked = self.link.ask("parts models", json!({ "part": part, "board": board }));
        self.describe = Some(Describe {
            part: Some(part.to_owned()),
            board,
            title: value.unwrap_or_else(|| part.to_owned()),
            step: Step::Models { asked: Some(asked), models: Vec::new(), search: String::new(), shows_all: false },
            failed: None,
        });
    }
    /// Opens an entry that is there. `library`: where it is.
    pub fn edit_entry(&mut self, entry: &str, library: Option<&str>, part: Option<&str>) {
        if self.describe.as_ref().is_some_and(|open| matches!(&open.step, Step::Entry(text) if text.entry == entry)) {
            self.writes = true;
            return;
        }
        self.close_entry();
        self.writes = true;
        let text = Draft::new(&self.link, entry.to_owned(), library.map(str::to_owned));
        self.describe = Some(Describe {
            part: part.map(str::to_owned),
            board: self.start.from.clone(),
            title: entry.to_owned(),
            step: Step::Entry(Box::new(text)),
            failed: None,
        });
    }
    pub fn close_entry(&mut self) {
        if let Some(Describe { step: Step::Entry(text), .. }) = &mut self.describe {
            text.finish(&self.link);
        }
        (self.describe, self.writes) = (None, false);
    }
}

/// Answers that have come, whether or not anybody looks.
pub fn catch_up(app: &mut App) {
    let Some(open) = &mut app.describe else { return };
    match &mut open.step {
        Step::Models { asked, models, .. } => {
            let Some(answer) = asked.as_ref().and_then(Asked::take) else { return };
            *asked = None;
            match answer {
                Ok(answer) if answer["entry_there_already"].is_string() => {
                    let entry = text(&answer["entry_there_already"]);
                    open.title.clone_from(&entry);
                    open.step = Step::Entry(Box::new(Draft::new(&app.link, entry, None)));
                }
                Ok(answer) => *models = answer["models"].as_array().into_iter().flatten().map(Model::read).collect(),
                Err(why) => open.failed = Some(why),
            }
        }
        Step::Making(asked) => {
            let Some(answer) = asked.take() else { return };
            match answer {
                Ok(answer) => {
                    let entry = text(&answer["entry"]);
                    open.title.clone_from(&entry);
                    open.step = Step::Entry(Box::new(Draft::new(&app.link, entry, None)));
                }
                Err(why) => open.failed = Some(why),
            }
        }
        Step::Entry(text) => open.failed = text.catch_up(&app.link, &app.ctx).or(open.failed.take()),
    }
}

impl Model {
    fn read(model: &Value) -> Self {
        Self {
            name: text(&model["model"]),
            about: text(&model["about"]),
            pins: words(&model["pins"]),
            known: model["knows_pins"].as_u64().unwrap_or(0),
            of: model["of"].as_u64().unwrap_or(0),
            fits: model["fits"] == true,
        }
    }
}

/// In place of the board, as a file is beside others in an editor.
pub fn show(app: &mut App, ui: &mut Ui) {
    let Some(mut open) = app.describe.take() else { return };
    let c = theme::of(ui);
    let mut stays = true;
    CentralPanel::default().frame(Frame::NONE.fill(c.ground)).show(ui, |ui| {
        if let Some(failed) = &open.failed {
            Frame::NONE.inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
                ui.add(Label::new(RichText::new(crate::glance::sentence(failed)).color(c.warning)).wrap());
            });
        }
        match &mut open.step {
            Step::Making(_) => {
                Frame::NONE.inner_margin(Margin::same(14)).show(ui, |ui| ui.label("Making the entry"));
            }
            Step::Models { .. } => stays = models(app, ui, &mut open),
            Step::Entry(_) => stays = entry(app, ui, &mut open),
        }
    });
    if app.describe.is_none() {
        app.describe = Some(open);
    }
    if !stays {
        app.writes = false;
    }
}

/// Returns whether the page stays.
fn models(app: &mut App, ui: &mut Ui, open: &mut Describe) -> bool {
    let Describe { part, board, title, step, .. } = open;
    let (Step::Models { asked, models, search, shows_all }, Some(part)) = (&mut *step, part) else { return true };
    let mut chosen = None;
    let mut stays = true;
    let wide = 660.0_f32.min(ui.available_width() - 40.0);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.add_space(28.0);
        ui.horizontal(|ui| {
            ui.add_space((ui.available_width() - wide).max(0.0) / 2.0);
            ui.vertical(|ui| {
                ui.set_width(wide);
                ui.label(RichText::new(format!("What does {title} do?")).font(theme::strong()));
                let says = format!("The library does not have {part} yet. Choose what behaves like it; its figures come next, from its datasheet.");
                let says = dim(ui, says);
                ui.add(Label::new(says).wrap());
                ui.add_space(8.0);
                let field = ui.add(TextEdit::singleline(search).hint_text("Search").desired_width(f32::INFINITY).margin(vec2(6.0, 4.0)));
                field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Search what it does"));
                ui.add_space(4.0);
                if asked.is_some() {
                    let text = dim(ui, "Looking at its pins");
                    ui.label(text);
                }
                let wanted = search.trim().to_lowercase();
                let is_meant = |model: &&Model| [&model.name, &model.about, &model.pins].iter().any(|text| text.to_lowercase().contains(&wanted));
                let found: Vec<&Model> = models.iter().filter(is_meant).collect();
                let first = if *shows_all || !wanted.is_empty() { found.len() } else { FIRST.min(found.len()) };
                ui.spacing_mut().item_spacing.y = 1.0;
                for model in &found[..first] {
                    let says = format!("{}: {}", model.name, model.about);
                    let line = row(ui, &says, false, |ui| {
                        ui.label(&model.about);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let text = if model.fits { format!("knows {} of {} pins", model.known, model.of) } else { "needs other pins".into() };
                            let text = dim(ui, text);
                            ui.label(text);
                        });
                    });
                    if line.on_hover_text(format!("{}: {}", model.name, model.pins)).clicked() {
                        chosen = Some(model.name.clone());
                    }
                }
                ui.add_space(8.0);
                if first < found.len() && link(ui, &format!("{} more", found.len() - first)).clicked() {
                    *shows_all = true;
                }
                rule(ui);
                if host::IN_BROWSER {
                    let text = dim(ui, "Nothing here is like it? A model of its own is written in Rust, and that needs the installed program.");
                    ui.add(Label::new(text).wrap());
                } else {
                    ui.horizontal(|ui| {
                        let text = dim(ui, "Nothing here is like it?");
                        ui.label(text);
                        if link(ui, "Write a model in Rust").on_hover_text("With a name of its own at `model`: a crate with a working example and its test").clicked() {
                            app.palette = Some(Palette::form("parts new").with("part", part).with("board", board));
                            stays = false;
                        }
                    });
                }
            });
        });
    });
    if let Some(model) = chosen {
        open.step = Step::Making(app.link.ask("parts new", json!({ "part": part, "board": board, "model": model })));
    }
    stays
}

/// A line of what `parts edit` finds.
struct Wrong {
    line: usize,
    field: String,
    says: String,
    /// Nothing is wrong there, it is only still a question mark.
    is_open: bool,
}
impl Wrong {
    fn read(wrong: &Value) -> Self {
        let (field, message) = (text(&wrong["field"]), text(&wrong["message"]));
        let says = quoted(&if field.is_empty() { message.clone() } else { format!("{field}: {message}") });
        // "package[0].pads.3" and "rules.volts": what stands before it is seen in the text
        let field = match field.rsplit_once(".pads.") {
            Some((_, pad)) => format!("pad {pad}"),
            None => field.trim_start_matches("rules.").replace("[0]", "").replace('.', " "),
        };
        Self { line: wrong["line"].as_u64().unwrap_or(0) as usize, field, says, is_open: message == "is still to be filled in" }
    }
}

/// Returns whether the page stays.
fn entry(app: &mut App, ui: &mut Ui, open: &mut Describe) -> bool {
    let Describe { part, step, .. } = open;
    let Step::Entry(own) = step else { return true };
    let c = theme::of(ui);
    let mut stays = true;
    let mut wrong: Vec<Wrong> = own.reads["wrong"].as_array().into_iter().flatten().map(Wrong::read).collect();
    // mistakes before what is only open
    wrong.sort_by_key(|wrong| (wrong.is_open, wrong.line));
    let is_known = own.reads.is_object();
    let beside = BESIDE.min(0.45 * ui.available_width());
    let frame = Frame::NONE.fill(c.panel).inner_margin(Margin { left: 12, right: 12, top: 8, bottom: 8 });
    Panel::right("entry").resizable(true).default_size(beside).size_range(240.0..=640.0).frame(frame).show(ui, |ui| {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if own.explains.is_some() || own.guide.is_some() {
                if link(ui, "Back to what is wrong and missing").clicked() {
                    (own.explains, own.guide) = (None, None);
                }
                ui.add_space(6.0);
                ui.add(Label::new(mono(own.explains.as_deref().unwrap_or("One moment"))).wrap());
                return;
            }
            let is_good = own.reads["good"] == true;
            let missing: Vec<String> = own.reads["missing"].as_array().into_iter().flatten().map(text).collect();
            let says = match () {
                () if !is_known => "Reading it".to_owned(),
                () if !is_good => {
                    crate::glance::count(wrong.len(), "thing")
                        + if wrong.iter().all(|wrong| wrong.is_open) { " to fill in" } else { " to fill in or repair" }
                }
                () if missing.is_empty() => "It works, and everything has its place in the datasheet.".to_owned(),
                () => "It works.".to_owned(),
            };
            ui.label(RichText::new(says).font(theme::strong()));
            ui.add_space(2.0);
            let does = match part {
                Some(part) => format!("Use it for {part}"),
                None => "Use it on the board".to_owned(),
            };
            // not while what was typed last is still on its way
            let is_ready = is_good && own.text == own.sent && own.asked.is_none();
            let button = ui.add_enabled(is_ready && app.board.is_some(), Button::new(does));
            let button = button.on_hover_text("Switches the board on again, with this entry");
            if button.on_disabled_hover_text("It has to work first: see below").clicked() {
                app.tell("reset", json!({}));
                stays = false;
            }
            if let Some(note) = own.reads["note"].as_str() {
                let note = dim(ui, crate::glance::sentence(note));
                ui.add(Label::new(note).wrap());
            }
            rule(ui);
            // an entry that cannot be read has neither
            if own.reads["datasheets"].is_array() {
                sheets(app, ui, own);
                rule(ui);
            }
            let model = &own.reads["model"];
            if let Some(name) = model["name"].as_str() {
                ui.label(RichText::new(format!("Model {name}")).font(theme::strong()));
                for (what, list) in [("Pins", words(&model["pins"])), ("Figures it needs", words(&model["figures_it_needs"]))] {
                    if !list.is_empty() {
                        let what = dim(ui, what);
                        ui.label(what);
                        ui.add(Label::new(mono(list)).wrap());
                    }
                }
                rule(ui);
            }
            let open = wrong.iter().filter(|wrong| wrong.is_open).count();
            for wrong in wrong.iter().filter(|wrong| !wrong.is_open) {
                ui.horizontal_top(|ui| {
                    if wrong.line > 0 && link(ui, &format!("Line {}", wrong.line)).clicked() {
                        own.goes_to = Some(wrong.line);
                    }
                    ui.add(Label::new(&wrong.says).wrap());
                });
            }
            if open > 0 {
                let text = dim(ui, format!("Still to fill in, {open}:"));
                ui.label(text);
                ui.horizontal_wrapped(|ui| {
                    for wrong in wrong.iter().filter(|wrong| wrong.is_open).take(MOST_OPEN) {
                        if link(ui, &wrong.field).on_hover_text(format!("Line {}", wrong.line)).clicked() {
                            own.goes_to = Some(wrong.line);
                        }
                    }
                    if open > MOST_OPEN {
                        let text = dim(ui, format!("and {} more", open - MOST_OPEN));
                        ui.label(text);
                    }
                });
            }
            if is_good && !missing.is_empty() {
                rule(ui);
                let text = dim(ui, "Others can rely on it once it has:");
                ui.label(text);
                for says in missing {
                    ui.add(Label::new(quoted(&says)).wrap());
                }
            }
            rule(ui);
            if link(ui, "What can stand in an entry").clicked() {
                own.guide = Some(app.link.ask("parts guide", json!({ "about": "entry" })));
            }
            ui.add_space(4.0);
            let file = own.reads["file"].as_str().map_or_default(crate::title::short_path);
            let place = if host::IN_BROWSER {
                "It is kept while you type, and goes along when you download the project.".to_owned()
            } else {
                format!("It is kept while you type: {file}")
            };
            let place = dim(ui, place);
            ui.add(Label::new(place).wrap());
        });
    });
    if is_known {
        editor(ui, own, &wrong);
    }
    stays
}

/// The documents that the entry names.
fn sheets(app: &App, ui: &mut Ui, own: &mut Draft) {
    ui.label(RichText::new("Datasheet").font(theme::strong()));
    let list = own.reads["datasheets"].as_array().cloned().unwrap_or_default();
    let mut is_missing = false;
    for sheet in &list {
        let (title, url) = (text(&sheet["title"]), text(&sheet["url"]));
        let is_title = !title.is_empty() && title != "?";
        if url.starts_with("http") {
            let name = if is_title { title.as_str() } else { "Open its link" };
            let about = sheet["gone"].as_str().map_or_else(|| url.clone(), crate::glance::sentence);
            if link(ui, name).on_hover_text(about).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(&url));
            }
        } else {
            let text = dim(ui, "Its link goes to url in the text.");
            ui.label(text);
        }
        is_missing |= sheet["file"].is_null();
    }
    if list.is_empty() {
        let text = dim(ui, "None is named yet: [[datasheet]] with title and url");
        ui.add(Label::new(text).wrap());
    } else if host::IN_BROWSER {
        let text = dim(ui, "The installed program can fetch it and compare page and quote.");
        ui.add(Label::new(text).wrap());
    } else if own.fetches.is_some() {
        let text = dim(ui, "Reading the document");
        ui.label(text);
    } else if is_missing {
        ui.horizontal(|ui| {
            let about = "From its link. Then pages and quotes are compared with it";
            if ui.add(Button::new("Get it")).on_hover_text(about).clicked() {
                own.finish(&app.link);
                own.fetches = Some(app.link.ask("parts fetch", json!({ "what": [own.entry] })));
            }
            if ui.add(Button::new("Choose a PDF")).on_hover_text("One that you have saved already").clicked() {
                own.picks = Some(app.link.pick("Datasheet", &["pdf"]));
            }
        });
    } else {
        let text = dim(ui, "It is here, and pages and quotes are compared with it.");
        ui.add(Label::new(text).wrap());
    }
}

fn editor(ui: &mut Ui, own: &mut Draft, wrong: &[Wrong]) {
    const NUMBERS: f32 = 44.0;
    let c = theme::of(ui);
    let inks = [c.ink, c.dim, c.accent, c.warning];
    ScrollArea::both().auto_shrink(false).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.add_space(NUMBERS);
            let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, _: f32| {
                let job = coloured(buffer.as_str(), inks);
                ui.fonts_mut(|fonts| fonts.layout_job(job))
            };
            let field = TextEdit::multiline(&mut own.text)
                .id_salt(("entry", &own.entry))
                .font(theme::mono())
                .code_editor()
                .frame(Frame::NONE)
                .margin(Margin::symmetric(4, 10))
                .desired_width(f32::INFINITY)
                .layouter(&mut layouter);
            let mut output = field.show(ui);
            let response = &output.response.response;
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, "Text of the entry"));
            if response.changed() {
                own.changed = Some(Instant::now());
            }
            let mut line = 1;
            let mut begins = true;
            for placed in &output.galley.rows {
                let at = output.galley_pos.y + placed.pos.y;
                if begins {
                    let is_wrong = wrong.iter().any(|wrong| wrong.line == line);
                    let place = egui::pos2(output.galley_pos.x - 14.0, at);
                    let colour = if is_wrong { c.warning } else { c.dim };
                    ui.painter().text(place, egui::Align2::RIGHT_TOP, line.to_string(), theme::mono(), colour);
                    line += 1;
                }
                begins = placed.ends_with_newline;
            }
            if let Some(wanted) = own.goes_to.take() {
                let start: usize = own.text.split_inclusive('\n').take(wanted - 1).map(|line| line.chars().count()).sum();
                // to the first thing that is open there
                let open =
                    own.text.lines().nth(wanted - 1).and_then(|line| Some(line[..line.find("\"?\"")?].chars().count() + 1));
                let first = CCursor::new(start + open.unwrap_or(0));
                let last = CCursor::new(first.index + usize::from(open.is_some()));
                output.state.cursor.set_char_range(Some(CCursorRange::two(first, last)));
                output.state.store(ui.ctx(), output.response.response.id);
                ui.memory_mut(|memory| memory.request_focus(output.response.response.id));
                let place = output.galley.pos_from_cursor(first).translate(output.galley_pos.to_vec2());
                ui.scroll_to_rect(place.expand2(vec2(60.0, 80.0)), None);
            }
        });
    });
}

/// Comments quiet, titles of tables bright, and what is still open in the colour of a problem. `inks`: text, comment, title, open.
fn coloured(text: &str, inks: [Color32; 4]) -> LayoutJob {
    let [ink, comment, title, open] = inks;
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let mut add = |piece: &str, colour| job.append(piece, 0.0, TextFormat::simple(theme::mono(), colour));
    for line in text.split_inclusive('\n') {
        let mut quote = None;
        let end = line.char_indices().find(|(_, letter)| {
            match quote {
                Some(own) if own == *letter => quote = None,
                None if ['"', '\''].contains(letter) => quote = Some(*letter),
                _ => {}
            }
            quote.is_none() && *letter == '#'
        });
        let (says, note) = line.split_at(end.map_or(line.len(), |(at, _)| at));
        if says.trim_start().starts_with('[') {
            add(says, title);
        } else {
            for (index, piece) in says.split("\"?\"").enumerate() {
                if index > 0 {
                    add("\"?\"", open);
                }
                add(piece, ink);
            }
        }
        add(note, comment);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_open_stands_out() {
        let inks = [Color32::WHITE, Color32::GRAY, Color32::BLUE, Color32::RED];
        let text = "[rules]\nvolts = { value = \"?\", quote = \"a # b\" } # from \"?\"\n";
        let job = coloured(text, inks);
        assert_eq!(job.text, text);
        let of = |colour| -> Vec<&str> {
            job.sections
                .iter()
                .filter(|part| part.format.color == colour && !part.byte_range.is_empty())
                .map(|part| &text[part.byte_range.start.0..part.byte_range.end.0])
                .collect()
        };
        assert_eq!((of(Color32::BLUE), of(Color32::RED)), (vec!["[rules]\n"], vec!["\"?\""]));
        assert_eq!(of(Color32::GRAY), ["# from \"?\"\n"]);
    }
}

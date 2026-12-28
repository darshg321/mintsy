//! Without a board: the last ones, and a way to another one.
use crate::app::App;
use crate::clock::Instant;
use crate::icons::{self, Icon};
use crate::link::{Asked, Link};
use crate::shelf::{Shelf, expand};
use crate::theme;
use crate::title::short_path;
use crate::widgets::{cut_label, dim, row};
use eframe::egui;
use egui::{Align, Button, Layout, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, vec2};
use serde_json::json;

#[derive(Debug, Default)]
pub struct Start {
    /// Shown although there is a board.
    pub is_open: bool,
    /// Name and path, newest first.
    pub recent: Vec<(String, String)>,
    path: String,
    loading: Option<(Asked, String, Instant)>,
    failed: Option<String>,
    /// The file dialog of the system is open.
    asked: Option<Asked>,
}

impl Start {
    pub fn new(shelf: &Shelf) -> Self {
        Self { recent: shelf.recent(), ..Self::default() }
    }
    pub fn load(&mut self, link: &Link, path: &str) {
        self.failed = None;
        let path = expand(path.trim()).to_string_lossy().into_owned();
        self.loading = Some((link.ask("load", json!({ "board": path, "temporary": true })), path, Instant::now()));
    }
    pub const fn is_loading(&self) -> bool {
        self.loading.is_some()
    }
}

/// Sees what has come of loading a board or choosing a file, whether or not anybody looks at this page.
pub fn catch_up(app: &mut App) {
    let done = app.start.loading.as_ref().and_then(|(asked, path, _)| Some((asked.take()?, path.clone())));
    if let Some((answer, path)) = done {
        app.start.loading = None;
        match answer {
            Ok(board) => {
                // the window shows one board, and what nobody sees should not go on running
                if let Some(old) = app.board.as_ref().map(|board| board.name.clone()).filter(|old| board["name"] != old.as_str())
                {
                    app.tell("stop", json!({ "name": old }));
                }
                app.shelf.remember(board["name"].as_str().unwrap_or_default(), &path);
                app.start.recent = app.shelf.recent();
                app.start.is_open = false;
            }
            Err(error) => {
                app.start.failed = Some(error);
                app.start.is_open = true;
            }
        }
    }
    if let Some(answer) = app.start.asked.as_ref().and_then(Asked::take) {
        app.start.asked = None;
        match answer {
            Ok(path) => path.as_str().into_iter().for_each(|path| app.load(path)),
            Err(error) => app.start.failed = Some(error),
        }
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let c = theme::of(ui);
    let area = ui.max_rect();
    ui.painter().rect_filled(area, 0.0, c.ground);
    let wide = 600.0_f32.min(area.width() - 40.0);
    let column = egui::Rect::from_min_size(
        egui::pos2(area.center().x - wide / 2.0, area.top() + (area.height() * 0.18).min(150.0)),
        vec2(wide, area.height()),
    );
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(column).layout(Layout::top_down(Align::Min)));
    let ui = &mut ui;
    let mut wanted = None;
    if let Some((_, path, since)) = &app.start.loading {
        ui.label(RichText::new(format!("Loading {}", short_path(path))).font(theme::strong()));
        if let Some(progress) = loader::progress() {
            ui.label(format!("Building {} of the library, {} done", crate::glance::count(progress.total, "part"), progress.done));
            let share = progress.done as f32 / progress.total.max(1) as f32;
            ui.add(egui::ProgressBar::new(share).desired_height(4.0).fill(c.accent));
            let text = dim(
                ui,
                format!(
                    "Now {}, for {} s. This is needed once, and after an update.",
                    progress.now.replace('_', " "),
                    since.elapsed().as_secs()
                ),
            );
            ui.label(text);
        }
        ui.request_repaint_after(std::time::Duration::from_millis(250));
        return;
    }
    ui.label(RichText::new("Load a board").font(theme::strong()));
    let text = dim(ui, "Drop the folder of a KiCad project here, or choose it. KiCad 7 or later, nothing else is needed.");
    ui.add(egui::Label::new(text).wrap());
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let field = ui.add(
            TextEdit::singleline(&mut app.start.path)
                .hint_text("Folder or file")
                .desired_width(ui.available_width() - 130.0)
                .margin(vec2(6.0, 4.0)),
        );
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Folder or file"));
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if (ui.add(Button::new("Load")).clicked() || entered) && !app.start.path.trim().is_empty() {
            wanted = Some(app.start.path.clone());
        }
        if ui.add(Button::new("Choose")).on_hover_text("With the file dialog of the system").clicked() {
            app.start.asked = Some(app.link.pick("KiCad project", &["kicad_pro", "kicad_sch", "kicad_pcb", "toml"]));
        }
    });
    if let Some(failed) = &app.start.failed {
        ui.add_space(4.0);
        ui.horizontal_top(|ui| {
            let (field, _) = ui.allocate_exact_size(vec2(18.0, 21.0), Sense::hover());
            icons::draw(ui.painter(), field, Icon::Error, c.error);
            ui.add(egui::Label::new(failed).wrap().selectable(true));
        });
    }
    if !app.start.recent.is_empty() {
        ui.add_space(14.0);
        ui.label(RichText::new("Last boards").font(theme::strong()));
        ui.spacing_mut().item_spacing.y = 0.0;
        for (name, path) in &app.start.recent {
            let response = row(ui, &format!("{name} {path}"), false, |ui| {
                ui.label(name);
                let path = dim(ui, short_path(path));
                cut_label(ui, path);
            });
            if response.clicked() {
                wanted = Some(path.clone());
            }
        }
    }
    let (hovers, dropped) = ui
        .input(|input| (!input.raw.hovered_files.is_empty(), input.raw.dropped_files.first().map(|file| file.path().to_owned())));
    if hovers {
        ui.painter().rect_stroke(area.shrink(8.0), 6.0, Stroke::new(2.0, c.accent), StrokeKind::Inside);
    }
    if let Some(path) = wanted.or_else(|| dropped.map(|path| path.to_string_lossy().into_owned())) {
        app.load(&path);
    }
}

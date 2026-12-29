//! What is different when the app runs in a browser: files come from the visitor and go back to him, there are no folders of
//! his computer to choose, and some boards come with the page.
use crate::app::App;
use crate::theme;
use crate::widgets::dim;
use eframe::egui;
use egui::{Button, RichText, Ui, vec2};
use std::path::{Path, PathBuf};

/// Opens what was dropped on the page.
pub fn catch_up(app: &mut App) {
    if let Some(note) = app.link.note() {
        app.say(note);
    }
    if app.start.is_loading() {
        return; // it is taken when the board that is being loaded is there
    }
    match app.link.brought() {
        Some(Ok(path)) if !app.offer_programs(std::slice::from_ref(&path)) => app.load(&path.to_string_lossy()),
        Some(Err(error)) => app.start.fail(error),
        _ => {}
    }
}

/// One line under an example that is new to somebody, until he touches anything.
pub fn hint(app: &mut App, ui: &Ui) {
    let Some(hint) = app.link.hint().filter(|_| app.board.is_some() && !app.start.is_open) else { return };
    let touches = |event: &egui::Event| {
        matches!(event, egui::Event::PointerButton { .. } | egui::Event::Key { .. } | egui::Event::Touch { .. })
    };
    if ui.input(|input| input.events.iter().any(touches)) {
        app.link.forget_hint();
        return;
    }
    // with room for the line that says what the board needs
    let below = vec2(0.0, theme::TITLE_HEIGHT + 46.0);
    let area = egui::Area::new(egui::Id::unique("hint")).anchor(egui::Align2::CENTER_TOP, below).interactable(false);
    area.show(ui.ctx(), |ui| {
        let c = theme::of(ui);
        egui::Frame::new()
            .fill(c.panel)
            .corner_radius(5.0)
            .inner_margin(egui::Margin::symmetric(12, 6))
            .show(ui, |ui| ui.label(hint));
    });
}

/// The folder for the project of a board: nobody has to choose one here.
pub fn place(board: &str) -> PathBuf {
    let board = Path::new(board);
    // where nothing is kept, projects are not kept either
    let home = if board.starts_with("/tmp") { "/tmp/projects" } else { "/home/projects" };
    let name = board.file_stem().map_or_else(|| "Board".to_owned(), |name| name.to_string_lossy().into_owned());
    let numbered = |number: u32| Path::new(home).join(if number == 1 { name.clone() } else { format!("{name} {number}") });
    (1..1000).map(numbered).find(|folder| !host::fs::exists(folder)).unwrap_or_else(|| numbered(1000))
}

/// Ways to open a board, instead of a path. True when the visitor wants to choose a folder.
pub fn ways(app: &mut App, ui: &mut Ui) -> bool {
    let mut picks = false;
    ui.horizontal(|ui| {
        let size = vec2(110.0, theme::ROW);
        let is_free = !app.start.is_choosing();
        picks = ui.add_enabled(is_free, Button::new("Choose a folder").min_size(size)).clicked();
        if ui.add_enabled(is_free, Button::new("Choose files").min_size(size)).on_hover_text("Or one zip file").clicked() {
            app.start.choose(app.link.pick("files", &[]));
        }
    });
    let examples = app.link.examples();
    if examples.is_empty() {
        return picks;
    }
    ui.add_space(18.0);
    ui.label(RichText::new("Examples").font(theme::strong()));
    ui.add_space(2.0);
    for example in examples {
        ui.horizontal(|ui| {
            if ui.add(Button::new(&example.title).min_size(vec2(110.0, theme::ROW))).clicked() {
                app.link.open_example(&example.name);
            }
            let about = dim(ui, &example.about);
            ui.add(egui::Label::new(about).truncate());
        });
    }
    picks
}

/// Under the list of projects.
pub fn note(ui: &mut Ui) {
    let text = dim(
        ui,
        "Projects are kept by this browser on this computer, until its data for this page are deleted. Download the ones that matter: \
         the installed boardsim opens them. Only that one offers a board's USB to other programs, runs your tools and works for AI agents.",
    );
    ui.add(egui::Label::new(text).wrap());
}

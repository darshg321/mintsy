//! "Where should this project live?": a board that is opened for the first time gets a folder that the user chooses. Nothing is
//! written before that, and no place is made up.
use crate::app::App;
use crate::icons::{self, Icon};
use crate::link::{Asked, Link};
use crate::shelf::expand;
use crate::theme;
use crate::title::short_path;
use crate::widgets::dim;
use eframe::egui;
use egui::{Button, RichText, Sense, TextEdit, Ui, vec2};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Question {
    /// The `KiCad` project.
    board: String,
    /// As it was typed or chosen.
    folder: String,
    dialog: Option<Asked>,
    asked: Option<Asked>,
    /// What the answer is for.
    asked_for: String,
    answer: Option<Result<Plan, String>>,
    is_new: bool,
}
/// What will be made.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Plan {
    folder: String,
    /// It is there already otherwise.
    is_new: bool,
}

/// What somebody has decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// In this folder. The second one is where the next dialog begins.
    Create(String, PathBuf),
    Look,
    Cancel,
}

impl Question {
    pub fn about(board: &str) -> Self {
        Self { board: board.to_owned(), is_new: true, ..Self::default() }
    }
    fn catch_up(&mut self, link: &Link) {
        if let Some(answer) = self.dialog.as_ref().and_then(Asked::take) {
            self.dialog = None;
            match answer {
                Ok(Value::String(folder)) => self.folder = folder,
                Ok(_) => {} // the dialog was closed
                Err(error) => self.answer = Some(Err(error)),
            }
        }
        if let Some(answer) = self.asked.as_ref().and_then(Asked::take) {
            self.asked = None;
            self.answer = Some(answer.map(|plan| Plan {
                folder: plan["folder"].as_str().unwrap_or_default().to_owned(),
                is_new: plan["is_new"] == true,
            }));
        }
        let folder = self.folder.trim();
        if self.asked.is_none() && self.asked_for != folder {
            folder.clone_into(&mut self.asked_for);
            self.answer = None;
            if !folder.is_empty() {
                self.asked = Some(link.ask("project plan", json!({ "board": self.board, "folder": expand(folder) })));
            }
        }
    }
    /// The answer, if it is for what is in the field now.
    fn plan(&self) -> Option<&Result<Plan, String>> {
        self.answer.as_ref().filter(|_| self.asked.is_none() && self.asked_for == self.folder.trim())
    }
}

/// The folder that the dialog begins in: where one was chosen last, the first time beside the `KiCad` project.
fn beginning(app: &App, board: &str) -> PathBuf {
    let last = app.kept.get("projects").and_then(Value::as_str).map(PathBuf::from).filter(|folder| folder.is_dir());
    last.unwrap_or_else(|| {
        let board = Path::new(board);
        let own = if board.is_dir() { board } else { board.parent().unwrap_or(board) };
        own.parent().unwrap_or(own).to_owned()
    })
}

/// Returns the board that it was about, once it is decided.
pub fn show(app: &mut App, ui: &mut Ui) -> Option<(String, Decision)> {
    let mut question = app.start.question.take()?;
    question.catch_up(&app.link);
    let c = theme::of(ui);
    let mut decision = None;
    ui.label(RichText::new("Where should this project live?").font(theme::strong()));
    let text = dim(
        ui,
        "One folder keeps everything about this board: what is plugged in, programs, memories, recordings. The KiCad files stay \
         where they are and are only read.",
    );
    ui.add(egui::Label::new(text).wrap());
    ui.add_space(12.0);
    let name = |ui: &mut Ui, name: &str| {
        let (field, _) = ui.allocate_exact_size(vec2(64.0, theme::ROW), Sense::hover());
        let text = dim(ui, name);
        ui.put(field, egui::Label::new(text).halign(egui::Align::Min));
    };
    ui.horizontal(|ui| {
        name(ui, "Board");
        ui.add(egui::Label::new(short_path(&question.board)).truncate());
    });
    let mut goes = false;
    ui.horizontal(|ui| {
        name(ui, "Folder");
        let field = ui.add(
            TextEdit::singleline(&mut question.folder)
                .hint_text("None chosen yet")
                .desired_width(ui.available_width() - 96.0)
                .margin(vec2(6.0, 4.0)),
        );
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Folder for this project"));
        if std::mem::take(&mut question.is_new) {
            field.request_focus();
        }
        goes = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let choose = ui.add_enabled(question.dialog.is_none(), Button::new("Choose"));
        if choose.on_hover_text("With the dialog of the system").clicked() {
            question.dialog = Some(app.link.pick_folder(beginning(app, &question.board)));
        }
    });
    ui.add_space(4.0);
    // as high as it gets, so that the buttons stay under the mouse
    ui.allocate_ui(vec2(ui.available_width(), 48.0), |ui| {
        ui.set_min_height(48.0);
        match question.plan() {
            Some(Ok(plan)) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(if plan.is_new { "This folder will be made:" } else { "Its project is there already:" });
                    ui.label(RichText::new(short_path(&plan.folder)).font(theme::mono()));
                });
                if plan.is_new && Path::new(&plan.folder) != expand(question.folder.trim()) {
                    let text = dim(ui, "There are other things in the folder that you chose, so the project gets one of its own in it.");
                    ui.add(egui::Label::new(text).wrap());
                }
            }
            Some(Err(why)) => {
                ui.horizontal_top(|ui| {
                    let (field, _) = ui.allocate_exact_size(vec2(18.0, 21.0), Sense::hover());
                    icons::draw(ui.painter(), field, Icon::Error, c.error);
                    ui.add(egui::Label::new(why).wrap().selectable(true));
                });
            }
            None => {}
        }
    });
    ui.horizontal(|ui| {
        let plan = question.plan().and_then(|plan| plan.as_ref().ok());
        let says = if plan.is_some_and(|plan| !plan.is_new) { "Open" } else { "Create" };
        let button = ui.add_enabled(plan.is_some(), Button::new(says).fill(c.chosen).min_size(vec2(84.0, theme::ROW)));
        if let Some(plan) = plan.filter(|_| button.clicked() || goes) {
            let next = Path::new(&plan.folder).parent().map_or_else(PathBuf::new, Path::to_path_buf);
            decision = Some(Decision::Create(plan.folder.clone(), next));
        }
        if ui.add(Button::new("Cancel").min_size(vec2(84.0, theme::ROW))).clicked() {
            decision = Some(Decision::Cancel);
        }
        ui.add_space(12.0);
        let look = ui.add(Button::new("Just look, save nothing").min_size(vec2(0.0, theme::ROW)));
        if look.on_hover_text("The board runs as usual, and when it is switched off nothing of it is left").clicked() {
            decision = Some(Decision::Look);
        }
    });
    if let Some(decision) = decision {
        return Some((question.board, decision));
    }
    app.start.question = Some(question);
    None
}

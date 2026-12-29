//! What the processors run, and giving them something else.
use crate::app::App;
use crate::link::Asked;
use crate::live::{Board, Now};
use crate::theme;
use crate::title::short_path;
use crate::tools::Tool;
use crate::widgets::{cut_label, dim, part_link};
use eframe::egui;
use egui::{Button, Key, RichText, ScrollArea, TextEdit, Ui};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Programs {
    /// What was typed, by processor.
    pub typed: BTreeMap<String, String>,
    /// A program in several files that waits to be loaded: each with its address in the flash.
    pub pieces: BTreeMap<String, Vec<Piece>>,
    loading: Option<(String, Asked)>,
    asked: Option<(String, Asked)>,
    /// Files that somebody has brought, while it is found out which go together and where to.
    brought: Option<(String, Vec<PathBuf>, Asked)>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// As it is written: "0x8000". Empty when nobody knows it yet.
    pub at: String,
    pub file: PathBuf,
}

/// What a program for a processor or an FPGA can end in.
const ENDINGS: &[&str] = &["bin", "hex", "elf", "uf2", "bit"];

fn ending(file: &Path) -> Option<String> {
    file.extension().map(|ending| ending.to_string_lossy().to_lowercase())
}

impl App {
    /// Files that were dropped on the window: a program is written into the field of the processor that it is most likely for, or its
    /// files one below the other. Loading it is left to whoever dropped it. Says whether there was one.
    pub fn offer_programs(&mut self, files: &[PathBuf]) -> bool {
        let Some(board) = self.board.clone() else { return false };
        let files: Vec<PathBuf> = files.iter().filter(|file| control::is_program(file)).cloned().collect();
        let Some(own) = files.first().map(|file| ending(file)) else { return false };
        let same = |chip: &&String| board.programs.get(*chip).is_some_and(|now| ending(Path::new(now)) == own);
        let chips = &board.spec.processors;
        let Some(chip) = chips.iter().find(same).or(chips.first()).cloned() else { return false };
        self.bring(&chip, files);
        self.open(Some(Tool::Programs));
        true
    }
    fn bring(&mut self, chip: &str, files: Vec<PathBuf>) {
        let given = json!({ "processor": chip, "file": files, "plan": true });
        self.programs.pieces.remove(chip);
        if let Some(first) = files.first() {
            self.programs.typed.insert(chip.to_owned(), short_path(&first.to_string_lossy()));
        }
        self.programs.brought = Some((chip.to_owned(), files, self.link.ask("program", given)));
    }
    /// What has come of the questions that this panel has asked.
    fn catch_up_with_programs(&mut self) {
        if let Some(answer) = self.programs.loading.as_ref().and_then(|(_, loading)| loading.take()) {
            self.programs.loading = None;
            match answer {
                Ok(_) => (self.programs.typed, self.programs.pieces) = (BTreeMap::new(), BTreeMap::new()),
                Err(error) => self.say(error),
            }
        }
        if let Some((chip, asked)) = &self.programs.asked
            && let Some(answer) = asked.take()
        {
            let chip = chip.clone();
            self.programs.asked = None;
            match answer {
                Ok(Value::Null) => {}
                Ok(paths) => {
                    let paths = if let Value::Array(paths) = paths { paths } else { vec![paths] };
                    self.bring(&chip, paths.iter().filter_map(Value::as_str).map(PathBuf::from).collect());
                }
                Err(error) => self.say(error),
            }
        }
        let Some(answer) = self.programs.brought.as_ref().and_then(|(.., asked)| asked.take()) else { return };
        let Some((chip, files, _)) = self.programs.brought.take() else { return };
        let pieces: Vec<Piece> = match answer {
            Ok(plan) => {
                let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
                let files = plan["files"].as_array().into_iter().flatten();
                files.map(|piece| Piece { at: text(&piece["at"]), file: text(&piece["file"]).into() }).collect()
            }
            Err(error) => {
                self.say(error);
                files.into_iter().map(|file| Piece { at: String::new(), file }).collect()
            }
        };
        match &pieces[..] {
            [only] => _ = self.programs.typed.insert(chip, short_path(&only.file.to_string_lossy())),
            _ => _ = self.programs.pieces.insert(chip, pieces),
        }
    }
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    app.catch_up_with_programs();
    let mut to = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for chip in &board.spec.processors {
            ui.horizontal(|ui| {
                to = part_link(ui, chip).or(to.take());
                let is = dim(ui, board.part(chip).map_or_default(|part| part.value.clone()));
                ui.label(is);
                let state = match now.status(chip)["state"].as_str() {
                    None | Some("empty") => "no program yet".to_owned(),
                    Some(state) => state.replace('_', " "),
                };
                ui.label(RichText::new(state).color(theme::of(ui).ink));
            });
            let file = if app.programs.pieces.contains_key(chip) {
                several(app, ui, chip)
            } else {
                one(app, ui, chip, board.programs.get(chip).map_or("", String::as_str))
            };
            if let Some(file) = file.filter(|_| app.programs.loading.is_none()) {
                app.programs.loading = Some((chip.clone(), app.link.ask("program", json!({ "processor": chip, "file": file }))));
            }
            ui.add_space(8.0);
        }
        let text = dim(ui, "The board is switched on again from the start with it.");
        ui.label(text);
    });
    if to.is_some() {
        app.choose(to);
    }
}

fn load_button(app: &App, ui: &mut Ui, is_new: bool, is_ready: bool) -> bool {
    let busy = app.programs.loading.is_some();
    let load = Button::new(if busy { "Loading" } else { "Load" });
    // a file that was chosen or dropped still has to be loaded, so that is the next thing to do
    let load = if is_new { load.fill(theme::of(ui).chosen) } else { load };
    ui.add_enabled(!busy && is_ready, load).clicked()
}
fn choose_button(app: &mut App, ui: &mut Ui, chip: &str) {
    let about = "With the file dialog of the system. Several that belong together may be chosen at once";
    if ui.add(Button::new("Choose")).on_hover_text(about).clicked() {
        app.programs.asked = Some((chip.to_owned(), app.link.pick_several("Firmware", ENDINGS)));
    }
}

/// A program in one file. Returns it when it is to be loaded.
fn one(app: &mut App, ui: &mut Ui, chip: &str, own: &str) -> Option<Value> {
    let mut goes = false;
    ui.horizontal(|ui| {
        let typed = app.programs.typed.entry(chip.to_owned()).or_insert_with(|| short_path(own));
        let field = ui.add(
            TextEdit::singleline(typed)
                .hint_text("Drop the files of its firmware on the window, or choose them")
                .font(theme::mono())
                .desired_width((ui.available_width() - 160.0).min(760.0)),
        );
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("Program for {chip}")));
        goes = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        choose_button(app, ui, chip);
        let is_new = !app.programs.typed[chip].trim().is_empty() && app.programs.typed[chip] != short_path(own);
        goes |= load_button(app, ui, is_new, true);
    });
    goes.then(|| json!(crate::shelf::expand(app.programs.typed[chip].trim())))
}

/// One in several files, each with its address.
fn several(app: &mut App, ui: &mut Ui, chip: &str) -> Option<Value> {
    let mut goes = false;
    let mut pieces = app.programs.pieces.remove(chip)?;
    let mut stays = true;
    ui.horizontal(|ui| {
        let is_ready = pieces.iter().all(|piece| !piece.at.trim().is_empty());
        goes = load_button(app, ui, true, is_ready);
        choose_button(app, ui, chip);
        stays = !ui.add(Button::new("Cancel")).clicked();
        let text = dim(ui, format!("{} files, together one image of the flash", pieces.len()));
        ui.label(text);
    });
    // beside each other where there is room: what is to be done with them stays in sight
    let across = (ui.available_width() / 300.0).max(1.0) as usize;
    for line in pieces.chunks_mut(across) {
        ui.columns(across, |columns| line.iter_mut().zip(columns).for_each(|(piece, ui)| one_of_several(ui, piece)));
    }
    let files = goes.then(|| pieces.iter().map(|piece| format!("{}={}", piece.at.trim(), piece.file.display())).collect());
    if stays {
        app.programs.pieces.insert(chip.to_owned(), pieces);
    } else {
        app.programs.typed.remove(chip);
    }
    files
}

fn one_of_several(ui: &mut Ui, piece: &mut Piece) {
    ui.horizontal(|ui| {
        let name = piece.file.file_name().map_or_default(|name| name.to_string_lossy().into_owned());
        let field = ui.add(TextEdit::singleline(&mut piece.at).hint_text("0x...").font(theme::mono()).desired_width(76.0));
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("Address of {name}")));
        cut_label(ui, name.into()).on_hover_text(piece.file.to_string_lossy());
    });
}

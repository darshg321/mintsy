//! What the processors run, and giving them something else.
use crate::app::App;
use crate::link::Asked;
use crate::live::{Board, Now};
use crate::theme;
use crate::title::short_path;
use crate::tools::Tool;
use crate::widgets::{dim, part_link};
use eframe::egui;
use egui::{Button, Key, RichText, ScrollArea, TextEdit, Ui};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Default)]
pub struct Programs {
    /// What was typed, by processor.
    pub typed: BTreeMap<String, String>,
    loading: Option<(String, Asked)>,
    asked: Option<(String, Asked)>,
}

/// What a program for a processor or an FPGA can end in.
const ENDINGS: &[&str] = &["bin", "hex", "elf", "uf2", "bit"];

impl App {
    /// A file that was dropped on the window: a program is written into the field of the processor that it is most likely for. Loading
    /// it is left to whoever dropped it. Says whether it was one.
    pub fn offer_program(&mut self, file: &Path) -> bool {
        let Some(board) = self.board.clone() else { return false };
        let ending = |file: &Path| file.extension().map(|ending| ending.to_string_lossy().to_lowercase());
        let own = ending(file);
        if !own.as_ref().is_some_and(|own| ENDINGS.contains(&own.as_str())) {
            return false;
        }
        let same = |chip: &&String| board.programs.get(*chip).is_some_and(|now| ending(Path::new(now)) == own);
        let chips = &board.spec.processors;
        let Some(chip) = chips.iter().find(same).or(chips.first()) else { return false };
        self.programs.typed.insert(chip.clone(), short_path(&file.to_string_lossy()));
        self.open(Some(Tool::Programs));
        true
    }
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    if let Some((_, loading)) = &app.programs.loading
        && let Some(answer) = loading.take()
    {
        app.programs.loading = None;
        app.programs.typed.clear();
        if let Err(error) = answer {
            app.say(error);
        }
    }
    if let Some((chip, asked)) = &app.programs.asked
        && let Some(answer) = asked.take()
    {
        let chip = chip.clone();
        app.programs.asked = None;
        match answer {
            Ok(path) => {
                if let Some(path) = path.as_str() {
                    app.programs.typed.insert(chip, path.to_owned());
                }
            }
            Err(error) => app.say(error),
        }
    }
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
            let own = board.programs.get(chip).cloned().unwrap_or_default();
            let mut goes = false;
            ui.horizontal(|ui| {
                let busy = app.programs.loading.is_some();
                let typed = app.programs.typed.entry(chip.clone()).or_insert_with(|| short_path(&own));
                let field = ui.add(
                    TextEdit::singleline(typed)
                        .hint_text("Drop the file of its firmware on the window, or choose it")
                        .font(theme::mono())
                        .desired_width((ui.available_width() - 160.0).min(760.0)),
                );
                field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("Program for {chip}")));
                goes = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                if ui.add(Button::new("Choose")).on_hover_text("With the file dialog of the system").clicked() {
                    app.programs.asked = Some((chip.clone(), app.link.pick("Firmware", ENDINGS)));
                }
                let load = Button::new(if busy { "Loading" } else { "Load" });
                // a file that was chosen or dropped still has to be loaded, so that is the next thing to do
                let is_new = !app.programs.typed[chip].trim().is_empty() && app.programs.typed[chip] != short_path(&own);
                let load = if is_new { load.fill(theme::of(ui).chosen) } else { load };
                goes |= ui.add_enabled(!busy, load).clicked();
            });
            if goes && app.programs.loading.is_none() {
                let file = crate::shelf::expand(app.programs.typed[chip].trim());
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

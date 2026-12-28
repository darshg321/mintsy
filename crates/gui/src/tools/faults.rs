//! Break something, and mend it.
use crate::app::App;
use crate::glance::plain;
use crate::live::Board;
use crate::widgets::dim;
use eframe::egui;
use egui::{Button, ComboBox, Key, ScrollArea, TextEdit, Ui};
use serde_json::json;

/// What can be broken: the word for it, what it is called, and what it needs.
const FAULTS: [(&str, &str, &[&str]); 6] = [
    ("cut", "Cut a pin loose", &["Pin, like U1.5"]),
    ("short", "Join two nets", &["Net or pin", "Net or pin"]),
    ("swap", "Swap two pins", &["Pin", "Pin"]),
    ("remove", "Take a part off", &["Part"]),
    ("value", "Fit another value", &["Part", "Value"]),
    ("move", "Move a wire of a plug", &["Wire, like BAT1.POS", "Net or pin"]),
];

#[derive(Debug, Default)]
pub struct Faults {
    kind: usize,
    typed: [String; 2],
}

impl Faults {
    /// Gets ready to join this net with another one.
    pub fn join(&mut self, net: &str) {
        self.kind = FAULTS.iter().position(|(verb, ..)| *verb == "short").unwrap_or(0);
        self.typed = [plain(net).to_owned(), String::new()];
    }
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board) {
    let mut goes = false;
    ui.horizontal_wrapped(|ui| {
        let faults = &mut app.faults;
        ComboBox::from_id_salt("fault").selected_text(FAULTS[faults.kind].1).width(190.0).show_ui(ui, |ui| {
            for (index, (_, title, _)) in FAULTS.iter().enumerate() {
                ui.selectable_value(&mut faults.kind, index, *title);
            }
        });
        for (hint, typed) in FAULTS[faults.kind].2.iter().zip(&mut faults.typed) {
            let field = ui.add(TextEdit::singleline(typed).hint_text(*hint).desired_width(170.0));
            field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, *hint));
            goes |= field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        }
        goes |= ui.add(Button::new("Break it")).clicked();
    });
    let wants = FAULTS[app.faults.kind].2.len();
    if goes && app.faults.typed[..wants].iter().all(|text| !text.trim().is_empty()) {
        // a net keeps the slash of its name even if it was typed without
        let named = |text: &String| {
            let text = text.trim();
            let net = || board.spec.nets.iter().find(|net| plain(net) == text);
            if board.net(text).is_some() { text.to_owned() } else { net().cloned().unwrap_or_else(|| text.to_owned()) }
        };
        let words: Vec<String> = app.faults.typed[..wants].iter().map(named).collect();
        app.tell("fault", json!({ "fault": format!("{} {}", FAULTS[app.faults.kind].0, words.join(" ")) }));
        app.faults.typed = Default::default();
    }
    ui.add_space(4.0);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for fault in &board.spec.faults {
            ui.horizontal(|ui| {
                ui.label(fault);
                if ui.add(Button::new("Mend")).clicked() {
                    app.tell("repair", json!({ "fault": fault }));
                }
            });
        }
        let says = if board.spec.faults.is_empty() {
            "The board is as it was designed. Break something here, and see what becomes of it. "
        } else {
            ""
        };
        let text = dim(ui, format!("{says}After a change it is switched on again from the start."));
        ui.label(text);
    });
}

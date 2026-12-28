//! What this program is, whose work is in it, and what it cannot tell.
use crate::app::App;
use crate::icons::{self, Icon};
use crate::theme;
use crate::widgets::{cover, dim};
use eframe::egui;
use egui::{Align, Frame, Layout, Margin, RichText, Ui, vec2};

/// Said once and plainly, so that nobody takes silence for an answer.
const NOT_TOLD: [&str; 5] = [
    "Radio links are not simulated. The noise that a board radiates is an estimate, good to about ten decibels.",
    "Traces delay, ring and couple as their copper has it. Cases, shields and the insides of chips do not count.",
    "Temperatures are estimates, good to a factor of two.",
    "What a chip itself takes from its supply is not known for most parts; the power tool names them.",
    "A part says itself what is left out: click it.",
];
const WORK: [&str; 3] = [
    "Type: IBM Plex Sans and Mono, SIL Open Font License 1.1",
    "Colours after Catppuccin, gruvbox, Nord, Solarized and Tokyo Night, all MIT",
    "Window and drawing: egui, MIT or Apache 2.0",
];

pub fn show(app: &mut App, ui: &mut Ui) {
    if !app.is_about {
        return;
    }
    cover(ui);
    let c = theme::of(ui);
    let mut stays = true;
    let area = egui::Area::new(egui::Id::unique("about"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0));
    let shown = area.show(ui, |ui| {
        Frame::popup(ui.style()).fill(c.panel).inner_margin(Margin::same(18)).show(ui, |ui| {
            ui.set_width(520.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("boardsim").font(theme::strong()));
                let version = dim(ui, env!("CARGO_PKG_VERSION"));
                ui.label(version);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    stays = !icons::button(ui, Icon::Close, "Close", "", false).clicked();
                });
            });
            ui.label("Runs a KiCad board with its real programs, without the hardware.");
            for (title, lines) in [("What it does not tell you", &NOT_TOLD[..]), ("The work of others in it", &WORK[..])] {
                ui.add_space(10.0);
                ui.label(RichText::new(title).font(theme::strong()));
                for line in lines {
                    let line = dim(ui, *line);
                    ui.add(egui::Label::new(line).wrap());
                }
            }
        });
    });
    let elsewhere = ui.input(|input| {
        input.pointer.any_pressed() && input.pointer.interact_pos().is_some_and(|at| !shown.response.rect.contains(at))
    });
    app.is_about = stays && !elsewhere;
}

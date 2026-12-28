//! What the sensors feel, and settings of parts that a hand cannot reach on the board.
use crate::app::App;
use crate::controls::{self, groups};
use crate::live::{Board, Now};
use crate::theme;
use eframe::egui;
use egui::{RichText, ScrollArea, Ui};

const COLUMN: f32 = 330.0;

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    let groups = groups(board);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let count = ((ui.available_width() / COLUMN) as usize).clamp(1, groups.len().max(1));
        // each goes where there is least so far
        let mut filled = vec![0; count];
        let places: Vec<usize> = groups
            .iter()
            .map(|group| {
                let least = (0..count).min_by_key(|column| filled[*column]).unwrap_or(0);
                filled[least] += group.settings.len() + 1;
                least
            })
            .collect();
        ui.spacing_mut().item_spacing.x = 28.0;
        ui.columns(count, |columns| {
            for column in columns.iter_mut() {
                column.spacing_mut().item_spacing.x = 9.0;
            }
            for (group, column) in groups.iter().zip(places) {
                let ui = &mut columns[column];
                ui.label(RichText::new(&group.title).font(theme::strong()));
                for (setting, parts) in &group.settings {
                    controls::show(&mut app.sliders, &app.link, ui, now, parts, setting);
                }
                ui.add_space(12.0);
            }
        });
    });
}

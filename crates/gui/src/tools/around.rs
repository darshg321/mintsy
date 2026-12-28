//! What the sensors feel, what the board has to stand, and settings of parts that a hand cannot reach on it.
use crate::app::App;
use crate::controls::{self, groups};
use crate::live::{Board, Now};
use crate::theme;
use eframe::egui;
use egui::{RichText, ScrollArea, Ui};

const COLUMN: f32 = 330.0;

/// One block of settings.
enum Block<'a> {
    Settings(&'a controls::Group),
    Discharge,
    Transmitter,
}

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    let groups = groups(board);
    let mut blocks: Vec<(Block, usize)> = groups.iter().map(|group| (Block::Settings(group), group.settings.len() + 1)).collect();
    if super::harsh::is_offered(board) {
        blocks.extend([(Block::Discharge, 4), (Block::Transmitter, 4)]);
    }
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let count = ((ui.available_width() / COLUMN) as usize).clamp(1, blocks.len().max(1));
        // each goes where there is least so far
        let mut filled = vec![0; count];
        let places: Vec<usize> = blocks
            .iter()
            .map(|(_, height)| {
                let least = (0..count).min_by_key(|column| filled[*column]).unwrap_or(0);
                filled[least] += height;
                least
            })
            .collect();
        ui.spacing_mut().item_spacing.x = 28.0;
        ui.columns(count, |columns| {
            for column in columns.iter_mut() {
                column.spacing_mut().item_spacing.x = 9.0;
            }
            for ((block, _), column) in blocks.iter().zip(places) {
                let ui = &mut columns[column];
                match block {
                    Block::Settings(group) => {
                        ui.label(RichText::new(&group.title).font(theme::strong()));
                        for (setting, parts) in &group.settings {
                            controls::show(&mut app.sliders, &app.link, ui, now, parts, setting);
                        }
                    }
                    Block::Discharge => super::harsh::discharge(app, ui, board),
                    Block::Transmitter => super::harsh::transmitter(app, ui, board),
                }
                ui.add_space(12.0);
            }
        });
    });
}

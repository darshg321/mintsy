//! Voltages of the supplies, and what a power meter at every part would show.
use crate::app::App;
use crate::glance::{amps, volts, watts};
use crate::live::{Board, Now};
use crate::stage::Thing;
use crate::theme;
use crate::widgets::{cut_label, dim, mono, net_link, part_link};
use crate::words::number;
use eframe::egui;
use egui::{Align, Layout, RichText, ScrollArea, Ui, vec2};
use serde_json::{Value, json};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(2);
/// A column with less room goes below the others.
const COLUMN: f32 = 300.0;

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    // no time passes on a paused board because somebody looks at it
    let running = now.running;
    let sum = app.power.look(
        &app.link,
        if running { EVERY } else { EVERY * 5 },
        "consumption",
        || json!({ "seconds": if running { 0.1 } else { 0.0 } }),
    );
    let sum = sum.cloned().unwrap_or_default();
    let mut to = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if super::feed::is_needed(now) {
            super::feed::show(app, ui, board);
        }
        let count = ((ui.available_width() / COLUMN) as usize).clamp(1, 3);
        ui.spacing_mut().item_spacing.x = 28.0;
        ui.columns(count, |columns| {
            for column in columns.iter_mut() {
                column.spacing_mut().item_spacing.x = 9.0;
            }
            let last = count - 1;
            voltages(&mut columns[0], board, now, &mut to);
            let fed = |reads: &Value| {
                vec![
                    volts(reads["volts"].as_f64().map(|v| v as f32)),
                    amps(reads["amps"].as_f64().unwrap_or(0.0)),
                    watts(reads["watts"].as_f64().unwrap_or(0.0)),
                ]
            };
            parts(&mut columns[1.min(last)], "Fed by", &sum["supplies"], fed, &mut to);
            batteries(&mut columns[1.min(last)], &sum, &mut to);
            let taken = |reads: &Value| {
                vec![
                    watts(reads["watts"].as_f64().unwrap_or(0.0)),
                    reads["celsius"].as_f64().map_or_else(String::new, |warm| format!("{} °C", number(warm.round()))),
                ]
            };
            parts(&mut columns[last], "Taken by", &sum["parts"], taken, &mut to);
        });
        if let Some(missing) = sum["not_counted"].as_str() {
            ui.add_space(6.0);
            let text = dim(ui, format!("Not counted: {missing}."));
            ui.add(egui::Label::new(text).wrap());
        }
    });
    if to.is_some() {
        app.choose(to);
    }
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::strong()));
}
/// A line with columns of numbers at the right, each as wide as the longest.
fn numbers(ui: &mut Ui, name: impl FnOnce(&mut Ui), values: &[String]) {
    let wide = ui.available_width();
    ui.allocate_ui_with_layout(vec2(wide, 24.0), Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for value in values.iter().rev() {
            ui.allocate_ui_with_layout(vec2(82.0, 24.0), Layout::right_to_left(Align::Center), |ui| {
                ui.set_min_width(82.0);
                ui.label(mono(value));
            });
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            name(ui);
        });
    });
}
fn voltages(ui: &mut Ui, board: &Board, now: &Now, to: &mut Option<Thing>) {
    title(ui, "Voltages");
    for net in &board.supplies {
        numbers(ui, |ui| *to = net_link(ui, board, Some(board.net_name(*net))).or(to.take()), &[volts(now.volts(*net))]);
    }
}
fn parts(ui: &mut Ui, heading: &str, list: &Value, values: impl Fn(&Value) -> Vec<String>, to: &mut Option<Thing>) {
    title(ui, heading);
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    if list.is_empty() {
        let text = dim(ui, "Nothing right now.");
        ui.label(text);
    }
    for reads in list {
        let name = reads["part"].as_str().unwrap_or_default();
        let values = values(reads);
        let row = |ui: &mut Ui| {
            *to = part_link(ui, name).or(to.take());
            let is = dim(ui, reads["is"].as_str().unwrap_or_default());
            cut_label(ui, is);
        };
        numbers(ui, row, &values);
    }
    ui.add_space(8.0);
}
fn batteries(ui: &mut Ui, sum: &Value, to: &mut Option<Thing>) {
    let at_most = sum["hours_of_battery_at_most"].is_object();
    let hours = if at_most { &sum["hours_of_battery_at_most"] } else { &sum["hours_of_battery_at_this_rate"] };
    for (name, time) in hours.as_object().into_iter().flatten() {
        ui.horizontal(|ui| {
            *to = part_link(ui, name).or(to.take());
            ui.label(format!(
                "lasts {}{} like this",
                lasting(time.as_f64().unwrap_or(0.0)),
                if at_most { " at most" } else { "" }
            ));
        });
    }
}
fn lasting(hours: f64) -> String {
    match hours {
        _ if hours < 1.0 => format!("{:.0} min", hours * 60.0),
        _ if hours < 10.0 => format!("{hours:.1} h"),
        _ if hours < 48.0 => format!("{hours:.0} h"),
        _ => format!("{:.0} days", hours / 24.0),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn how_long_a_battery_lasts() {
        assert_eq!([0.05, 1.234, 30.0, 100.0].map(super::lasting), ["3 min", "1.2 h", "30 h", "4 days"]);
    }
}

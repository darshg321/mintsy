//! The dock at the left: everything on the board by name, to filter and to choose from.
use crate::app::App;
use crate::glance::{plain, volts};
use crate::live::{Board, Now, Weight};
use crate::middle::Middle;
use crate::schematic::Page;
use crate::stage::{Thing, worst_at};
use crate::theme;
use crate::widgets::{cut_label, dim, mono, row};
use eframe::egui;
use egui::{Align, Layout, RichText, ScrollArea, TextEdit, Ui};
use std::cmp::Ordering;

#[derive(Debug, Default)]
pub struct List {
    pub filter: String,
    shut: [bool; 4],
    /// For the filter and the board that it was made for.
    made: Option<(String, String, u64)>,
    lines: Vec<Line>,
}
#[derive(Debug, Clone)]
enum Line {
    Title(usize, usize),
    /// A sheet of the schematic, by its place in the drawing.
    Sheet(usize),
    Part(String, String),
    Net(usize),
}
const TITLES: [&str; 4] = ["Sheets", "Plugs", "Parts", "Nets"];

pub fn show(app: &mut App, ui: &mut Ui, board: &Board, now: &Now) {
    let c = theme::of(ui);
    ui.horizontal(|ui| {
        let field = TextEdit::singleline(&mut app.list.filter).hint_text("Filter").desired_width(f32::INFINITY);
        ui.add(field).widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Filter parts and nets"));
    });
    ui.add_space(2.0);
    app.list.make(board);
    let mut to = None;
    let mut turn = None;
    let mut sheet = None;
    let lines = std::mem::take(&mut app.list.lines);
    let total = lines.len();
    ui.spacing_mut().item_spacing.y = 0.0;
    ScrollArea::vertical().auto_shrink(false).show_rows(ui, theme::ROW, total, |ui, range| {
        for line in &lines[range] {
            match line {
                Line::Title(section, count) => {
                    let is_shut = app.list.shut[*section];
                    let response = row(ui, TITLES[*section], false, |ui| {
                        let (field, _) = ui.allocate_exact_size(egui::vec2(12.0, 18.0), egui::Sense::hover());
                        let icon = if is_shut { crate::icons::Icon::Shut } else { crate::icons::Icon::Open };
                        crate::icons::draw(
                            ui.painter(),
                            egui::Rect::from_center_size(field.center(), egui::vec2(16.0, 16.0)),
                            icon,
                            c.dim,
                        );
                        ui.label(RichText::new(TITLES[*section]).font(theme::strong()));
                        let count = dim(ui, count.to_string());
                        ui.label(count);
                    });
                    if response.clicked() {
                        turn = Some(*section);
                    }
                }
                Line::Sheet(index) => {
                    let Some(page) = board.schematic.as_ref().and_then(|drawn| drawn.pages.get(*index)) else { continue };
                    let is_open = app.docks.middle != Middle::Board && app.sheets.now_open() == *index;
                    let response = row(ui, &format!("Sheet {}", page.name), is_open, |ui| {
                        ui.add_space(14.0 + 14.0 * page.depth as f32);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let number = dim(ui, &page.number);
                            ui.label(number);
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| cut_label(ui, page.name.as_str().into()));
                        });
                    });
                    if response.clicked() {
                        sheet = Some(*index);
                    }
                }
                Line::Part(name, value) => {
                    let is_chosen = matches!(&app.chosen, Some(Thing::Part { name: chosen, .. }) if chosen == name);
                    let ink = match worst_at(now, name) {
                        Some(Weight::Error) => c.error,
                        Some(_) => c.warning,
                        None => c.ink,
                    };
                    let is_out = !now.is_in(name);
                    let response = row(ui, &format!("{name} {value}"), is_chosen, |ui| {
                        ui.add_space(14.0);
                        ui.label(RichText::new(name).color(ink));
                        if is_out {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let text = dim(ui, "out");
                                ui.label(text);
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let text = dim(ui, value);
                                    cut_label(ui, text)
                                });
                            });
                        } else {
                            let text = dim(ui, value);
                            cut_label(ui, text);
                        }
                    });
                    if response.clicked() {
                        to = Some(Thing::part(name));
                    }
                }
                Line::Net(net) => {
                    let name = board.net_name(*net);
                    let is_chosen = matches!(&app.chosen, Some(Thing::Net(chosen)) if chosen == name);
                    let response = row(ui, plain(name), is_chosen, |ui| {
                        ui.add_space(14.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(mono(volts(now.volts(*net))).color(c.dim));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| cut_label(ui, plain(name).into()));
                        });
                    });
                    if response.clicked() {
                        to = Some(Thing::Net(name.to_owned()));
                    }
                }
            }
        }
    });
    app.list.lines = lines;
    if let Some(section) = turn {
        app.list.shut[section] = !app.list.shut[section];
        app.list.made = None;
    }
    if to.is_some() {
        app.choose(to);
    }
    if let Some(sheet) = sheet {
        app.open_sheet(sheet);
    }
}

impl List {
    fn make(&mut self, board: &Board) {
        let key = (self.filter.clone(), board.name.clone(), board.generation);
        if self.made.as_ref() == Some(&key) {
            return;
        }
        self.made = Some(key);
        let wanted = self.filter.trim().to_lowercase();
        let fits = |texts: &[&str]| wanted.is_empty() || texts.iter().any(|text| text.to_lowercase().contains(&wanted));
        let mut plugs = Vec::new();
        let mut parts = Vec::new();
        for part in &board.spec.parts {
            if fits(&[&part.reference, &part.value]) {
                if part.external { &mut plugs } else { &mut parts }.push(Line::Part(part.reference.clone(), part.value.clone()));
            }
        }
        // drawn, but not simulated
        for lack in &board.missing {
            let there = |name: &&String| board.part(name).is_none() && fits(&[name, &lack.value]);
            parts.extend(lack.parts.iter().filter(there).map(|name| Line::Part(name.clone(), lack.value.clone())));
        }
        let name = |line: &Line| if let Line::Part(name, _) = line { name.clone() } else { String::new() };
        plugs.sort_by(|a, b| by_number(&name(a), &name(b)));
        parts.sort_by(|a, b| by_number(&name(a), &name(b)));
        let mut nets: Vec<usize> = (0..board.spec.nets.len()).filter(|net| fits(&[plain(board.net_name(*net))])).collect();
        // names that somebody gave come before those that KiCad made up
        let rank = |net: &usize| (!board.supplies.contains(net), is_nameless(board.net_name(*net)));
        nets.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| by_number(plain(board.net_name(*a)), plain(board.net_name(*b)))));
        // one sheet alone needs no tree
        let pages = board.schematic.as_ref().map(|drawn| &drawn.pages[..]).filter(|pages| pages.len() > 1).unwrap_or_default();
        let sheets = tree(pages).into_iter().filter(|page| fits(&[&pages[*page].name])).map(Line::Sheet).collect();
        let sections = [sheets, plugs, parts, nets.into_iter().map(Line::Net).collect()];
        self.lines.clear();
        for (section, lines) in sections.into_iter().enumerate().filter(|(_, lines)| !lines.is_empty()) {
            self.lines.push(Line::Title(section, lines.len()));
            // what is looked for is shown
            if !self.shut[section] || !wanted.is_empty() {
                self.lines.extend(lines);
            }
        }
    }
}
/// Every sheet right below the one that it is drawn on. Their page numbers are often in another order.
fn tree(pages: &[Page]) -> Vec<usize> {
    let mut found = Vec::new();
    let mut waiting: Vec<usize> = (0..pages.len()).rev().filter(|page| pages[*page].parent.is_none()).collect();
    while let Some(page) = waiting.pop() {
        found.push(page);
        waiting.extend((0..pages.len()).rev().filter(|below| pages[*below].parent == Some(page) && !found.contains(below)));
    }
    found
}
fn is_nameless(net: &str) -> bool {
    ["Net-(", "unconnected-("].iter().any(|start| plain(net).starts_with(start))
}

/// R2 comes before R10.
pub fn by_number(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    let split = |text: &str, digits: bool| text.find(|c: char| c.is_ascii_digit() != digits).unwrap_or(text.len());
    loop {
        if a.is_empty() || b.is_empty() {
            return a.len().cmp(&b.len());
        }
        let digits = a.starts_with(|c: char| c.is_ascii_digit()) && b.starts_with(|c: char| c.is_ascii_digit());
        let ((x, rest_a), (y, rest_b)) = if digits {
            (a.split_at(split(a, true)), b.split_at(split(b, true)))
        } else {
            (a.split_at(split(a, false).max(1).min(a.len())), b.split_at(split(b, false).max(1).min(b.len())))
        };
        let value = |number: &str| number.trim_start_matches('0').to_owned();
        let order = if digits { value(x).len().cmp(&value(y).len()).then_with(|| value(x).cmp(&value(y))) } else { x.cmp(y) };
        if order != Ordering::Equal {
            return order;
        }
        (a, b) = (rest_a, rest_b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_count_as_numbers() {
        let mut names = vec!["R10", "R2", "C1", "R1", "+3V3", "R2A"];
        names.sort_by(|a, b| by_number(a, b));
        assert_eq!(names, ["+3V3", "C1", "R1", "R2", "R2A", "R10"]);
    }
}

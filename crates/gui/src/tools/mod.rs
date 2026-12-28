//! What opens at the bottom, one at a time, and only if the board has something for it.
mod around;
pub mod compared;
pub mod console;
pub mod edge;
pub mod faults;
pub mod feed;
pub mod harsh;
mod power;
pub mod problems;
pub mod programs;
pub mod radiation;
pub mod review;
pub mod signals;
mod trace;

use crate::app::App;
use crate::icons::{self, Icon};
use crate::keys::Action;
use crate::live::{Board, Now};
use crate::theme;
use eframe::egui;
use egui::{Align, Frame, Layout, Margin, RichText, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tool {
    Problems,
    Review,
    Console,
    Signals,
    Power,
    Radiation,
    Around,
    Programs,
    Faults,
}

impl Tool {
    pub const ALL: [Self; 9] = [
        Self::Problems,
        Self::Review,
        Self::Console,
        Self::Signals,
        Self::Power,
        Self::Radiation,
        Self::Around,
        Self::Programs,
        Self::Faults,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Problems => "Problems",
            Self::Review => "Review",
            Self::Console => "Console",
            Self::Signals => "Signals",
            Self::Power => "Power",
            Self::Radiation => "Radiation",
            Self::Around => "Surroundings",
            Self::Programs => "Programs",
            Self::Faults => "Faults",
        }
    }
    pub fn named(title: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.title() == title)
    }
    /// Whether the board has something for it.
    pub fn is_offered(self, board: &Board, now: &Now) -> bool {
        match self {
            Self::Problems => true,
            // without a board file there is no layout to judge
            Self::Review => !board.picture.is_sketch && control::commands::find("review").is_some(),
            Self::Console => !now.ports.is_empty(),
            Self::Signals => !board.spec.nets.is_empty(),
            Self::Power => !board.supplies.is_empty() || feed::is_needed(now),
            Self::Radiation => board.laid,
            Self::Around => board.laid || !crate::controls::groups(board).is_empty(),
            Self::Programs => !board.spec.processors.is_empty(),
            Self::Faults => !board.spec.parts.is_empty(),
        }
    }
}

/// The tabs that have room, the open one among them, and the others.
fn fitting(offered: &[Tool], widths: &[f32], open: Tool, room: f32) -> (Vec<Tool>, Vec<Tool>) {
    if widths.iter().sum::<f32>() <= room {
        return (offered.to_vec(), Vec::new());
    }
    let room = room - theme::BUTTON.x;
    let own = offered.iter().zip(widths).find(|(tool, _)| **tool == open).map_or(0.0, |(_, wide)| *wide);
    let (mut used, mut shown, mut more) = (own, Vec::new(), Vec::new());
    for (tool, wide) in offered.iter().zip(widths) {
        let fits = *tool == open || more.is_empty() && used + wide <= room;
        used += if fits && *tool != open { *wide } else { 0.0 };
        if fits { shown.push(*tool) } else { more.push(*tool) }
    }
    (shown, more)
}

fn tab(app: &mut App, ui: &mut Ui, other: Tool, is_open: bool) {
    let c = theme::of(ui);
    let text = RichText::new(other.title()).color(if is_open { c.ink } else { c.dim });
    let galley = egui::WidgetText::from(text).into_galley(ui, None, f32::INFINITY, egui::FontSelection::Default);
    let (field, response) = ui.allocate_exact_size(vec2(galley.size().x + 24.0, 33.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_open, other.title()));
    if response.hovered() && !is_open {
        ui.painter().rect_filled(field.shrink2(vec2(2.0, 3.0)), 4.0, c.hover);
    }
    if is_open {
        // the tab and what is in it are one: the line does not run between them
        ui.painter().hline(field.x_range().shrink(8.0), field.bottom() - 1.0, Stroke::new(2.0, c.accent));
    }
    ui.painter().galley(field.center() - galley.size() / 2.0, galley, c.ink);
    icons::focus_ring(ui, &response);
    if response.clicked() {
        app.open(Some(other));
    }
    let key = app.keys.words(Action::Open(other));
    response.on_hover_ui(|ui| icons::hint(ui, crate::keys::deed_of(Action::Open(other)).about, &key));
}

/// The dock at the bottom: a tab for every tool, and the open one.
pub fn dock(app: &mut App, ui: &mut Ui, tool: Tool, board: &Board, now: &Now) {
    let c = theme::of(ui);
    let bar = ui.allocate_exact_size(vec2(ui.available_width(), 33.0), Sense::hover()).0;
    ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, c.line));
    let mut inner =
        ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(6.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
    inner.spacing_mut().item_spacing.x = 0.0;
    let offered: Vec<Tool> = Tool::ALL.into_iter().filter(|other| other.is_offered(board, now)).collect();
    let wide = |ui: &Ui, tool: Tool| ui.painter().layout_no_wrap(tool.title().to_owned(), theme::text(), c.ink).size().x + 24.0;
    let widths: Vec<f32> = offered.iter().map(|tool| wide(&inner, *tool)).collect();
    let (shown, more) = fitting(&offered, &widths, tool, bar.width() - 12.0 - theme::BUTTON.x);
    for other in shown {
        tab(app, &mut inner, other, other == tool);
    }
    if !more.is_empty() {
        let button = icons::button(&mut inner, Icon::More, "More tools", "", false);
        egui::Popup::menu(&button).gap(4.0).show(|ui| {
            ui.set_min_width(160.0);
            for other in more {
                if ui.add_sized(vec2(ui.available_width(), theme::ROW), egui::Button::new(other.title()).right_text("")).clicked()
                {
                    app.open(Some(other));
                }
            }
        });
    }
    inner.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if icons::button(ui, Icon::Close, "Close", &app.keys.words(Action::BottomDock), false).clicked() {
            app.open(None);
        }
    });
    Frame::NONE.inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        // it keeps its height, however little there is in it
        ui.set_min_size(ui.available_size());
        match tool {
            Tool::Problems => _ = ScrollArea::vertical().auto_shrink(false).show(ui, |ui| problems::show(app, ui, board, now)),
            Tool::Review => review::show(app, ui, board),
            Tool::Console => console::show(app, ui, now),
            Tool::Signals => signals::show(app, ui, board, now),
            Tool::Power => power::show(app, ui, board, now),
            Tool::Radiation => radiation::show(app, ui, board),
            Tool::Around => around::show(app, ui, board, now),
            Tool::Programs => programs::show(app, ui, board, now),
            Tool::Faults => faults::show(app, ui, board),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_open_tab_is_in_sight_however_narrow_the_window_is() {
        let offered = [Tool::Problems, Tool::Review, Tool::Signals, Tool::Faults];
        let widths = [80.0; 4];
        assert_eq!(fitting(&offered, &widths, Tool::Faults, 320.0), (offered.to_vec(), Vec::new()));
        let (shown, more) = fitting(&offered, &widths, Tool::Faults, 300.0);
        assert_eq!((shown, more), (vec![Tool::Problems, Tool::Review, Tool::Faults], vec![Tool::Signals]));
        assert_eq!(fitting(&offered, &widths, Tool::Signals, 90.0).0, [Tool::Signals]);
    }
}

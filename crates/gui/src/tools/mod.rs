//! What opens at the bottom, one at a time, and only if the board has something for it.
pub mod problems;

use crate::app::App;
use crate::icons::{self, Icon};
use crate::keys::Action;
use crate::live::{Board, Now};
use crate::theme;
use eframe::egui;
use egui::{Align, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Ui, WidgetInfo, Role, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tool {
    Problems,
    Console,
    Signals,
    Power,
    Around,
    Programs,
    Faults,
}

impl Tool {
    pub const ALL: [Self; 7] =
        [Self::Problems, Self::Console, Self::Signals, Self::Power, Self::Around, Self::Programs, Self::Faults];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Problems => "Problems",
            Self::Console => "Console",
            Self::Signals => "Signals",
            Self::Power => "Power",
            Self::Around => "Surroundings",
            Self::Programs => "Programs",
            Self::Faults => "Faults",
        }
    }
    pub fn named(title: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.title() == title)
    }
    pub fn is_offered(self, _board: &Board, _now: &Now) -> bool {
        matches!(self, Self::Problems)
    }
}

/// The dock at the bottom: a tab for every tool, and the open one.
pub fn dock(app: &mut App, ui: &mut Ui, tool: Tool, board: &Board, now: &Now) {
    let c = theme::of(ui);
    let bar = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover()).0;
    ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, c.line));
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(6.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
    inner.spacing_mut().item_spacing.x = 0.0;
    for other in Tool::ALL.into_iter().filter(|other| other.is_offered(board, now)) {
        let is_open = other == tool;
        let text = RichText::new(other.title()).color(if is_open { c.ink } else { c.dim });
        let galley = egui::WidgetText::from(text).into_galley(&inner, None, f32::INFINITY, egui::FontSelection::Default);
        let (field, response) = inner.allocate_exact_size(vec2(galley.size().x + 20.0, 28.0), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_open, other.title()));
        if response.hovered() && !is_open {
            inner.painter().rect_filled(field.shrink2(vec2(2.0, 3.0)), 4.0, c.hover);
        }
        if is_open {
            // the tab and what is in it are one: the line does not run between them
            inner.painter().hline(field.x_range().shrink(8.0), field.bottom() - 1.0, Stroke::new(2.0, c.accent));
        }
        inner.painter().galley(field.center() - galley.size() / 2.0, galley, c.ink);
        icons::focus_ring(&inner, &response);
        if response.clicked() {
            app.open(Some(other));
        }
        let key = app.keys.words(Action::Open(other));
        response.on_hover_ui(|ui| icons::hint(ui, crate::keys::deed_of(Action::Open(other)).about, &key));
    }
    inner.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if icons::button(ui, Icon::Close, "Close", &app.keys.words(Action::BottomDock), false).clicked() {
            app.open(None);
        }
    });
    Frame::NONE.inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
        if tool == Tool::Problems {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| problems::show(app, ui, board, now));
        }
    });
}

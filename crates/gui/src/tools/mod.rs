//! What opens at the bottom, one at a time, and only if the board has something for it.
mod around;
pub mod console;
pub mod faults;
mod power;
pub mod problems;
pub mod programs;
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
    Around,
    Programs,
    Faults,
}

impl Tool {
    pub const ALL: [Self; 8] =
        [Self::Problems, Self::Review, Self::Console, Self::Signals, Self::Power, Self::Around, Self::Programs, Self::Faults];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Problems => "Problems",
            Self::Review => "Review",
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
    /// Whether the board has something for it.
    pub fn is_offered(self, board: &Board, now: &Now) -> bool {
        match self {
            Self::Problems => true,
            // without a board file there is no layout to judge
            Self::Review => !board.picture.is_sketch && control::commands::find("review").is_some(),
            Self::Console => !now.ports.is_empty(),
            Self::Signals => !board.spec.nets.is_empty(),
            Self::Power => !board.supplies.is_empty(),
            Self::Around => !crate::controls::groups(board).is_empty(),
            Self::Programs => !board.spec.processors.is_empty(),
            Self::Faults => !board.spec.parts.is_empty(),
        }
    }
}

/// The dock at the bottom: a tab for every tool, and the open one.
pub fn dock(app: &mut App, ui: &mut Ui, tool: Tool, board: &Board, now: &Now) {
    let c = theme::of(ui);
    let bar = ui.allocate_exact_size(vec2(ui.available_width(), 33.0), Sense::hover()).0;
    ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, c.line));
    let mut inner =
        ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(6.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
    inner.spacing_mut().item_spacing.x = 0.0;
    for other in Tool::ALL.into_iter().filter(|other| other.is_offered(board, now)) {
        let is_open = other == tool;
        let text = RichText::new(other.title()).color(if is_open { c.ink } else { c.dim });
        let galley = egui::WidgetText::from(text).into_galley(&inner, None, f32::INFINITY, egui::FontSelection::Default);
        let (field, response) = inner.allocate_exact_size(vec2(galley.size().x + 24.0, 33.0), Sense::click());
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
    Frame::NONE.inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        // it keeps its height, however little there is in it
        ui.set_min_size(ui.available_size());
        match tool {
            Tool::Problems => _ = ScrollArea::vertical().auto_shrink(false).show(ui, |ui| problems::show(app, ui, board, now)),
            Tool::Review => review::show(app, ui, board),
            Tool::Console => console::show(app, ui, now),
            Tool::Signals => signals::show(app, ui, board, now),
            Tool::Power => power::show(app, ui, board, now),
            Tool::Around => around::show(app, ui, board, now),
            Tool::Programs => programs::show(app, ui, board, now),
            Tool::Faults => faults::show(app, ui, board),
        }
    });
}
